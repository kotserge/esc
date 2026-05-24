# Feature - Research: Default reducer fallback

## Goal

Let a user register a single fallback reducer on a `Schedule` that resolves proposals for any component type with no per-type reducer registered. The motivating case is the Conway test, where `last_write_wins<C: Component>` is already generic but must be registered once per concrete component type — pure boilerplate when the user is happy with one uniform strategy for everything.

## The contract

The core of this change is a three-arm lookup in `Schedule::step` (today the lookup is two arms — per-type or panic). For each `(component_type, entity)` group of changes:

1. **Per-type reducer registered?** Use it.
2. **No per-type reducer, but a default registered on the schedule?** Use the default.
3. **Neither?** Panic, as today (`src/schedule.rs:100-102`).

Step 1 is unchanged from today's code. Steps 2 and 3 together replace today's unconditional panic. The default is opt-in: a schedule that never calls `with_<something>` for the default behaves identically to today, panic and all.

After this pass:

- `Schedule::with_<something>(...)` accepts a default that the scheduler consults when its per-type lookup misses.
- The Conway integration test reads as one default registration plus zero per-type lines.

Non-goals (carried from `description.md`): default *values* for components, parallelism, changes to the `Reducer<C>` trait or `ComponentChange<C>` enum.

## Constraint that drives every option below

A fallback reducer runs for component types the schedule does not know about at registration time. That means it **cannot be parameterized on `C`** — there is no `C` available when the value is stored or invoked. Anything stored on `Schedule` as "the default reducer" can only see type-erased values (`Box<dyn Any + Send + Sync>` today, via `erased::AnyComponent`).

Concretely: a user can write a function that's generic over `C` (the test's `last_write_wins<C: Component>` is exactly this), but Rust has no HKT, so you cannot **store** such a function as a single value. You can either:

1. Pre-monomorphize it per component type at registration time (this is exactly what `Schedule::with_reducer::<C, _>` already does).
2. Run it on type-erased values, in which case it cannot inspect `C` at all.

This rules out a clean "register one generic-over-C reducer and have it called per type" API. The default reducer is inherently a type-erased thing — or it's a finite enumeration of strategies the framework ships.

## Guiding principles in play

- **Minimum public surface.** D11 of the structure refactor just removed re-exports (`EntityView`, `QueryIter`) because users never name them. Any decision here that requires re-exporting `AnyComponent` or `ErasedChange` is paying a real cost against that principle.
- **Opt-in.** The default reducer should never *silently* change behavior for code that already works. The three-arm lookup degrades to today's two-arm behavior when no default is registered.

## Open decisions

These need a call before `plan.md` can be concrete. Recommendations offered; push back inline with `Note:` annotations.

### D1 — Shape of the public API

Four candidates, in increasing order of public-surface cost:

- **Option A — Strategy enum, single built-in variant.**
  
  ```rust
  pub enum DefaultStrategy {
      LastWriteWins,
  }
  // Schedule::with_default_strategy(DefaultStrategy::LastWriteWins)
  ```
  
  Smallest possible surface. The framework owns the erased implementation; the user picks from a closed menu. Additive — future strategies (`FirstWriteWins`, `RemovePriority`) are new variants, no breaking change. Cost: a user who wants a custom policy (say, "if any Remove is present, the component goes away regardless of order") must fall back to per-type registration.

- **Option B — Strategy enum, small initial menu.**
  
  Same as A but ship two or three variants up front (`LastWriteWins`, `FirstWriteWins`, `RemovePriority`). More upfront speculation about what users want.

- **Option C — Public erased reducer trait.**
  
  ```rust
  pub trait DefaultReducer: Send + Sync + 'static {
      fn reduce(
          &self,
          current: Option<&AnyComponent>,
          changes: Vec<ErasedChange>,
      ) -> Option<AnyComponent>;
  }
  // Schedule::with_default_reducer(my_erased_reducer)
  ```
  
  Maximum flexibility. Requires re-exporting `AnyComponent` and `ErasedChange` (or public newtypes around them), which exposes the type-erasure machinery the structure refactor deliberately closed in `src/erased.rs`. The user has to think in terms of opaque boxes.

- **Option D — Hybrid: strategy enum *and* erased trait.**
  
  Strategy enum for the common case, erased trait as escape hatch. Strictly more surface than either alone; pays the cost of both. Worth it only if we have evidence users want both.

**Recommendation: A.** It is the smallest change that solves the motivating case (one registration replaces N). The Conway test's `last_write_wins` is byte-for-byte the built-in `LastWriteWins` semantics, so the test won't need to invent anything new. If a future task surfaces a real second-strategy user, the additive move to B (or eventually C) costs nothing — strategies are a closed enum the framework owns, so adding a variant is a minor version bump.

The argument *against* C is the strongest: exposing `AnyComponent` would undo a deliberate closure from the structure refactor (`src/erased.rs` is entirely `pub(crate)`), and the only thing it buys today is hypothetical custom policies that no user has asked for. The escape hatch is already there — per-type `with_reducer::<C, _>` handles arbitrary semantics.

### D2 — Naming

If we land Option A, the public names are:

