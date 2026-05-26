# Feature - Description: Lifecycle events / change detection

## Problem

Today a consumer of esc has no way to learn that an entity was spawned, despawned, or had a component changed during the previous tick. The schedule does this work internally (`src/schedule.rs:99-129` build the change groups, apply despawns, apply reductions, apply spawns) but the information is discarded the moment `step` returns.

The cost falls on any consumer that needs to maintain a derived view of world state — a position-keyed spatial index, a per-faction count, a stable ordering by some attribute. Today such a consumer has two options:

1. **Rebuild the derived view from scratch each tick.** `microbe_eat` in the evolution simulation originally did this — it built `HashMap<(u32, u32), EntityId>` over every `Food` entity every tick, then threw the map away. With many food entities the per-tick cost dominated.
2. **Take the data out of the ECS entirely.** That's how the evolution simulation eventually solved it: food stopped being entities and became a `Mutex<HashMap<(u32, u32), f32>>` resource. The cost is real — food is no longer queryable, no longer composable with other components, and the framework's guarantees around it no longer apply.

The framework already knows what changed each tick; the schedule literally has it sitting in a `HashMap<(TypeId, EntityId), Vec<ErasedChange>>` (`src/schedule.rs:95`) and a `HashSet<EntityId>` of despawns (`src/schedule.rs:97`). The information is right there — it just isn't surfaced.

## What we want

Some way for a system or external caller to learn "what changed this tick" cheaply enough to drive incremental index updates. The motivating shape (without committing to it) is something like:

```rust
// Variant A: query-side filter — system body only iterates entities whose component changed.
fn microbe_eat(world: &World) -> Vec<Proposal> {
    world.query().with::<Microbe>().changed::<Position>() // <-- new
        .into_iter()
        .map(...)
        .collect()
}

// Variant B: per-tick event batch — a system reads what happened.
fn maintain_food_index(world: &World) -> Vec<Proposal> {
    for event in world.events::<Position>().added() { /* insert into index */ }
    for event in world.events::<Position>().removed() { /* delete from index */ }
    Vec::new()
}
```

Variant A is preferred over Variant B.

The exact shape (filter vs. event batch vs. callback) is a research-stage decision. What matters at this stage is the contract:

- A consumer should be able to maintain a derived view of an entity set with cost proportional to the *change* in that set, not its size.
- The cost is paid by code that wants the events. Code that doesn't ask pays nothing.
- The framework keeps its single-writer-per-tick semantics — events describe what *did* happen, not a way to mutate during the same tick.

The Conway and evolution simulations both have read-mostly entities with small per-tick deltas; both would benefit from incremental indices without giving up entity-ness.

## What stays the same

- The read-only system / proposal / reducer pipeline. Systems still take `&World` and return `Vec<Proposal>`.
- Default strategy and per-type reducer lookup (`docs/feature/1-default-reducer`).
- The despawn-before-reduce-before-spawn ordering inside `Schedule::step`.
- Existing systems that don't query change information keep working unchanged.

## Open design questions (for research)

These need to be resolved before any code moves.

1. **Read shape.** Three candidates surface in adjacent ECSs:
   - **Filtered query**: `query().with::<T>().added()` / `.changed()` / `.removed()`. The system body only iterates entities that changed. Cheap to express, requires per-component generation tracking on the world.
   - **Per-tick event batch**: `world.events::<T>()` returns the spawn/despawn/change list for the previous tick. The system reads it like an inbox. Simpler internal model; consumers do their own filtering.
   - **Observer / callback**: register a function that fires when the lifecycle event occurs. Heaviest infrastructure, biggest blast radius (when does the callback run? does it see partial state?). Likely out of scope for the first cut.
2. **Granularity.** Spawn/despawn only, or per-component (`Set`/`Remove`)? Bevy distinguishes `Added<T>` (first time component appeared) from `Changed<T>` (modified since last system run); esc's proposal/reducer model collapses these slightly — every reduction produces a "next value" that may or may not be a real change.
3. **What counts as a change?** A proposal that sets a component to its existing value — does the reducer's "next" equal "current" suppress the event, or is every `Set` proposal an event regardless of net effect? The former is what users usually want; the latter is cheaper to implement.
4. **Lifecycle relative to the tick.** Events from tick N are visible to systems in tick N+1 only, or also to later systems within tick N? The proposal/reducer pipeline runs systems in parallel-collect-then-reduce, so "later systems within the tick" is awkward — they ran on the *pre-reduction* snapshot.
5. **Buffering and consumption.** If a system doesn't read a particular event batch for several ticks, does it accumulate? Get dropped? Bevy's `EventReader` keeps a per-reader cursor; that's a more complex model than esc has had to host before.
6. **Generation counters vs. event lists.** The two main implementations of change detection are (a) per-`(component, entity)` generation counter compared against a per-system last-run marker, or (b) explicit event lists drained each tick. (a) supports filtered queries naturally; (b) supports event-batch reads naturally. Picking one shapes the storage model.
7. **Storage cost.** Tracking changes on every `Position` write in a 100k-entity world is not free. Is the tracking always-on, opt-in per component type (`Schedule::with_tracking::<T>()`), or opt-in per system?
8. **Interaction with the lock on interior-mutable resources.** Spatial indices currently live in `Mutex<...>` resources because they mutate via interior mutability inside `&World` systems. Lifecycle events change *how* indices are maintained but not *where* they live; the `Mutex` story is unaffected (and is addressed separately by parallelism — see `docs/feature/3-parallel-systems`).

## Non-goals

- **Built-in spatial index types.** This feature gives consumers the tools to maintain their own; the framework doesn't ship `SpatialGrid<T>`. The right data structure (quadtree, hash grid, sweep-and-prune) is too domain-specific.
- **Mutable systems.** Systems remain read-only; events are a read channel, not a write channel.
- **Parallelism.** Orthogonal — addressed in `docs/feature/3-parallel-systems`. The two features compose but can land independently.
- **Cross-tick coalescing.** Events describe what happened in the *previous* tick. A multi-tick history is out of scope; consumers that want one buffer their own.
- **Async / external delivery.** Events live inside the schedule for the duration of one tick. No webhook, no channel exposed to outside threads.
