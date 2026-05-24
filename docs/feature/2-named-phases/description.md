# Feature - Description: Named phases for the schedule

## Problem

A `Schedule` today is a flat list of systems, ordered by registration. The evolution simulation's schedule is the canonical example of where this gets fragile:

```rust
let schedule = Schedule::default()
    .with_system(microbe_direction)
    .with_system(microbe_movement)
    .with_system(microbe_hunger)
    .with_system(microbe_reproduction)
    .with_system(microbe_die)
    .with_system(microbe_eat)
    .with_system(food_growth)
    .with_system(spawn_food)
    ...
```

Three problems with this shape:

1. **Order is positional and silent.** `microbe_eat` runs before `food_growth` runs before `spawn_food` — this is a real correctness invariant (eaten cells should not grow this tick; newly spawned food should not be growth-multiplied this tick), but nothing in the code says so. A reader has to infer it from system semantics.
2. **Adding a system means picking a slot.** A new "food_decay" system goes... where? Before or after eat? Before or after growth? The answer depends on intent, but the choice is silent and easy to get wrong.
3. **Groups of related systems aren't grouped.** All microbe systems happen to be adjacent in the registration order, but nothing enforces it. A future contributor adding a `food_diffuse` system between them wouldn't get a warning.

Adjacent ECS frameworks all solve this with some flavor of named ordering: bevy uses `Schedule` labels and `SystemSet`s, Specs uses `SystemBuilder::with(...).dep("name")`, etc. esc has avoided this so far because the schedules have been small and the invariants weak. Both are starting to bend.

## What we want

A `Phase` is a value that owns its systems and reducers; a `Schedule` is an ordered list of phases. The minimal sketch:

```rust
let schedule = Schedule::default()
    .with_phase(Phase::new("sense").with_system(microbe_direction))
    .with_phase(
        Phase::new("act")
            .with_system(microbe_movement)
            .with_system(microbe_hunger)
            .with_system(microbe_reproduction)
            .with_system(microbe_die),
    )
    .with_phase(
        Phase::new("consume")
            .with_system(microbe_eat)
            .with_default_strategy(DefaultStrategy::LastWriteWins),
    )
    .with_phase(Phase::new("tick").with_system(food_growth))
    .with_phase(Phase::new("spawn").with_system(spawn_food));
```

Phases run in registration order, with the full proposal/reduce/apply pipeline executed once per phase. Systems within a phase run in registration order (or in arbitrary order if parallelism lands). The phases *say what they are for*, and the food invariant ("consume before tick before spawn") becomes load-bearing in execution: by the time the `tick` phase's `food_growth` reads the grid, the `consume` phase's eating has already removed the bitten cells.

The contract:

- A `Phase` is a value: `Phase::new("name").with_system(...).with_reducer::<C, _>(...).with_default_strategy(...)`. Systems, reducers, and the default strategy are attached to the phase, not the schedule.
- A `Schedule` is an ordered list of phases: `Schedule::default().with_phase(a).with_phase(b)`. Phases execute in registration order; the framework will not reorder them.
- A system belongs to exactly one phase (the one it was registered on).
- **Each phase is a full `step` cycle.** Within a phase, systems run, proposals are collected, then despawn-before-reduce-before-spawn is applied — before the next phase begins. Systems in phase B observe the fully-mutated world produced by phase A, not a pre-reduction snapshot of it.
- **Cross-phase entity references are first-class.** An entity spawned by phase A's systems exists by the time phase B runs (the spawn was applied between phases), so phase B can `world.query()` it and emit proposals against it. Symmetrically, an entity despawned in A is gone by B. This composes with future change-detection filters (`docs/feature/5-lifecycle-events`): once `query().added::<C>()` / `.changed::<C>()` lands, a "react in phase B to phase A's spawns" pattern becomes a natural one-liner.
- Reducers and the default strategy live on the phase, not the schedule. **Each phase's reduce pass uses only its own registry — no inheritance, no cross-phase fallback, no schedule-level default.** If phase A's systems propose for a component, phase A must have a reducer (or default strategy) covering it; otherwise the reduce pass panics, even if another phase has a matching reducer. The same component type may carry different reducers in different phases — intentional, useful for distinct semantics across phases (e.g. last-write-wins in one, accumulator in another).
- `Phase::step(&self, world: &mut World)` is public: a phase can be stepped directly against a world for testing or specialized embedding. `Schedule::step` is conceptually `for phase in &self.phases { phase.step(world); }`.
- `Phase` is `Clone`. To run the same logical phase twice in a schedule (e.g. a `cleanup` phase mid-tick *and* end-of-tick), clone it: `.with_phase(cleanup.clone()).with_phase(other).with_phase(cleanup)`. The implementation cost of cloneable systems is an open question (D9 below).
- There is no flat-list `Schedule::with_system(...)` shortcut. Every system must live in a phase, even single-system schedules (`Schedule::default().with_phase(Phase::new("tick").with_system(life))`).

