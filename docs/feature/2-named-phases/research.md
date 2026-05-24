# Feature - Research: Named phases for the schedule

## Goal

Restructure `Schedule` from a flat list of systems with a shared reducer registry into an ordered list of `Phase` values. Each phase owns its systems, reducers, and default strategy, and runs a full proposal/reduce/apply cycle against the world before the next phase begins. Cross-phase entity references work naturally because spawns, despawns, and component mutations are applied between phases — phase B always reads a world fully settled by phase A.

The motivating case is the evolution simulation's "consume before tick before spawn" invariant: today it's silently positional in a flat `with_system(...)` list; after this change it's load-bearing in the execution model.

## The contract (recap)

From `description.md`, decided and not up for re-negotiation in research:

- `Phase` is a value, with systems and reducers attached via `Phase::new(name).with_system(...).with_reducer::<C, _>(...).with_default_strategy(...)`.
- `Schedule` is an ordered `Vec<Phase>`; `Schedule::default().with_phase(a).with_phase(b)`.
- Each phase is a full `step` cycle (despawn-before-reduce-before-spawn). Phase B sees the fully-mutated world produced by phase A.
- Cross-phase entity references are first-class (forward-references `query().added::<C>()` from feature 5).
- Per-phase reducer registries are strictly scoped: no inheritance, no cross-phase fallback, no schedule-level default.
- `Phase::step(&self, world: &mut World)` is public.
- `Phase: Clone` — register-twice via clone-then-register.
- Resources stay on the `World`.
- No flat `Schedule::with_system(...)` shortcut; everything migrates.

## Constraints that drive every decision below

1. **`Phase: Clone`** forces cloneable storage for systems and reducers — `Box<dyn ...>` won't work as it stands today.
2. **Per-phase reducer scope** means each phase carries its own `HashMap<TypeId, ...>` for reducers and its own `Option<DefaultStrategy>`. The schedule has neither.
3. **Per-phase full pipeline** means the reduce/apply logic moves out of `Schedule::step` into a method that lives with the phase's storage. The schedule's `step` becomes a thin loop over phases.

## Guiding principles in play

- **Minimum public surface.** Match existing builder style (`Phase::new`, `with_system`, `with_reducer`, `with_default_strategy`, `with_phase`). No new traits unless required.
- **No backward compat.** Per user note — Conway test and any other call sites migrate. No fallback API, no deprecation.
- **Don't add error handling for can't-happen scenarios.** Empty phases, duplicate phases — these aren't errors; they're features or no-ops.
- **Closed internals.** The structure refactor pattern (D11 of `docs/refactor/1-structure/`): if a user can build / observe an item through public constructors, the internals stay closed. `AnyComponent` and `ErasedReducer` stay `pub(crate)`.

## Open decisions

These need a call before `plan.md` can be concrete. Recommendations offered; push back inline with `Note:` annotations.

### D1 — Within-phase ordering

Three candidates from the description:
- **Registration order** — simplest, deterministic, matches today's flat-list behavior within a phase.
- **Alphabetical / hash-sorted** — discourages reliance on order; forces users to declare deps if they care.
- **Topological from declared deps** — most powerful, needs a real graph; per-system `.before()/.after()` is a non-goal of this feature.

Registration order is the only candidate compatible with today's tests and with the absence of any dependency-declaration mechanism in the framework. Alphabetical creates a hole (forces deps without providing a way to declare them). Topological deps is explicitly out of scope.

**Decision: registration order.** Systems are stored as `Vec<Arc<dyn System>>` and iterated in order during `Phase::step`. No new mechanism.

### D2 — Cross-phase dependencies

Confirmed in the contract: phase ordering subsumes cross-phase dependencies. By the time phase B runs, phase A's effects are fully applied. Intra-phase per-system `.after(...)` is a separate, deferred feature.

**No action this feature.**

### D3 — Empty phases

A `Phase::new("foo")` with no systems registered.

- **Option A — Silently allow.** Empty phase is a no-op; nothing iterates, nothing applies.
- **Option B — Panic at construction / registration.** Treat as a programmer error.
- **Option C — Warn (log) but allow.** ESC has no logging infrastructure; would be the first.

