# Bug - Research: `World::despawn` leaks entity IDs

## Root cause

`World::despawn` (in `src/world.rs`) removes the entity from every component column but never removes it from `self.entities`:

```rust
pub fn despawn(&mut self, entity: EntityId) {
    for column in self.columns.values_mut() {
        column.remove(&entity);
    }
    // BUG: self.entities.remove(&entity) is missing
}
```

`self.entities` is the only authoritative "is this ID currently spawned?" set. `World::contains` reads it directly, and `Query::iter` falls back to `world.entities()` as the candidate set when no `with` constraint narrows it down. Both observers will therefore see ghost IDs for the rest of the world's lifetime.

## Why it matters in the schedule

`Schedule::tick` does:

```rust
by_component.retain(|(_, e), _| !despawns.contains(e) && world.contains(*e));
for e in &despawns {
    world.despawn(*e);
}
```

The first clause (`!despawns.contains(e)`) covers entities despawned **this tick**, so the immediate behavior of "proposals targeting a just-despawned entity are dropped" still works. The second clause (`world.contains(*e)`) is meant to drop proposals that target an entity despawned in a **previous** tick — and that clause is silently broken because `contains` never goes back to `false`. Any system that issues `Proposal::Set` for an ID that was despawned earlier will resurrect a partial entity (only the components touched this tick, with a still-allocated ID).

## Reproduction sketch

```rust
let mut world = World::new(None);
let e = world.spawn().id();
world.despawn(e);

assert!(!world.contains(e)); // currently FAILS — still true
assert_eq!(world.query().iter().count(), 0); // currently FAILS — yields 1 phantom EntityView
```