## What stays the same

- The read-only system signature.
- Proposal / reducer pipeline and despawn-before-reduce-before-spawn apply order — now executed once per phase, with identical semantics within each phase.
- The `Reducer<C>` trait and `DefaultStrategy` enum from `docs/feature/1-default-reducer` — same mechanism, now registered on a `Phase` instead of a `Schedule`.
- Resources live on the `World`, not on phases — one shared store, visible to every phase, unchanged from today.

## Open design questions (for research)

These need to be resolved before any code moves. Three questions from the original sketch have been folded into the contract above: phase identifiers (phases are values, not a closed enum), phase ordering (registration order on the schedule), and backward compatibility (no flat fallback — every system migrates into a phase).

1. **Within-phase ordering.** Three candidates:
   - **Registration order** — simplest, deterministic, no new mechanism. Matches today's behavior within a phase.
   - **Alphabetical / hash-sorted** — discourages reliance on order entirely; forces users to declare deps if they care.
   - **Topological from declared dependencies** — most powerful (`system_a.before(system_b)`), most complex; needs a real graph implementation.
2. **Cross-phase dependencies.** With each phase running its own full pipeline, phase ordering subsumes "system in phase B sees phase A's effects" — by the time B starts, A's proposals have been reduced and applied. The remaining question is finer-grained per-system `.after(...)` *within* a phase, which is a separate (deferred) feature; cross-phase ordering is implicit in the phase order itself.
3. **Empty phases.** A phase declared but with no registered systems — silently skipped, or reported in diagnostic output? Pure optimization / ergonomics question now that the contract makes "empty phase = no-op step" the correct semantics.
4. **Diagnostics and naming.** Can the schedule print its phase / system layout at runtime for debugging? Bevy has `bevy_mod_debugdump` for this; esc has nothing today. Adjacent sub-question: is the phase name (`Phase::new("name")`) required, or do we want an anonymous `Phase::default()` constructor that produces an unnamed phase?
5. **Interaction with parallel scheduling (`docs/feature/3-parallel-systems`).** Phases as parallelism barriers — systems within a phase run in parallel, phases run sequentially. Because each phase is a full reduce-and-apply cycle, the world is fully settled between phases, so parallel scheduling within a phase always starts from a clean snapshot. Matches bevy's natural model.
6. **Interaction with mutable resource access (`docs/feature/4-mutable-resources`).** A `&mut FoodGrid` system in a `tick` phase vs. a read-only `FoodGrid` system in a `consume` phase — the phase order naturally serializes them, and because the earlier phase's mutations are applied before the later phase begins, the read in the later phase sees the post-mutation state. No extra coordination needed.
7. **Migration story.** All existing schedules (Conway test, evolution sim) migrate to phase-based registration; there is no flat fallback. The doc should show before / after for both.
8. **Per-phase cost.** N phases means N reduce-and-apply passes per tick instead of one. For small schedules (Conway, today's evolution sim) this is negligible; for very large schedules with many phases and few systems per phase, it could be a real cost. Open question: is this acceptable as a flat tradeoff, or should the schedule special-case "phase with no systems" / "phase with no proposals" to skip the apply pass?
9. **Phase clone mechanism.** With `Phase: Clone` in the contract, the system and reducer storage inside a phase must support cheap cloning. Candidates:
   - **`Arc<dyn System>` / `Arc<dyn ErasedReducer>`** — share by reference count; cheap clone, no API change for system authors. Today these are stored as `Box<dyn ...>` in `Schedule`.
   - **`Clone` bound on `System`** — every system implementation must be cloneable; trait grows a `clone_box`-style method. More restrictive than today.
   - **Hybrid** — `Arc` by default with an escape hatch for non-shareable systems. Probably overkill.
   The natural answer is `Arc`-based storage: cheap, no churn for authors of the read-only `fn(&World) -> Vec<Proposal>` systems we have today, satisfies `Phase: Clone` trivially. Confirmation belongs in research.

## Non-goals

- **Full dependency graph between systems.** `Phase` groups are coarser-grained than per-system `.before()/.after()` declarations. The latter is a separate, more complex feature; this idea stops at phase granularity.
- **Per-system priorities within a phase.** Within-phase order is registration-order (or whatever D1 picks), not user-tunable priorities.
- **Time-based or rate-based scheduling.** "Run every N ticks" / "run at most every 100ms" is a different concern (`Schedule::run_every`, `RunCriteria`); out of scope.
- **A built-in `Phase::Render`.** Phases group execution; they don't bind to rendering or any specific consumer concern. Whatever the user calls `Phase::Render` is just a label.
- **Parallel scheduling itself.** Separate feature (`docs/feature/3-parallel-systems`); phases compose with it but don't depend on it.