Reasons to have an empty phase: programmatic construction (a phase is built conditionally), placeholder, or simple mistake. None of these benefits from a panic.

**Decision: A (silent allow).** Matches the "don't add error handling for can't-happen" principle. One-line short-circuit `if systems.is_empty() { return; }` inside `Phase::step` for the trivial-cost optimization — see D8.

### D4 — Phase naming and diagnostics

Two sub-questions.

**D4a — Naming required, optional, or typed?**

- **Option A — Required, `Phase::new(name: impl Into<String>)`.** One constructor; accepts `&str` and `String`; stores as `String`.
- **Option B — Required, `&'static str`.** No allocation; locks out runtime-generated names.
- **Option C — Optional (`Phase::new()` + `Phase::named(name)`).** Two constructors; complicates Debug output.

Names are tiny, useful for every diagnostic that emerges, and required is simpler than optional. `String` is more flexible than `&'static str` and the one-time alloc is irrelevant.

**Decision: A — `Phase::new(name: impl Into<String>)`.**

**D4b — Diagnostics: print layout for debugging?**

- **Option A — None in first cut.**
- **Option B — Custom `Debug` impl on `Schedule` and `Phase`.** Shows name, system count, reducer count. Cheap, no new method.
- **Option C — Full debug-dump (formatted tree, system metadata).** Bevy's `bevy_mod_debugdump` territory; out of scope.

