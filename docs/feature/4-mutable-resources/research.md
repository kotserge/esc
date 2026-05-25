# Feature - Research: Mutable resource access from designated systems

## Goal

Add a way for one designated system per phase to declare write access to a specific resource type, receive `&mut R` from the framework, and mutate the resource in place. The motivating case is the evolution simulation's `FoodGrid` (see `motivation.md` for the before/after diff), but the framing is broader: helper structures (spatial indices, faction counts) and engine plumbing (asset servers, time, RNG) are the two resource roles per `description.md`, and **helper structures specifically need maintainable mutation as the world evolves** — without it, the consumer's only options are taking data out of the ECS or rebuilding from scratch each tick.

## The contract (recap)

From `description.md`, decided and not up for re-negotiation in research:

- Resources stay unique-per-type singletons (`Resource: Send + Sync`, `TypeId`-keyed in `World`).
- A designated mutable system gets `&mut R` for one specific resource type.
- Read-only systems still take only `&World`; no API change for them.
- Resources lose any `Mutex` wrapper consumers added for the old interior-mutability workaround.
- Components remain proposal-only — this feature does not relax that invariant.
- Mutable systems live on `Phase`, not `Schedule` (consistent with the named-phases shape).
- Resources stay on the `World`, not per-phase (established by named-phases).

## Constraints that drive every decision below

1. **No concurrent mutation of a given resource per tick.** Single-threaded today this is trivial; with future parallelism (`docs/feature/3-parallel-systems`), declared write sets become the proof of disjoint access.
2. **The read-only system signature stays `Fn(&World) -> Vec<Proposal>`.** No breaking change for the common case.
3. **Borrow-checker shape.** The implementation must hand the mutable system both `&World` (for queries and other resources) and `&mut R` (for the declared resource) simultaneously, while staying within safe Rust if at all possible.

## Guiding principles in play

- **Minimum public surface.** Match existing builder style; no new public trait unless required.
- **API change for the evolution sim is fine** (per-user clearance) — no fallback/deprecation paths.
- **Closed internals.** Erasure machinery stays `pub(crate)`.
- **Don't add error handling for can't-happen scenarios.** Conflict detection, recovery from system panic — only if they earn their weight.

## Treating motivation.md

`motivation.md` already takes a consumer-side position on five questions (D1 signature, D2 multi-resource, D3 read-only access, D6 spawn from mut, D7 proposal interaction) and is explicit those aren't binding ("path of least resistance from the food consumer's side"). Research treats them as evidence of one consumer's preferences, not as defaults — every decision below is re-opened.

## Open decisions

Recommendations offered; push back inline with `Note:` annotations.

### D1 — Signature shape

The central API decision. Three candidates:

- **Option A — Extra positional parameter.** `fn food_growth(world: &World, food: &mut FoodGrid) -> Vec<Proposal>`. The user writes the function naturally; the framework receives it via a new `Phase::with_mut_system(food_growth)` builder. Requires a new internal trait (or wrapper) to type-erase `R` so the phase can store mixed mut-system shapes uniformly. Type inference resolves `R` from the function signature, so no turbofish needed.
- **Option B — Typed parameter trait (bevy `SystemParam`).** A trait that extracts `&mut R`, `Res<R>`, `Query<...>` etc. from the world based on the function signature. Powerful and idiomatic in bevy; large API surface (`SystemParam`, `SystemParamFetch`, lifetime gymnastics). A meaningful departure from ESC's "simple types, no lifetime parameters" style. Probably overkill at our scale.
- **Option C — Explicit builder + internal `resource_mut`.** `fn food_growth(world: &World) -> Vec<Proposal>` with the user calling `world.resource_mut::<FoodGrid>()` internally. Smallest public surface, but the signature *lies* the same way today's `Mutex` workaround does — the whole motivation for this feature is making the signature honest. And `world.resource_mut(&self)` is impossible without interior mutability (a step backwards) or `&mut World` (incompatible with the snapshot model). Effectively a non-starter.

A reads cleanly at the call site, makes the contract visible in the type system, and the new internal trait is small (one method, two impls — see D13).

