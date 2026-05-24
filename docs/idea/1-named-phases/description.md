# Idea - Description: Named phases for the schedule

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

A way to register systems into named phases instead of a flat list. The minimal sketch:

```rust
let schedule = Schedule::default()
    .with_system_in(Phase::Sense,    microbe_direction)
    .with_system_in(Phase::Act,      microbe_movement)
    .with_system_in(Phase::Act,      microbe_hunger)
    .with_system_in(Phase::Act,      microbe_reproduction)
    .with_system_in(Phase::Act,      microbe_die)
    .with_system_in(Phase::Consume,  microbe_eat)
    .with_system_in(Phase::Tick,     food_growth)
    .with_system_in(Phase::Spawn,    spawn_food);
```

Phases run in declared order; systems within a phase run in registration order (or in arbitrary order if parallelism lands). The phases *say what they are for*, and the food invariant ("consume before tick before spawn") is now in the type system instead of in a comment.

The contract:

- Phases are declared (either as a closed enum the framework ships, or as user-defined labels — open question).
- A system registers into exactly one phase.
- Phases execute in their declared order; the framework will not reorder across phases.
- A schedule with no phase usage works identically to today (single implicit phase, registration order).

## What stays the same

- The read-only system signature.
- Proposal / reducer pipeline and apply order.
- Default strategy (`docs/feature/1-default-reducer`).
- Flat-list registration via `with_system(...)` — opt-in feature; existing schedules unchanged.

## Open design questions (for research)

These need to be resolved before any code moves.

1. **Phase identifiers.** Closed enum shipped by the framework (`Phase::PreUpdate`, `Phase::Update`, `Phase::PostUpdate` — Bevy's pattern), or user-defined labels (string / typed)? Closed enum is simpler and matches consumers' actual needs ~80% of the time; user-defined is more flexible but invites bikeshedding ("is `Phase::Tick` really separate from `Phase::Update`?").
2. **Within-phase ordering.** Three candidates:
   - **Registration order** — simplest, deterministic, no new mechanism. Matches today's behavior within a phase.
   - **Alphabetical / hash-sorted** — discourages reliance on order entirely; forces users to declare deps if they care.
   - **Topological from declared dependencies** — most powerful (`system_a.before(system_b)`), most complex; needs a real graph implementation.
3. **Phase ordering itself.** Fixed by enum order (`Phase` variants in declaration sequence), or user-declared via `Schedule::with_phase_order(&[...])`? Fixed enum is simpler; declared sequence handles user-defined labels.
4. **Backward compatibility.** Existing `with_system(s)` calls — register into a default phase? Live in a flat "legacy" bucket that runs first / last / interleaved? Pick a position that keeps current tests green without surprises.
5. **Cross-phase dependencies.** A system in phase B that must run after a specific system in phase A — does the phase ordering subsume this (yes, A runs before B), or is finer-grained dependency declaration needed (probably yes eventually, deferred)?
6. **Empty phases.** A phase declared but with no registered systems — silently skipped, or reported in diagnostic output?
7. **Diagnostics.** Can the schedule print its phase / system layout at runtime for debugging? Bevy has `bevy_mod_debugdump` for this; esc has nothing today.
8. **Interaction with parallel scheduling (`docs/feature/3-parallel-systems`).** Phases as parallelism barriers — systems within a phase run in parallel, phases run sequentially? That's the natural mental model and matches bevy.
9. **Interaction with mutable resource access (`docs/feature/4-mutable-resources`).** A `&mut FoodGrid` system in `Phase::Tick` vs. a read-only `FoodGrid` system in `Phase::Consume` — the phase order naturally serializes them; no extra coordination needed.
10. **Migration story.** A new schedule with phases coexists with old schedules without phases. The doc should show before / after for the evolution simulation and the Conway test.

## Non-goals

- **Full dependency graph between systems.** `Phase` groups are coarser-grained than per-system `.before()/.after()` declarations. The latter is a separate, more complex feature; this idea stops at phase granularity.
- **Per-system priorities within a phase.** Within-phase order is registration-order (or whatever D2 picks), not user-tunable priorities.
- **Time-based or rate-based scheduling.** "Run every N ticks" / "run at most every 100ms" is a different concern (`Schedule::run_every`, `RunCriteria`); out of scope.
- **A built-in `Phase::Render`.** Phases group execution; they don't bind to rendering or any specific consumer concern. Whatever the user calls `Phase::Render` is just a label.
- **Parallel scheduling itself.** Separate feature (`docs/feature/3-parallel-systems`); phases compose with it but don't depend on it.

## Why this is filed as `idea/` and not `feature/`

The evolution simulation works fine without it. The pain is real but pre-symptomatic — schedules are still small enough that positional ordering is tolerable. This is filed as an idea so it lands in the design corpus before the framework grows further, not because it's the next thing to build. Promote to `feature/` once a consumer hits a real ordering bug that this would have prevented, or once one of the dependent features (`2-lifecycle-events`, `3-parallel-systems`) lands and reframes the system-organization question.
