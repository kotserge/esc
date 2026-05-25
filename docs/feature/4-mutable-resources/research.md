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

A real consumer (the evolution sim's eventual `maintain_indices` shape) plausibly wants `&mut SpatialIndex` + `&mut FactionCounts` in one system, because keeping them in lock-step is the point. Splitting them across two phases would insert a full reduce/apply pass between them *and* lose the atomicity of the joint update — the wrong tool when the two updates are inherently one operation.

**Decision: A + C, supporting 1–4 mut resources per system.** One public builder `Phase::with_mut_system(system)` accepts any function matching one of four arity-specific blanket impls. The mechanism is a marker-typed trait `IntoErasedMutSystem<Marker>` with four impls (Marker = `(R1,)`, `(R1, R2)`, `(R1, R2, R3)`, `(R1, R2, R3, R4)` for trait disambiguation), each producing a different `ErasedMutN` wrapper. Rust picks the right impl from the function's signature; the user writes no turbofish.

Capping at 4 keeps the hand-written erasure machinery bounded; extending to 5+ is additive (one new impl + one new wrapper) if a consumer ever pushes for it.

### D3 — Read-only resource access from mutable systems

Inside a mut system body, how does the user read *other* resources?

The natural answer: via `world.resource::<OtherR>()`, same as a read-only system. The mut system has `&World` as its first parameter, so this just works. The only resource that *isn't* readable through `world.resource::<R>()` during the system's body is the declared `R` itself — but the system has `&mut R` directly, so it doesn't need to.

This is mechanically forced by the take/run/insert implementation strategy (D11): while `R` is taken out of the world for the duration of the system's run, every other resource is still on the world and reachable through `&World`.

**Recommendation: confirmed — `world.resource::<OtherR>()` for any resource other than the declared `R`.** No new API.

### D4 — Conflict detection

Two systems both registered with `&mut FoodGrid` on the same phase. What happens?

A phase makes no ordering guarantees between its systems (see D5) — the scheduler is free to run them in any order, and in parallel once feature 3 lands. That makes "two mut systems on the same `R` in one phase" unconditionally wrong: there's no execution model under which the outcome is well-defined. The right place to catch the mistake is registration time, at the call site that introduced it.

- **Option A — No detection.** Cheapest, but defers the failure to either a confusing runtime panic (when the second take fails under parallelism) or, worse, a silent ordering-dependent result. Both are far from the call site that caused the bug.
- **Option B — Registration-time panic.** Forbid duplicate `&mut R` registrations on a phase. `Phase` keeps a `mut_resources: HashSet<TypeId>` populated as mut systems are registered; `with_mut_system` panics on duplicate insertion. Each `ErasedMutSystem` exposes a `resource_type_ids() -> &'static [TypeId]` so multi-arity registrations (D2) check all their declared resources at once.
- **Option C — Runtime panic on take-failure.** Fires only when the second take actually loses the race (parallel future) and surfaces the error far from the registration site.

B catches the bug at the registration site (the actionable location), enforces the phase-as-disjoint-write-set invariant the parallel scheduler will rely on, and costs one `HashSet<TypeId>` per phase plus one lookup per registration — trivial.

**Recommendation: B — registration-time panic on duplicate `&mut R`.** Panic message: `"phase '{name}' already has a mutable system declaring &mut {type_name}"`. Two-stage mutation of the same resource is expressed by splitting into two phases — explicit at the call site and consistent with the future parallel scheduler.

### D5 — Intra-phase ordering

Within a single phase, how do mut systems and read-only systems interleave?

They don't — by contract. A phase makes no ordering guarantees between the systems registered on it. The parallel scheduler (feature 3) needs that freedom to run non-conflicting systems concurrently; baking any ordering rule into the phase contract now would force feature 3 to either break consumers or carve out exceptions. So the rule is the same for both mut and read-only systems: **the only ordering guarantee the framework offers is the phase boundary.**

What this means concretely:

- Two read-only systems in the same phase: order unspecified.
- A read-only system and a mut system on the same phase, where the read-only system queries the mut system's `R`: **forbidden, enforced at runtime.** The framework locks `R` for the entire phase; any `world.resource::<R>()` call from another system in the phase panics. See D14.
- A mut system's emitted proposals are visible only after the phase's apply pass (D7) — never to another system in the same phase.

**Consumer rule: if ordering matters between two systems, put them in separate phases.** The phase boundary runs the full reduce/apply pass and is the contract every scheduler past, present, and future will honor.

Implementation note: the sequential scheduler today iterates entries in registration order because that's the simplest deterministic choice. That's *implementation*, not contract — documentation explicitly tells consumers not to rely on it, and the parallel scheduler will be free to reorder.

### D6 — Spawn / despawn from a mutable system

Should the mut system have `&mut World`-like spawn/despawn capability beyond `&mut R`?

- **Option A — Proposals only.** Spawn/despawn/component-change go through `Vec<Proposal>` exactly as a read-only system would. The mut system's *only* extra capability is `&mut R`.
- **Option B — `&mut World` for spawn/despawn too.** The mut system can directly mutate the world's entity set. Loses the unified proposal-applied-at-phase-end model.

A is consistent with the framework's existing invariant: *all* entity/component changes flow through proposals and the reduce/apply pass. Relaxing that for mut systems would create a confusing two-tier model where some mutations are immediate and others deferred. Stay uniform.

B has no consumer pushing for it (motivation.md explicitly doesn't need it).

**Recommendation: A — proposals only for entities/components; `&mut R` is the only addition for mut systems.**

### D7 — Proposal pipeline interaction

The mut system returns `Vec<Proposal>` *and* mutates `R` during its run. When does each apply?

- `R` mutation is in-place via `&mut R` during the system's run. The next *phase* sees the new `R`; within the same phase, no other system can read `R` at all (D5 + D14: `R` is locked phase-wide, reads panic).
- Proposals are collected as usual and applied at the phase's end (despawn-before-reduce-before-spawn). Other systems in the same phase do not see the mutated components; the next phase does.

For a cross-phase case: phase A's mut system mutates `R` → phase A's apply pass runs → phase A's resource lock releases → phase B starts with both `R` *and* component/entity changes fully visible. This is the only observation order consumers should rely on, and it's what every consumer would assume.

**Recommendation: confirmed — `R` mutated in-place during `system.run`; proposals applied at phase's apply pass; both observable from the next phase.** Document this clearly in `Phase::with_mut_system`'s doc.

### D8 — Test coverage

The contract has several load-bearing claims. Tests are scoped to outcomes the parallel-future scheduler will still honor — intra-phase ordering is explicitly *not* tested (per D5, the framework gives no such guarantees).

1. **Mut system mutates and reads back.** Register a mut system that writes a known value to `R`; assert via `world.resource::<R>()` after `step`.
2. **Other resources still readable via `world.resource::<OtherR>()` from mut system.** Mut system writes `R1`, reads `R2` mid-body via `world.resource::<R2>()`; both `R1` and the observation behave correctly when checked after `step`.
3. **Cross-phase: phase A mutates, phase B reads post-mutation state.** The basic chain. This is the only ordering guarantee consumers depend on.
4. **Mut system proposals apply at the phase's apply pass.** Mut system mutates `R` and emits `Proposal::set` for a component; after `step` both the `R` mutation and the component change are observable.
5. **Duplicate `&mut R` on a phase panics at registration.** `Phase::new("x").with_mut_system(a).with_mut_system(b)` where both declare `&mut R` panics on the second `with_mut_system`. Panic message includes the phase name and the resource type name.
6. **Read-only system reading a phase-locked resource panics.** Phase contains a mut system on `R` and a read-only system that calls `world.resource::<R>()`. `step` panics with a message naming the phase and the resource type, instructing the user to move the reader to a different phase. (D14.)
7. **Two-arity mut system.** A system with signature `fn(&World, &mut R1, &mut R2) -> Vec<Proposal>` registers via `Phase::with_mut_system`, mutates both, both visible after `step`.
8. **Four-arity mut system.** A system with signature `fn(&World, &mut R1, &mut R2, &mut R3, &mut R4) -> Vec<Proposal>` registers and runs end-to-end. Confirms the highest-arity blanket impl wires up.
9. **Duplicate detection covers multi-arity.** Two systems where the second's declared resources overlap by one with the first (e.g., first declares `&mut R1, &mut R2`; second declares `&mut R2, &mut R3`) panics at registration of the second.
10. **`World::resource_mut::<R>()` from outside the schedule.** Direct call on `&mut World` (the `Game::randomize` pattern from motivation.md). Locks do not interfere — there is no active phase outside `Phase::step`.
11. **`Phase::step` in isolation with a mut system.** Mirrors feature 2's `phase_step_can_be_called_without_a_schedule` test, extended to cover a mut system.
12. **Missing-resource panic message.** Phase declares a mut system on `R` but the user never inserted `R`. `step` panics with `"phase 'X' has a mutable system declaring &mut R but no such resource is inserted on the world"`. (D15.)
13. **Consistency on mut-system panic.** Mut system on `R` panics mid-execution; assert (a) the panic propagates, (b) after catching it via `std::panic::catch_unwind` the test asserts `world.resource::<R>().is_some()` — i.e., `R` is back on the world. (D16, Site 1.)
14. **Consistency on read-system panic.** Phase with a mut system on `R1` and a read-only system that panics. After catching: `R1` is back on the world AND a fresh `Phase::step` on the same world (with a different mut system on `R2`) runs successfully — i.e., the lock from the prior panicked step was released. (D16, Site 2.)
15. **Backward compatibility for read-only-only phases.** The four existing test files keep passing unchanged (Conway, default-reducer, multi-systems-position, continuous-systems-position — none register mut systems, so no behavior change).

**Recommendation:** new file `tests/it-mutable-resources.rs` for 1–14; test 15 is the existing suite continuing to pass.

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

The borrow-checker challenge: give the mut system both `&World` and `&mut R` from a `&mut World` we hold. This pairs with the phase-scope lock (D14) — the lock prevents *other* systems from reading `R`; this section is about how the declared mut system gets its `&mut R` in the first place.

- **Option A — Take/run/insert.** Inside the mut-system wrapper: `let r = world.take_resource::<R>().unwrap_or_else(|| panic!(/* D15 */)); let proposals = system(&*world, &mut r); world.insert_resource(r); proposals`. The `&*world` immutable reborrow is valid because `R` is not on the world (we just took it out, no aliasing). Pure safe Rust. Cost: two `HashMap` ops per mut-system invocation (~hundreds of nanoseconds total). Negligible.
- **Option B — Unsafe split borrow.** Raw-pointer dance to fabricate `&World` and `&mut R` without removing `R`. Faster (no HashMap ops) but unsafe. Soundness fragile: any code path that re-accesses `R` through `&World` during the system's run is UB.
- **Option C — Refactor `World` internals to split `resources` from the rest.** Lets the borrow checker prove disjoint access without unsafe and without the take-out cost. Touches a lot of code; the win over A is irrelevant at our throughput.

A is the safe Rust default with a trivial perf cost. The take/run/insert window is per-mut-system; combined with D14's phase-scope lock and D16's panic-safe restoration, the full picture is:

```
Phase::step(world):
    world.lock_resources(phase_name, mut_resources)
    catch_unwind:
        for entry in entries:
            match entry:
                Read(s)  -> proposals.extend(s.run(world))               # world.resource::<R>() for any locked R panics
                Mut(w)   -> proposals.extend(w.take_run_insert(world))   # w briefly removes its declared resources, runs, puts them back (panic-safe)
    world.unlock_resources()
    on panic: resume_unwind
    reduce_and_apply(world, proposals)
```

Panic safety is handled in D16: a mut system that panics still has its resource put back (via `Option<R>` slot + `catch_unwind`), and the phase lock is released regardless of whether any system panicked.

**Recommendation: A — take/run/insert at the per-system level, inside the phase-scope lock from D14, wrapped in the panic-safe restoration from D16.** Pure safe Rust, trivial cost, no soundness surface to audit.

### D12 (new) — Naming

The new builder method on `Phase`. Candidates:

- `with_mut_system(system)` — symmetric with `with_system`, names the mutability explicitly. Bevy-adjacent.
- `with_writing_system(system)` — semantic but verbose.
- `with_resource_writer(system)` — heavy.
- `with_system_mut::<R>(system)` — typed but turbofish-heavy at the call site.

Symmetry with `with_system` is the strongest argument. Type inference from the function signature means no turbofish needed — `Phase::with_mut_system(food_growth)` is enough when `food_growth: fn(&World, &mut FoodGrid) -> Vec<Proposal>`.

**Recommendation: `Phase::with_mut_system(system)`.**

### D13 (new) — Phase internal storage

Phase today stores `systems: Vec<Arc<dyn System>>` (per feature 2). After this feature it needs to hold both read-only and mut systems in a single iterable collection — registration order is preserved by the data structure but is *not* part of the contract (D5) — plus the `mut_resources` HashSet for the duplicate-detection check (D4).

- **Option A — Enum.** `enum PhaseEntry { Read(Arc<dyn System>), Mut(Arc<dyn ErasedMutSystem>) }`; phase holds `Vec<PhaseEntry>` plus `mut_resources: HashSet<TypeId>`. Match-dispatched in `Phase::step`. Simple, type-safe.
- **Option B — Common erased trait.** Internal `trait PhaseSystem { fn run(&self, world: &mut World) -> Vec<Proposal>; }` with two impls (one wrapping `Arc<dyn System>`, one doing the take/run/insert). Phase holds `Vec<Arc<dyn PhaseSystem>>`. Extensible (third kind possible later) at the cost of one extra internal trait.

Both work. A is more direct given exactly two kinds; B is more extensible. The framework has no current need for a third kind, and adding one later means migrating from enum to trait — but that's an internal refactor, not a public API change.

A `Vec` is the natural backing store: the sequential scheduler iterates it in insertion order (deterministic, easy to reason about), and the parallel scheduler will later treat the same `Vec` as an unordered set it's free to reorder. No contract change either way.

**Recommendation: A — enum + side-table.** Two variants is the right number; the dispatch is one match arm. `Phase` gains:

```rust
pub(crate) entries: Vec<PhaseEntry>,
pub(crate) mut_resources: HashSet<TypeId>,
```

For the mut variant, the multi-arity decision in D2 cascades through the erasure machinery. The shapes:

- A pub(crate) trait:
  ```rust
  pub(crate) trait ErasedMutSystem: Send + Sync {
      fn run(&self, world: &mut World, phase_name: &str) -> Vec<Proposal>;
      fn resource_type_ids(&self) -> &'static [TypeId];
  }
  ```
  (The `phase_name` parameter is used by the wrappers to build D15's missing-resource panic message.)
- Four pub(crate) wrappers `ErasedMut1<R1, F>`, `ErasedMut2<R1, R2, F>`, `ErasedMut3<R1, R2, R3, F>`, `ErasedMut4<R1, R2, R3, R4, F>` — each implements `ErasedMutSystem`. The `run` method does the take/run/insert dance for each declared resource; `resource_type_ids` returns a `&'static [TypeId]` produced by an associated helper.
- A public marker-typed trait `IntoErasedMutSystem<Marker>` with four blanket impls (`Marker = (R1,)`, `(R1, R2)`, `(R1, R2, R3)`, `(R1, R2, R3, R4)`), each `into_erased(self)`-producing the matching `ErasedMutN`. `Phase::with_mut_system<S, M>(self, system: S) -> Self where S: IntoErasedMutSystem<M>` calls into it; Rust picks the impl from the function's arity, no turbofish.

The marker types (`(R1,)`, etc.) exist purely to satisfy Rust's coherence rules — the user never names them. `IntoErasedMutSystem` is the only public trait this feature adds; everything else stays `pub(crate)`.

The take/run/insert order for multi-arity: take resources left-to-right, run the system, insert in reverse order. (Insert order does not matter for correctness — Resources is keyed by `TypeId` — but reverse is conventional and matches drop order.)

`Phase::step` wraps the iteration in the D14 lock dance: `world.lock_resources(name, &self.mut_resources)` before iterating, `world.unlock_resources()` after the last entry runs (before reduce/apply, since reducers don't read resources).

### D14 (new) — Phase-scope read lock on mut resources

D5 forbids a read-only system in phase X from reading any `R` that a mut system in phase X declares. This decision is about how that contract is *enforced* (not just documented).

- **Option A — Documentation only.** Tell consumers "don't do it." Cheap; relies on consumer discipline. Sequential today, reads would actually succeed and return the pre-/post-mutation value depending on order — silently brittle. Under parallelism, reads would race the mut system's take/insert.
- **Option B — Soft enforcement.** Take `R` out of the world for the entire phase. `world.resource::<R>()` returns `None`. Most consumers call `.unwrap()` or `.expect("R required")`, so the failure surfaces, but the panic message is generic ("called Option::unwrap on a None value" or the user's `expect` string) and misleading — the resource *does* exist, it's just locked.
- **Option C — Loud enforcement.** `World` carries a `locked: Option<LockedResources>` field, populated by `Phase::step` at start and cleared at end. `World::resource::<R>()` (and `resource_mut`) check this set; if `R` is locked, panic with a message naming the phase and the resource type.

C is the only option that fails at the actionable site with an informative message, which is the same standard D4 sets for duplicate `&mut R` registrations.

**Recommendation: C — loud enforcement.** New pub(crate) shape on `World`:

```rust
pub(crate) struct LockedResources {
    pub(crate) phase_name: String,
    pub(crate) type_ids: HashSet<TypeId>,
}

impl World {
    pub(crate) fn lock_resources(&mut self, phase_name: &str, types: &HashSet<TypeId>) { ... }
    pub(crate) fn unlock_resources(&mut self) { ... }
}
```

`World::resource::<R>()` and `World::resource_mut::<R>()` gain one check at the top:

```rust
if let Some(lock) = &self.locked
    && lock.type_ids.contains(&TypeId::of::<R>())
{
    panic!(
        "resource '{}' is mutably borrowed by phase '{}'; \
         access via the system's &mut R parameter, \
         or move the reader to a different phase",
        std::any::type_name::<R>(),
        lock.phase_name,
    );
}
```

Outside `Phase::step`, `world.locked` is `None`, so `resource` / `resource_mut` work as before — the lock only ever fires during phase execution, which is exactly the only place the constraint applies.

Performance: one branch per `world.resource::<R>()` call. Negligible.

`String` clone of the phase name once per `Phase::step` is acceptable — this is on the per-tick path but a single short heap allocation per phase per tick is far below noise.

### D15 (new) — Missing-resource panic

If a phase contains a mut system declaring `&mut R` but no `R` was ever inserted on the world, the take/run/insert call inside `ErasedMutN::run` finds `None`. The cheap path is `.unwrap()`, which surfaces as `"called Option::unwrap on a None value at erased.rs:NNN"` — useless to the user.

The actionable path: `ErasedMutN::run` panics with a message naming both the phase and the missing resource type. The wrapper already carries the TypeIds; we additionally thread the phase name down (already in scope as `&self.name` in `Phase::step` — pass it into the wrapper's `run`).

**Recommendation: explicit panic.** Message: `"phase '{phase}' has a mutable system declaring &mut {type_name} but no such resource is inserted on the world"`. Caught at the first call site of `Phase::step`, well before the user thinks to debug.

Signature shift: `ErasedMutSystem::run(&self, world: &mut World)` becomes `ErasedMutSystem::run(&self, world: &mut World, phase_name: &str)` so the wrapper can build the message. Trivial.

### D16 (new) — Panic-safe restoration (consistency invariant)

**Core principle: after `Phase::step` returns or unwinds, the framework's structural state is consistent — the lock is released, every resource that was on the world at entry is on the world at exit.** The user's resource data may be logically inconsistent (e.g., `FoodGrid` half-updated) — that's the user's bug — but the framework's invariants do not leak.

Failure modes that need guarding:
1. **User's mut system panics mid-execution.** Without protection: `r` (owned on the stack inside `ErasedMutN::run`) drops during unwinding, leaving the world missing `R`.
2. **User's read-only system panics.** Without protection: the phase-scope lock stays set forever (until a later `Phase::step` overwrites it).
3. **Multi-arity mut system panics after taking R1 but before taking R2.** Either both or neither must end up back on the world.

Standard library tool: `std::panic::catch_unwind` + `AssertUnwindSafe` + `std::panic::resume_unwind`. No external dependencies (matches the project's no-deps rule).

Two guard sites:

**Site 1 — `ErasedMutN::run`** wraps the user call so any panic re-raises *after* `r` is put back. Sketch (1-arity):

```rust
fn run(&self, world: &mut World, phase_name: &str) -> Vec<Proposal> {
    let r = world.take_resource::<R>().unwrap_or_else(|| panic!(/* D15 message */));
    let mut slot: Option<R> = Some(r);

    let result = {
        let world: &World = &*world;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let r_mut = slot.as_mut().unwrap();
            (self.system)(world, r_mut)
        }))
    };

    if let Some(r) = slot.take() {
        world.insert_resource(r);
    }

    match result {
        Ok(proposals) => proposals,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}
```

For higher arity, the same `Option<R>` slot pattern repeats per resource. Cleanest shape: declare all `Option<Rᵢ>` slots *outside* a single `catch_unwind`; inside the closure, do the takes (writing into the slots) and then the user call; after the closure returns (Ok or Err), drain every non-empty slot back into the world; then re-raise on `Err`. One catch block, not nested. Covers both failure modes — a D15 panic partway through the take sequence and a user-system panic — with the same slot-restore code path.

**Site 2 — `Phase::step`** wraps the entry-iteration loop so the lock is always released:

```rust
fn step(&self, world: &mut World) {
    world.lock_resources(&self.name, &self.mut_resources);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut proposals = Vec::new();
        for entry in &self.entries {
            proposals.extend(match entry {
                PhaseEntry::Read(s) => s.run(&*world),
                PhaseEntry::Mut(w)  => w.run(world, &self.name),
            });
        }
        proposals
    }));

    world.unlock_resources();

    let proposals = match result {
        Ok(p) => p,
        Err(payload) => std::panic::resume_unwind(payload),
    };

    reduce_and_apply(world, proposals);
}
```

`AssertUnwindSafe` is correct here: we explicitly take responsibility for "the user's data may be inconsistent, but the framework's structural state is not."

On the pre-existing missing-reducer panic (feature 2): it fires during `reduce_and_apply` — *after* `unlock_resources` in the structure above. So the lock is already released when it fires. The world's *component* state during a reducer panic remains the existing feature 2 behavior (potentially half-applied proposals). Fixing that is out of scope for this feature, but it's a known gap if the consistency principle is ever generalized.

**Recommendation: implement Sites 1 and 2.** Cost: one `catch_unwind` per `Phase::step` + one per mut-system entry, each ~tens of ns. Well below per-tick noise. The consistency invariant becomes a documented, tested guarantee — not a comment.

## Sequencing notes / risk

Single substantive change set, comparable in size to feature 2 (most of the bulk is the four-arity erasure machinery):

- New pub(crate) trait `ErasedMutSystem` and four pub(crate) wrappers `ErasedMut1`..`ErasedMut4` in `src/erased.rs`, alongside the existing `Erased<C, R>` reducer machinery.
- New public trait `IntoErasedMutSystem<Marker>` with four blanket impls (the only public trait this feature adds).
- New `PhaseEntry` enum + storage change in `src/phase.rs`, plus `mut_resources: HashSet<TypeId>` for duplicate detection.
- New `Phase::with_mut_system(system)` builder; panics on duplicate `&mut R` registration via the side-table check.
- New `World::resource_mut<R>()` accessor + `Resources::get_mut`.
- Internal `World::take_resource<R>()` + `Resources::remove` for the take/run/insert path. Crate-visible only.
- New pub(crate) `LockedResources` + `World::lock_resources` / `World::unlock_resources` for the D14 phase-scope lock; `World::resource` / `World::resource_mut` gain a lock check at the top.
- `ErasedMutSystem::run` takes `phase_name: &str` (D15) so its panic messages name the phase. Each `ErasedMutN::run` panics with the D15 message on missing resource, and wraps the user call in `catch_unwind` per D16 to put the resource back on panic.
- `Phase::step` dispatch updated for the enum, with the take/run/insert call path for mut entries, wrapped in `lock_resources` / `unlock_resources`, and the entry-iteration loop wrapped in `catch_unwind` per D16 so the lock is always released and the panic re-raises after cleanup.

**Public API delta:**
- **New:** `Phase::with_mut_system`, `World::resource_mut`, `IntoErasedMutSystem` (visible but not nameable in practice — exists to anchor blanket impls).
- **Unchanged:** every existing type, trait, and method. Read-only system signature unchanged. Existing tests pass without edits.

**Risk:** medium. Larger than the take/run/insert mechanic alone — the four-arity erasure scaffolding is a chunk of mechanical code, and every new public item needs a docstring for `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` to stay clean. The borrow-checker dance per-arity is one line of safe Rust (`&*world`). Conway and the other existing integration tests act as the no-regression net for read-only-only phases.

**Plan-level details (tracked here so `plan.md` doesn't miss them):**
- `Phase::with_mut_system` is `#[must_use]` like its siblings.
- `Phase::with_mut_system`'s doc covers: take/run/insert semantics (while the mut system runs, the declared resource(s) are absent from the world; the system body uses the `&mut R` parameters, not `world.resource::<R>()`); the phase-scope lock (any other system in the phase calling `world.resource::<R>()` for a declared `R` panics — D14); the duplicate-`&mut R` registration panic; the missing-resource panic at step time (D15); the D5 ordering rule ("a phase makes no ordering guarantees between its systems; if ordering matters, put the systems in separate phases"); and the consistency invariant (D16: on panic, resources are restored and the lock is released — user resource data may still be logically inconsistent).
- `Phase::step`'s doc explicitly documents the consistency invariant: after return *or* panic, every resource on the world at entry is on the world at exit and the phase-scope lock is released.
- `World::resource`'s doc gains the "panics if `R` is locked by a mut system in the current phase" caveat.
- `World::resource_mut`'s doc mirrors `World::resource` with the mutation note and the same lock caveat.
- `ErasedMutSystem`, the four `ErasedMutN` wrappers, `PhaseEntry`, `mut_resources`, `LockedResources`, `World::lock_resources`, and `World::unlock_resources` are pub(crate); no public re-export.
- `IntoErasedMutSystem` is re-exported from the prelude alongside `Phase`.

## What `plan.md` will contain

Assuming recommendations stand, `plan.md` lays out:

1. **Resource accessors + lock plumbing.** Add `World::resource_mut` (public, per D10), internal `World::take_resource` (pub(crate)), `Resources::get_mut` / `Resources::remove` (private). Add `LockedResources` and `World::lock_resources` / `World::unlock_resources` (all pub(crate)), and the lock check at the top of `World::resource` / `World::resource_mut`. With no caller for the lock yet, existing tests still pass.
2. **Erasure machinery.** Add the pub(crate) `ErasedMutSystem` trait (`run(&self, world: &mut World, phase_name: &str)`), the four pub(crate) wrappers `ErasedMut1`..`ErasedMut4`, and the public `IntoErasedMutSystem<Marker>` trait with four blanket impls in `src/erased.rs`. Each wrapper: (a) panics with the D15 message on missing resource, (b) does the take/run/insert dance via `Option<R>` slots, (c) wraps the user call in `catch_unwind` per D16 so the resource is restored on panic, then re-raises. Reports its `resource_type_ids()`. No `Phase` change yet — this step compiles in isolation, exercised by the new public trait being importable.
3. **Phase storage + builder + lock dance + panic safety.** Migrate `systems: Vec<Arc<dyn System>>` to `entries: Vec<PhaseEntry>` and add `mut_resources: HashSet<TypeId>` for duplicate detection. Add `Phase::with_mut_system(system)` (panics on overlap with the side-table). Update `Phase::step` to: (a) call `world.lock_resources(name, &self.mut_resources)`, (b) wrap entry iteration in `catch_unwind` per D16, (c) call `world.unlock_resources()` unconditionally, (d) `resume_unwind` if catch caught, (e) run reduce/apply on the proposals otherwise. Update the manual `Debug` impl to report mut-entry count.
4. **Prelude re-export.** Add `IntoErasedMutSystem` to `esc::prelude`.
5. **Tests.** New `tests/it-mutable-resources.rs` covering D8's fourteen cases (tests 13 and 14 use `std::panic::catch_unwind` to verify resource restoration and lock release). Test 15 (backward compatibility) is the existing suite continuing to pass.
6. **Doc pass.** Documentation for `Phase::with_mut_system`, `Phase::step`, `World::resource`, `World::resource_mut`, and `IntoErasedMutSystem` per the plan-level details above (including the lock panic on `World::resource` / `resource_mut`, the missing-resource panic, and the consistency invariant on `Phase::step`). Confirm `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` is clean.

Each step ends green under `cargo test`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo fmt --check`.