**Recommendation: A.** The new builder is `Phase::with_mut_system(system)`; `R` is inferred from the function signature via the trait bound `F: Fn(&World, &mut R) -> Vec<Proposal>`.

### D2 — Multiple mutable resources per system

Does a single mut system ever need `&mut R1` *and* `&mut R2`?

- **Option A — Single resource only.** `Fn(&World, &mut R) -> Vec<Proposal>`. Smallest first cut.
- **Option B — Tuple of mut resources.** `Fn(&World, (&mut R1, &mut R2)) -> Vec<Proposal>` with a separate blanket impl. Single trait, awkward tuple destructuring at call site.
- **Option C — Variadic (bevy-style).** Per-arity blanket impls for separate-parameter signatures: `Fn(&World, &mut R1)`, `Fn(&World, &mut R1, &mut R2)`, `Fn(&World, &mut R1, &mut R2, &mut R3)`, `Fn(&World, &mut R1, &mut R2, &mut R3, &mut R4)`. Hand-written, no macros. Most natural call-site shape — matches how the user already writes function signatures.

A real consumer (the evolution sim's eventual `maintain_indices` shape) plausibly wants `&mut SpatialIndex` + `&mut FactionCounts` in one system, because keeping them in lock-step is the point. Splitting into two phases adds ordering friction that doesn't pay back.

**Decision: A + C, supporting 1–4 mut resources per system.** One public builder `Phase::with_mut_system(system)` accepts any function matching one of four arity-specific blanket impls. The mechanism is a marker-typed trait `IntoErasedMutSystem<Marker>` with four impls (Marker = `(R1,)`, `(R1, R2)`, `(R1, R2, R3)`, `(R1, R2, R3, R4)` for trait disambiguation), each producing a different `ErasedMutN` wrapper. Rust picks the right impl from the function's signature; the user writes no turbofish.

Capping at 4 keeps the hand-written erasure machinery bounded; extending to 5+ is additive (one new impl + one new wrapper) if a consumer ever pushes for it.

### D3 — Read-only resource access from mutable systems

Inside a mut system body, how does the user read *other* resources?

The natural answer: via `world.resource::<OtherR>()`, same as a read-only system. The mut system has `&World` as its first parameter, so this just works. The only resource that *isn't* readable through `world.resource::<R>()` during the system's body is the declared `R` itself — but the system has `&mut R` directly, so it doesn't need to.

This is mechanically forced by the take/run/insert implementation strategy (D11): while `R` is taken out of the world for the duration of the system's run, every other resource is still on the world and reachable through `&World`.

**Recommendation: confirmed — `world.resource::<OtherR>()` for any resource other than the declared `R`.** No new API.

### D4 — Conflict detection

Two systems both registered with `&mut FoodGrid` on the same phase. What happens?

Within a single phase, systems run sequentially in registration order today (named-phases D1) — taking turns through the take/run/insert dance is mechanically fine. But that ordering guarantee disappears the moment phases gain parallel execution (feature 3): two mut systems on the same `R` in one phase become an unresolvable conflict the scheduler can't run safely. Treating the registration itself as the bug keeps the boundary clean — the phase is the unit of disjoint write sets, and any consumer that genuinely needs two-stage mutation of the same resource expresses that by splitting into two phases.

- **Option A — No detection.** Sequential execution makes "two mut systems, same `R`" semantically equivalent to "one after the other," which is fine today but breaks the parallelism contract later. Document.
- **Option B — Registration-time panic.** Forbid duplicate `&mut R` registrations on a phase. `Phase` keeps a `mut_resources: HashSet<TypeId>` populated as mut systems are registered; `with_mut_system` panics on duplicate insertion. Each `ErasedMutSystem` exposes a `resource_type_ids() -> &'static [TypeId]` so multi-arity registrations (D2) check all their declared resources at once.
- **Option C — Runtime panic on take-failure.** When the second system tries to take `R` and finds it already gone, panic. Only fires under parallelism (sequential case takes and puts back cleanly), and surfaces the error far from the registration site.

B catches the bug at the registration site (the actionable location), aligns the phase-as-disjoint-write-set boundary with the upcoming parallel scheduler, and costs one `HashSet<TypeId>` per phase plus one lookup per registration — trivial.

**Recommendation: B — registration-time panic on duplicate `&mut R`.** Panic message: `"phase '{name}' already has a mutable system declaring &mut {type_name}"`. Two-stage mutation of the same resource is expressed by splitting into two phases — explicit at the call site and compatible with future parallel scheduling.

### D5 — Intra-phase ordering

Within a single phase, how do mut systems and read-only systems interleave?

The default in feature 2 is *registration order* for systems within a phase. The natural extension: mut systems and read-only systems live on the same per-phase list and run in registration order. Each system sees `R` as it is at the moment that system runs.

- **Option A — Registration order, mixed.** Mut and read-only systems share one ordered list. Each sees `R` as of immediately before it runs.
- **Option B — Mut-first bucketing.** All mut systems run first within a phase, then all read-only systems. Read-only systems always see post-mutation `R`. Predictable but loses interleaving control.
- **Option C — Read-first bucketing.** Inverse of B. Read-only systems always see pre-mutation `R`. Same loss of control.

A preserves the user's intent and matches the existing within-phase ordering rule.

**Recommendation: A — registration order, mixed, but treat the ordering between mut and read-only systems within one phase as an implementation detail consumers should not rely on.** Once feature 3 lands, the in-phase scheduler is free to run non-conflicting reads in parallel with (or around) the phase's mut system, so any consumer that depends on "read-only system sees pre-/post-mutation `R`" is writing brittle code. The rule consumers should follow: **if ordering matters, split into two phases** — the phase boundary is the only contract the parallel scheduler will honor. The documentation for `Phase::with_mut_system` calls this out explicitly.

### D6 — Spawn / despawn from a mutable system

Should the mut system have `&mut World`-like spawn/despawn capability beyond `&mut R`?

- **Option A — Proposals only.** Spawn/despawn/component-change go through `Vec<Proposal>` exactly as a read-only system would. The mut system's *only* extra capability is `&mut R`.
- **Option B — `&mut World` for spawn/despawn too.** The mut system can directly mutate the world's entity set. Loses the unified proposal-applied-at-phase-end model.

A is consistent with the framework's existing invariant: *all* entity/component changes flow through proposals and the reduce/apply pass. Relaxing that for mut systems would create a confusing two-tier model where some mutations are immediate and others deferred. Stay uniform.

B has no consumer pushing for it (motivation.md explicitly doesn't need it).

**Recommendation: A — proposals only for entities/components; `&mut R` is the only addition for mut systems.**

### D7 — Proposal pipeline interaction

The mut system returns `Vec<Proposal>` *and* mutates `R` during its run. When does each apply?

- `R` mutation is immediate (in-place via `&mut R`), visible to the next system in the phase that reads `R` via `world.resource::<R>()`.
- Proposals are collected as usual and applied at the phase's end (despawn-before-reduce-before-spawn).

This means within a single phase: `R` reflects mut-system writes immediately; components/entities only update at the apply pass. The asymmetry is real but unavoidable — components go through reducers (which require the collect-then-reduce step), resources don't (one writer, no conflict resolution).

For a cross-phase case: phase A's mut system mutates `R` → phase A's apply pass runs → phase B starts with both `R` *and* component/entity changes fully visible. The semantics is what every consumer would assume.

**Recommendation: confirmed — `R` mutated in-place during `system.run`; proposals applied at phase's apply pass.** Document this clearly in `Phase::with_mut_system`'s doc.

### D8 — Test coverage

The contract has several load-bearing claims. Tests are scoped to outcomes the parallel-future scheduler will still honor — intra-phase mut↔read-only ordering is explicitly *not* tested (per D5, that's brittle ground).

1. **Mut system mutates and reads back.** Register a mut system that writes a known value to `R`; assert via `world.resource::<R>()` after `step`.
2. **Other resources still readable via `world.resource::<OtherR>()` from mut system.** Mut system writes `R1`, reads `R2` mid-body; both behave correctly.
3. **Cross-phase: phase A mutates, phase B reads post-mutation state.** The basic chain. This is the only ordering guarantee consumers should depend on.
4. **Mut system proposals apply at the phase's apply pass.** Mut system mutates `R` and emits `Proposal::set` for a component; assert both took effect.
5. **Duplicate `&mut R` on a phase panics at registration.** `Phase::new("x").with_mut_system(a).with_mut_system(b)` where both declare `&mut R` panics on the second `with_mut_system`. Panic message includes the phase name and the resource type name.
6. **Two-arity mut system.** A system with signature `fn(&World, &mut R1, &mut R2) -> Vec<Proposal>` registers via `Phase::with_mut_system`, mutates both, both visible after `step`.
7. **Four-arity mut system.** A system with signature `fn(&World, &mut R1, &mut R2, &mut R3, &mut R4) -> Vec<Proposal>` registers and runs end-to-end. Confirms the highest-arity blanket impl wires up.
8. **Duplicate detection covers multi-arity.** Two systems where the second's declared resources overlap by one with the first (e.g., first declares `&mut R1, &mut R2`; second declares `&mut R2, &mut R3`) panics at registration of the second.
9. **`World::resource_mut::<R>()` from outside the schedule.** Direct call on `&mut World` (the `Game::randomize` pattern from motivation.md).
10. **`Phase::step` in isolation with a mut system.** Mirrors feature 2's `phase_step_can_be_called_without_a_schedule` test, extended to cover a mut system.
11. **Backward compatibility for read-only-only phases.** The four existing test files keep passing unchanged (Conway, default-reducer, multi-systems-position, continuous-systems-position — none register mut systems, so no behavior change).

**Recommendation:** new file `tests/it-mutable-resources.rs` for 1–10; test 11 is the existing suite continuing to pass.

### D9 — Wasm

Not a concern for ESC. **Confirmed.**

### D10 (new) — `World::resource_mut`

The evolution sim's `Game::randomize` and `Game::clear` already hold `&mut self.world` and need to mutate `FoodGrid` from outside the schedule. They need a `World::resource_mut::<R>() -> Option<&mut R>` accessor — counterpart to today's `World::resource::<R>()`.

Three call sites in this feature:
1. The user, outside the schedule, with `&mut World`.
2. The mut-system machinery internally (via `take_resource` / `insert_resource`, not `resource_mut`).
3. Tests for both of the above.

- **Option A — Ship `World::resource_mut` as part of this feature.** Natural counterpart to `World::resource`. Needed by the motivating consumer.
- **Option B — Defer to a separate task.** Forces consumers to use take/insert manually outside the schedule. Awkward.

**Recommendation: A — ship with this feature.** Signature: `pub fn resource_mut<R: Resource>(&mut self) -> Option<&mut R>`. Implementation just delegates to a new `Resources::get_mut`.

### D11 (new) — Implementation strategy: take/run/insert vs. unsafe split borrow

The borrow-checker challenge: give the system both `&World` and `&mut R` from a `&mut World` we hold.

- **Option A — Take/run/insert.** Inside the mut-system wrapper: `let r = world.take_resource::<R>().unwrap(); let proposals = system(&*world, &mut r); world.insert_resource(r); proposals`. The `&*world` immutable reborrow is valid because `R` is not on the world (we just took it out, no aliasing). Pure safe Rust. Cost: two `HashMap` ops per mut-system invocation (~hundreds of nanoseconds total). Negligible.
- **Option B — Unsafe split borrow.** Raw-pointer dance to fabricate `&World` and `&mut R` without removing `R`. Faster (no HashMap ops) but unsafe. Soundness fragile: any code path that re-accesses `R` through `&World` during the system's run is UB.
- **Option C — Refactor `World` internals to split `resources` from the rest.** Lets the borrow checker prove disjoint access without unsafe and without the take-out cost. Touches a lot of code; the win over A is irrelevant at our throughput.

A is the safe Rust default with a trivial perf cost. The only edge case: if a mut system **panics**, the resource is dropped from the world (it's still owned by the local `r`, which Drop runs during unwinding). Acceptable — panics in systems indicate bugs that need fixing, not a recovery path; consistent with the existing missing-reducer panic in `Phase::step` which also leaves world state mid-flight. Document the caveat in `Phase::with_mut_system`'s doc.

**Recommendation: A — take/run/insert.** Pure safe Rust, trivial cost, no soundness surface to audit. Panic semantics documented; revisit only if a real consumer asks.

### D12 (new) — Naming

The new builder method on `Phase`. Candidates:

- `with_mut_system(system)` — symmetric with `with_system`, names the mutability explicitly. Bevy-adjacent.
- `with_writing_system(system)` — semantic but verbose.
- `with_resource_writer(system)` — heavy.
- `with_system_mut::<R>(system)` — typed but turbofish-heavy at the call site.

Symmetry with `with_system` is the strongest argument. Type inference from the function signature means no turbofish needed — `Phase::with_mut_system(food_growth)` is enough when `food_growth: fn(&World, &mut FoodGrid) -> Vec<Proposal>`.

**Recommendation: `Phase::with_mut_system(system)`.**

### D13 (new) — Phase internal storage

Phase today stores `systems: Vec<Arc<dyn System>>` (per feature 2). After this feature it needs to store both read-only and mut systems in registration order (D5) plus the `mut_resources` HashSet for the duplicate-detection check (D4).

- **Option A — Enum.** `enum PhaseEntry { Read(Arc<dyn System>), Mut(Arc<dyn ErasedMutSystem>) }`; phase holds `Vec<PhaseEntry>` plus `mut_resources: HashSet<TypeId>`. Match-dispatched in `Phase::step`. Simple, type-safe.
- **Option B — Common erased trait.** Internal `trait PhaseSystem { fn run(&self, world: &mut World) -> Vec<Proposal>; }` with two impls (one wrapping `Arc<dyn System>`, one doing the take/run/insert). Phase holds `Vec<Arc<dyn PhaseSystem>>`. Extensible (third kind possible later) at the cost of one extra internal trait.

Both work. A is more direct given exactly two kinds; B is more extensible. The framework has no current need for a third kind, and adding one later means migrating from enum to trait — but that's an internal refactor, not a public API change.

**Recommendation: A — enum + side-table.** Two variants is the right number; the dispatch is one match arm. `Phase` gains:

```rust
pub(crate) entries: Vec<PhaseEntry>,
pub(crate) mut_resources: HashSet<TypeId>,
```

For the mut variant, the multi-arity decision in D2 cascades through the erasure machinery. The shapes:

- A pub(crate) trait:
  ```rust
  pub(crate) trait ErasedMutSystem: Send + Sync {
      fn run(&self, world: &mut World) -> Vec<Proposal>;
      fn resource_type_ids(&self) -> &'static [TypeId];
  }
  ```
- Four pub(crate) wrappers `ErasedMut1<R1, F>`, `ErasedMut2<R1, R2, F>`, `ErasedMut3<R1, R2, R3, F>`, `ErasedMut4<R1, R2, R3, R4, F>` — each implements `ErasedMutSystem`. The `run` method does the take/run/insert dance for each declared resource; `resource_type_ids` returns a `&'static [TypeId]` produced by an associated helper.
- A public marker-typed trait `IntoErasedMutSystem<Marker>` with four blanket impls (`Marker = (R1,)`, `(R1, R2)`, `(R1, R2, R3)`, `(R1, R2, R3, R4)`), each `into_erased(self)`-producing the matching `ErasedMutN`. `Phase::with_mut_system<S, M>(self, system: S) -> Self where S: IntoErasedMutSystem<M>` calls into it; Rust picks the impl from the function's arity, no turbofish.

The marker types (`(R1,)`, etc.) exist purely to satisfy Rust's coherence rules — the user never names them. `IntoErasedMutSystem` is the only public trait this feature adds; everything else stays `pub(crate)`.

The take/run/insert order for multi-arity: take resources left-to-right, run the system, insert in reverse order. (Insert order does not matter for correctness — Resources is keyed by `TypeId` — but reverse is conventional and matches drop order.)

## Sequencing notes / risk

Single substantive change set, comparable in size to feature 2 (most of the bulk is the four-arity erasure machinery):

- New pub(crate) trait `ErasedMutSystem` and four pub(crate) wrappers `ErasedMut1`..`ErasedMut4` in `src/erased.rs`, alongside the existing `Erased<C, R>` reducer machinery.
- New public trait `IntoErasedMutSystem<Marker>` with four blanket impls (the only public trait this feature adds).
- New `PhaseEntry` enum + storage change in `src/phase.rs`, plus `mut_resources: HashSet<TypeId>` for duplicate detection.
- New `Phase::with_mut_system(system)` builder; panics on duplicate `&mut R` registration via the side-table check.
- New `World::resource_mut<R>()` accessor + `Resources::get_mut`.
- Internal `World::take_resource<R>()` + `Resources::remove` for the take/run/insert path. Crate-visible only.
- `Phase::step` dispatch updated for the enum, with the take/run/insert call path for mut entries.

**Public API delta:**
- **New:** `Phase::with_mut_system`, `World::resource_mut`, `IntoErasedMutSystem` (visible but not nameable in practice — exists to anchor blanket impls).
- **Unchanged:** every existing type, trait, and method. Read-only system signature unchanged. Existing tests pass without edits.

**Risk:** medium. Larger than the take/run/insert mechanic alone — the four-arity erasure scaffolding is a chunk of mechanical code that needs to compile under `#![deny(missing_docs)]`-equivalent doc gates. The borrow-checker dance per-arity is one line of safe Rust (`&*world`). Conway and the other existing integration tests act as the no-regression net for read-only-only phases.

**Plan-level details (tracked here so `plan.md` doesn't miss them):**
- `Phase::with_mut_system` is `#[must_use]` like its siblings.
- `Phase::with_mut_system`'s doc covers: take/run/insert semantics (while the mut system runs, the declared resource(s) are absent from the world; the system body uses the `&mut R` parameters, not `world.resource::<R>()`); the panic-loses-resource caveat; the duplicate-`&mut R` registration panic; and the D5 caveat ("don't depend on the relative ordering between mut and read-only systems within a phase — split into separate phases if ordering matters").
- `World::resource_mut`'s doc mirrors `World::resource` with the mutation note.
- `ErasedMutSystem`, the four `ErasedMutN` wrappers, `PhaseEntry`, and `mut_resources` are pub(crate); no public re-export.
- `IntoErasedMutSystem` is re-exported from the prelude alongside `Phase`.

## What `plan.md` will contain

Assuming recommendations stand, `plan.md` lays out:

1. **Resource accessors.** Add `World::resource_mut`, internal `World::take_resource`, and corresponding `Resources::get_mut` / `Resources::remove`. Pure additions; no behavior change. Existing tests still pass.
2. **Erasure machinery.** Add the pub(crate) `ErasedMutSystem` trait, the four pub(crate) wrappers `ErasedMut1`..`ErasedMut4`, and the public `IntoErasedMutSystem<Marker>` trait with four blanket impls in `src/erased.rs`. Each wrapper does the take/run/insert dance for its arity and reports its `resource_type_ids()`. No `Phase` change yet — this step compiles in isolation, exercised only by the new public trait being importable.
3. **Phase storage + builder.** Migrate `systems: Vec<Arc<dyn System>>` to `entries: Vec<PhaseEntry>` and add `mut_resources: HashSet<TypeId>` for duplicate detection. Add `Phase::with_mut_system(system)` (panics on overlap with the side-table). Update `Phase::step` dispatch on the enum, calling the take/run/insert path for `Mut` entries. Update the manual `Debug` impl to report mut-entry count.
4. **Prelude re-export.** Add `IntoErasedMutSystem` to `esc::prelude`.
5. **Tests.** New `tests/it-mutable-resources.rs` covering D8's ten cases. Test 11 (backward compatibility) is the existing suite continuing to pass.
6. **Doc pass.** Documentation for `Phase::with_mut_system`, `World::resource_mut`, and `IntoErasedMutSystem` per the plan-level details above. Confirm `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` is clean.

Each step ends green under `cargo test`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo fmt --check`.