**Decision: B.** Two short ad-hoc `Debug` impls (not derived — `dyn System` isn't `Debug`). Sufficient for "what's in my schedule?"; doesn't preclude a richer dump later.

Concrete shapes:
- `Phase` shows `Phase { name, systems: <count>, reducers: <count>, default_strategy: <Some/None> }`.
- `Schedule` shows `Schedule { phases: [<Phase debug>, ...] }`, leveraging each phase's own Debug — no new structural decision.

### D5 — Interaction with parallel scheduling (feature 3)

Confirmed in contract: phases as barriers. **No action this feature.** When feature 3 lands, parallelism happens within a phase against the fully-settled prior-phase state.

### D6 — Interaction with mutable resources (feature 4)

Confirmed in contract: phase order serializes resource mutators. **No action this feature.** When feature 4 lands, `&mut R` systems in one phase don't need to coordinate with read-only `R` systems in other phases.

### D7 — Migration of the Conway test

`tests/it-conway-game-of-life.rs` today:

```rust
Schedule::default()
    .with_default_strategy(DefaultStrategy::LastWriteWins)
    .with_system(life)
```

After:

```rust
Schedule::default()
    .with_phase(
        Phase::new("tick")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(life),
    )
```

One extra wrap, one extra indent level. Test assertions unchanged. **No real decision — sequencing only.**

### D8 — Per-phase cost

N phases = N reduce-and-apply passes per tick. Each pass on an empty proposal set is fast (empty `HashMap` allocations) but not zero.

- **Option A — No special-casing.** Always do the full pass.
- **Option B — Short-circuit on `systems.is_empty()`.** One-line guard at the top of `Phase::step`.
- **Option C — Short-circuit on "produced zero proposals."** More involved; checks after collect.

**Decision: A + B.** Do the full pass as written; add the one-line guard because it's free correctness for the no-systems case (D3). Skipping based on empty proposals (C) is marginal — the apply passes on empty collections are already trivially fast, and the added branching obscures the step logic.

Worst-case workload of "10 phases × 1 system each" remains well under a microsecond per tick. Not worth deeper optimization.

### D9 — Phase clone mechanism

`Phase: Clone` requires cloneable storage for systems and reducers. Today: `Vec<Box<dyn System>>` and `HashMap<TypeId, Box<dyn ErasedReducer>>` — neither is `Clone`.

- **Option A — `Arc<dyn System>` and `Arc<dyn ErasedReducer>`.** Refcount-based clone; no trait change for system authors; `Send + Sync` already satisfied (Arc<T: Send + Sync> is Send + Sync).
- **Option B — `Clone` bound on `System`** plus a `clone_box` method on the trait. Every system implementation must be cloneable. The blanket impl over `Fn(&World) -> Vec<Proposal>` (in `src/system.rs`) would need `Fn + Clone`. Restrictive and viral.
- **Option C — Hybrid.** Overkill.

`Arc` is the natural answer:
- Cheap refcount clone.
- No public API change — `System` and `Reducer<C>` traits unchanged.
- `Phase` derives `Clone` once `name: String` (Clone), `systems: Vec<Arc<dyn System>>` (Clone), `reducers: HashMap<TypeId, Arc<dyn ErasedReducer>>` (Clone), and `default_strategy: Option<DefaultStrategy>` (Copy) are all Clone.
- Minor runtime cost: `Arc::deref` instead of `Box::deref` per system call. Both inline to identical machine code in practice.

**Decision: A — Arc storage throughout `Phase`.**

Clone semantics note: `Phase::clone` shares systems and reducers by `Arc` refcount, not deep-copy. Two clones of the same phase invoke the same underlying system instances. Invisible for today's read-only `Fn(&World) -> Vec<Proposal>` systems (no state to share), but worth a one-line `///` comment on `Phase` so a future reader doesn't assume deep-clone semantics.

### D10 (new) — Module layout for `Phase`

`Phase` carries non-trivial surface (constructor, four builder methods, `step`, `Debug`, `Clone`) and its own private execution logic. It deserves its own module.

- **Option A — `src/phase.rs`, sibling to `src/schedule.rs`.** Mirrors the public structure of the API.
- **Option B — Inside `src/schedule.rs`.** One file; less to navigate but `schedule.rs` swells.

`World::raw_*` methods are `pub(crate)` already, so Phase in a sibling module can call them without any visibility change. Same for `AnyComponent`, `ErasedChange`, `ErasedReducer`, `Erased` — all `pub(crate)` per `src/erased.rs`. No friction either way.

**Decision: A — `src/phase.rs`.** Matches the principle "first-class types deserve their own modules." `Schedule` simplifies to a thin orchestrator.

### D11 (new) — Test coverage

The contract has several load-bearing claims that need direct test coverage. Listed for `plan.md` to enumerate as concrete tests:

1. **Within-phase: registration order preserved.** Two systems in one phase emit ordered `Set` proposals; under `LastWriteWins`, the second wins.
2. **Cross-phase ordering.** Phase A writes X via `Set`; phase B's system reads X via `world.get` and asserts.
3. **Cross-phase spawn.** Phase A spawns entity E (via `Proposal::spawn`); phase B's query yields E.
4. **Cross-phase despawn.** Phase A despawns E; phase B's query does not yield E.
5. **Per-phase reducer scope.** Same component type, different reducers in two phases — confirm each phase resolves with its own reducer (e.g. `LastWriteWins` in A, `FirstWriteWins`-style custom in B). Requires a custom `Reducer<C>` impl in the test file since the framework ships only `LastWriteWins`; the Conway test's pre-feature-1 pattern is the recipe.
6. **Missing reducer panics per-phase.** Phase A's system emits a proposal for a component; phase A has no reducer/default; expect panic *even if* phase B has a reducer for that component.
7. **Empty phase.** Phase with no systems is a no-op; doesn't affect other phases.
8. **Phase clone.** Same `Phase` cloned into a schedule twice — both runs execute, observable via a counter resource or repeated mutation.
9. **`Phase::step` in isolation.** Construct a `Phase`, call `phase.step(&mut world)` directly without a `Schedule`; confirm world mutates.
10. **Conway migration.** Existing integration test passes after migration (single `Phase::new("tick")` wrap).

**Decision:** new file `tests/it-named-phases.rs` for 1–9; Conway test edits in place for 10. Two or three unit tests inside `src/phase.rs` for `Debug` and `Clone` ergonomics if those benefit from being co-located.

### D12 (new) — Panic message wording

Today `Schedule::step` panics with `"schedule has no reducer registered for {:?} and no default strategy set"` (`src/schedule.rs:139-142`). Post-refactor the panic originates in `Phase::step`, so the message should name the phase — which is the main payoff for D4a (required naming).

**Decision:** new wording is `"phase '{name}' has no reducer registered for {type_id:?} and no default strategy set"`. The `{name}` slot makes the panic actionable when one phase in a multi-phase schedule is the misconfigured one.

## Sequencing notes / risk

This is a substantially bigger restructure than feature 1.

- New `src/phase.rs` (~120–150 lines, owns the reduce/apply pipeline).
- `src/schedule.rs` shrinks to ~30 lines: `Vec<Phase>`, `with_phase`, `step`, `Debug`.
- `Box<dyn ...>` → `Arc<dyn ...>` for system and reducer storage. Mechanical change.
- `DefaultStrategy` enum stays in `src/schedule.rs` for now or moves to `src/phase.rs` (research note: it's used only by Phase post-refactor; **recommend moving to `src/phase.rs`** alongside its consumer). Re-exports updated.
- `tests/it-conway-game-of-life.rs` migrates (one-line wrap).
- Re-exports added for `Phase` in `src/lib.rs` (crate root + `prelude`).

**Public API delta:**
- **New:** `Phase`, `Phase::new`, `Phase::with_system`, `Phase::with_reducer`, `Phase::with_default_strategy`, `Phase::step`, `Schedule::with_phase`.
- **Removed:** `Schedule::with_system`, `Schedule::with_reducer`, `Schedule::with_default_strategy`.
- **Unchanged:** `Schedule::new` / `Schedule::default`, `Schedule::step`, `DefaultStrategy` enum and its variants.

**Risk:** medium. The restructure is mechanical (no novel semantics — `Phase::step` is byte-for-byte today's `Schedule::step` save for the D12 panic message), but it touches the heart of the framework. The Conway integration test plus the test set from D11 act as the regression net. No external dependencies added.

**Plan-level details (no decision needed, tracked here so `plan.md` doesn't miss them):**

- `Phase`'s builder methods (`with_system`, `with_reducer`, `with_default_strategy`) carry `#[must_use]` matching today's `Schedule` builders.
- `Schedule::step`'s current `# Panics` doc clause moves to `Phase::step`; `Schedule::step`'s doc gains a one-liner noting it can panic *via* any phase's reduce pass.
- No `Default` impl for `Phase` — the name is required per D4a, so the only constructor is `Phase::new(name)`.
- Duplicate phase names are silently allowed; no uniqueness enforcement. Consistent with "don't error on can't-happen scenarios."
- `Phase` is `Send + Sync` without an explicit bound: `Arc<dyn System>` and `Arc<dyn ErasedReducer>` pick up the supertrait bounds from `System: Send + Sync` and `ErasedReducer: Send + Sync`; `String`, `Option<DefaultStrategy>`, and `HashMap` are all `Send + Sync`.

## What `plan.md` will contain

Assuming the recommendations above stand, `plan.md` will lay out, in order:

1. Create `src/phase.rs` with the `Phase` type, all four builder methods, and `step`. Move the reduce/apply logic verbatim from `Schedule::step`. Use `Arc<dyn System>` / `Arc<dyn ErasedReducer>` storage. Derive `Clone`; write a custom `Debug`. Move `DefaultStrategy` here.
2. Refactor `src/schedule.rs`: drop `systems`, `reducers`, `default_strategy` fields and builders. Keep `Schedule::new` / `default`; add `Schedule::with_phase`. `Schedule::step` becomes `for phase in &self.phases { phase.step(world); }`. Custom `Debug`.
3. Update `src/lib.rs`: re-export `Phase` and `DefaultStrategy` (now from `phase`), keep `Schedule` export. Update prelude.
4. Migrate `tests/it-conway-game-of-life.rs` to a single `Phase::new("tick")` wrap.
5. Add `tests/it-named-phases.rs` covering the ten cases from D11.
6. Doc pass on all new public items; update `Schedule::step` doc to mention the per-phase pipeline.

Each step ends green under `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`.