- The method on `Schedule`: `with_default_strategy` vs `with_default_reducer` vs `with_fallback_reducer`.
- The enum: `DefaultStrategy` vs `DefaultReducer` vs `FallbackReducer`.

`with_default_reducer` reads well but misleads — the value isn't a `Reducer<C>`, it's a strategy enum. `with_fallback_reducer` has the same problem. `with_default_strategy` + `DefaultStrategy` accurately tells the user "this is a closed menu of framework-provided policies," not "plug in your own reducer here."

**Recommendation: `with_default_strategy(DefaultStrategy::LastWriteWins)`.** The verb-prefixed builder is consistent with `with_system` / `with_reducer` (per D14 of the structure refactor), and the noun signals the closed-enum nature of the parameter.

### D3 — What strategies to ship initially

- **Option A — Just `LastWriteWins`.** Solves the motivating case. Adding variants later is additive.
- **Option B — `LastWriteWins` + `FirstWriteWins`.** Symmetric pair, no extra design cost.
- **Option C — `LastWriteWins` + `FirstWriteWins` + `RemovePriority`.** Adds an opinion about how `Remove` interacts with `Set`.

**Recommendation: A.** No second user, no second variant. Symmetry-for-symmetry's-sake is the kind of speculation the codebase has been avoiding.

### D4 — Panic message when neither registration covers a proposal

Today: `panic!("schedule has no reducer registered for {:?}", type_id)` at `src/schedule.rs:100-102`. After this change the panic only fires when *both* the per-type lookup and the default are absent.

- **Option A — Leave the message verbatim.** Technically still accurate ("no reducer registered") but doesn't hint that a default would also solve it.
- **Option B — Update to mention the default.** Something like `"no reducer registered for {:?} and no default strategy set"`.

**Recommendation: B.** Tiny diff, materially better diagnostic. The user staring at the panic immediately learns there's a second way out.

### D5 — Test coverage

The new contract has two halves; both need to be exercised:

1. **Default applies on miss.** Build a schedule with only `with_default_strategy(LastWriteWins)`, emit a `Set` proposal for a component type that has no `with_reducer` call. Assert the value lands.
2. **Per-type wins when both are present.** Build a schedule with *both* a default and a `with_reducer::<C, _>` registration where the per-type reducer would produce a visibly different result (e.g. accumulator that sums). Emit competing `Set` proposals; assert the per-type result.

A third optional case:

3. **Panic still fires when neither is registered.** Already exercised by no current test; would need a new `#[should_panic]` test. Borderline — the existing panic path is unchanged for this case, so a test is mostly there to prevent regressions in the lookup order.

**Recommendation:** add (1) and (2) as new unit tests near `Schedule` (or as a new tiny integration test file `tests/it-default-reducer.rs`). Skip (3) unless it falls out for free.

### D6 — Update the Conway integration test?

`tests/it-conway-game-of-life.rs` registers `last_write_wins` per component type. With the feature in place, it could collapse to a single `with_default_strategy(DefaultStrategy::LastWriteWins)` call and delete the local `last_write_wins` helper.

- **Option A — Leave the test alone.** Preserves its value as a worked example of per-type registration, which is still the recommended path when semantics differ per component.
- **Option B — Switch it to the default.** Demonstrates the new feature in the canonical test; the test gets shorter; the local `last_write_wins` helper goes away.

**Recommendation: B.** The canonical worked example should show the idiomatic usage, and "one strategy for everything" *is* idiomatic when it applies — which is the case here. Per-type registration is still demonstrable in unit tests around `Schedule`. The integration test exists to show how a real simulation is wired together, and that wiring just got shorter.

### D7 — Documentation

`Schedule` has a module-level `//!` header and a doc comment on every `pub fn`. The new `with_default_strategy` method and the `DefaultStrategy` enum need the same treatment, and the existing doc on `Schedule::step`'s panic clause needs the "or no default strategy" addendum.

**Recommendation: standard doc pass alongside the implementation.** Not a real decision; logging it so it doesn't get forgotten in `plan.md`.

## Sequencing notes / risk

- This feature touches only `src/schedule.rs` (new field, new method, new lookup branch, panic message) and adds a new file or section for `DefaultStrategy`. No changes to `Reducer<C>`, `erased.rs`, or `World`.
- The new public types (`DefaultStrategy`) need to be re-exported from the crate root and the `prelude`, consistent with the pattern in `src/lib.rs:22-43`.
- No backwards-compatibility hazard: existing schedules that don't call `with_default_strategy` behave identically.

## What `plan.md` will contain

Assuming the recommendations above stand, `plan.md` will lay out, in order:

1. Implement `DefaultStrategy` enum with one variant `LastWriteWins` and its erased reduction logic. Add `Schedule::with_default_strategy` and the field that stores it. Update the lookup in `step` to consult the default on miss. Update the panic message. Re-export `DefaultStrategy` from the crate root and the prelude.
2. Add two unit tests in `src/schedule.rs` (or a small `tests/it-default-reducer.rs`): default-applies-on-miss and per-type-wins-when-both-present.
3. Update `tests/it-conway-game-of-life.rs` to use the new default and delete the local `last_write_wins` helper.
4. Doc pass on the new public items and on `Schedule::step`'s panic clause.

Each step is self-contained and leaves `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` green.
