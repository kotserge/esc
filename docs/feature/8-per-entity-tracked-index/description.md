# Feature - Description: Per-entity tracked-type index for fast despawn

## Problem

The `spawn_despawn_churn` bench from feature 7 measured the cost of `record_despawn_events` and confirmed the suspected `O(despawns × tracked_types)` scaling. At the corner case (1000 entities × 10 tracked types, every entity carries every tracked type) one despawn-all tick costs **1.14 ms** — most of which is the per-tracked-type HashMap lookup inside the despawn loop:

```rust
pub(crate) fn record_despawn_events(&mut self, entity: EntityId) {
    let tracked = &self.tracked;
    let columns = &self.columns;
    let pending = &mut self.change_log.pending;
    for type_id in tracked {                                 // <-- iterates ALL tracked types
        if columns.get(type_id).is_some_and(|c| c.contains_key(&entity)) {
            pending.per_component.entry(*type_id).or_default()
                .removed.insert(entity);
        }
    }
    pending.despawned.insert(entity);
}
```

For sparse tracking patterns (typical: an entity has only 1–2 tracked components, but the world tracks 10+), the loop runs `tracked.len()` HashMap lookups per despawn even when most of those lookups will be misses. The bench's worst case is realistic for a sim that tracks every gameplay component a class of entity *might* carry, even if each individual entity only carries a few.

## What we want

Flip the index so `record_despawn_events` costs `O(tracked_types_on_this_entity)` instead of `O(all_tracked_types)`. Concretely:

- A `pub(crate)` per-entity → tracked-types index on `World` (likely `HashMap<EntityId, Vec<TypeId>>`).
- Maintained on `spawn` (for each tracked TypeId in the bundle), `insert<C>` (if `C` is tracked), `remove<C>` (if `C` is tracked), and `despawn` (drop the entry).
- `record_despawn_events` reads from the index and writes one `removed` event per type the entity actually had.

A user that tracks `Position` and `Velocity` on a 100k-entity world where only a few hundred entities carry either component should see the despawn cost scale with "entities affected" — not "tracked types declared."

## What stays the same

- Public API. `World::track::<C>()`, `World::with_tracked::<C>()`, `World::flush_events()`, and every lifecycle read (`removed::<C>`, `despawned`, `spawned`, the `Query::added`/`changed` filters, and the `pending()` siblings) keep their current signatures and semantics.
- The double-buffered `ChangeLog`, the `added` / `changed` / `removed` disjointness rules from feature 5 D3.
- The contract that direct world mutations outside `Phase::step` are silent (the new index is maintained by `spawn` / `insert` / `remove` / `despawn`, but the *events* are still produced only by the apply path; the index is a perf shortcut, not a semantics change).
- `record_set_event` / `record_remove_event` already operate on a single known `(type_id, entity)` pair — those stay O(1) regardless and don't benefit from the index.

## Open design questions (for research)

1. **Storage for the per-entity list.** `Vec<TypeId>` (cheapest), `SmallVec<[TypeId; N]>` (zero-alloc for small N — would require a new dependency), or `HashSet<TypeId>` (O(1) dedupe). Insert/remove dedupe semantics determine the right choice.
2. **Dedupe on `insert`.** `World::insert::<C>` replaces an existing value silently — should the index dedupe (skip pushing C twice) or trust the caller? If `Vec` is the storage, naive push lets duplicates accumulate after repeated `insert<C>` calls on the same entity.
3. **Late `track::<C>()`.** What happens if `World::track::<C>()` is called *after* entities with `C` already exist? Do those entities retroactively appear in the index, or only entities spawned/inserted after the call? Either is defensible; the choice affects users' setup patterns.
4. **Maintenance call sites.** Currently `World::insert` / `World::remove` are direct public-API mutations; they don't go through proposals. If the index is maintained at these sites, every direct mutation pays a tracked-set lookup. Acceptable, but should be measured (see open question 6).
5. **Whether to also speed up `record_set_event` / `record_remove_event`.** Those are already O(1) for the known type — the new index doesn't help. Documented as out of scope for this feature unless evidence emerges that they matter.
6. **Bench coverage.** Need an updated `spawn_despawn_churn` (or sibling) to confirm the asymptotic improvement actually lands, plus a `spawn_density` or `insert_remove_density` bench to measure the new ongoing maintenance cost on the spawn/insert/remove paths.

## Non-goals

- **Indexing untracked types.** Untracked components stay untouched on every code path. Users who don't call `World::track::<C>()` see no change anywhere.
- **Exposing the index publicly.** It's a `pub(crate)` perf shortcut; users go through the existing lifecycle reads. No new public API or read methods on World.
- **Changing `Query::added` / `Query::changed`.** Those already read from the `published` / `pending` event sets; the index is only an input to event *production*, not to event *consumption*.
- **Archetype storage.** This is not an archetype rewrite. Component storage stays column-per-type; the new field is a thin sidecar index used solely by the despawn fast-path (and the spawn/insert/remove maintenance hooks).
- **Optimization beyond despawn.** Removing the per-tracked-type HashMap lookup in `record_despawn_events` is the target. Other hot paths (the parallel break-even from `systems_fan_out`, the boxing density from `proposal_allocation_density`) are documented as inherent and out of scope.
