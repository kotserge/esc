# Bug - Plan: `World::despawn` leaks entity IDs

## Fix

`World::despawn` must also remove the ID from `self.entities`:

```rust
pub fn despawn(&mut self, entity: EntityId) {
    self.entities.remove(&entity);
    for column in self.columns.values_mut() {
        column.remove(&entity);
    }
}
```

No call sites need to change. After the fix, the second clause of the schedule's retain (`world.contains(*e)`) starts doing its intended job, and queries no longer emit phantom views.

## Regression test

Add an integration or unit test along the lines of the reproduction sketch above — covering `contains`, an unfiltered `query().iter()` count, and a tick in which one system tries to `Proposal::set` on an entity despawned a tick earlier (the set should be dropped, not applied).
