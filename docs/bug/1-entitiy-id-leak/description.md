# Bug - Description: `World::despawn` leaks entity IDs

## Symptom

After `World::despawn(entity)` is called, the entity's ID continues to appear as "alive" to the rest of the framework. Concretely:

- `World::contains(id)` still returns `true` for a despawned `id`, indefinitely.
- `Query::iter` will iterate over phantom IDs when no `with::<C>()` filter is set — those `EntityView`s answer `false` to every `has::<C>()` and `None` from every `get::<C>()`.
- The retain in `Schedule::tick` that filters proposals against the live world becomes a no-op for entities despawned in any prior tick.
