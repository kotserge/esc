# Idea - Description: World snapshot and restore

> **Status: shelved.** Captured for future consideration; not actively planned. Promote
> to `docs/feature/N-<slug>/` (with research.md + plan.md) when there's a concrete
> consumer motivating the work.

## Problem

A `World` holds the full state of a simulation: entities, their components, resources. Today the only ways to persist or transfer that state are to (a) reconstruct it programmatically from the same setup code, or (b) re-run the simulation from a known seed. Neither covers the natural set of "save game / load game" / "fork a sim mid-run for what-if analysis" / "transfer state across machines or processes" use cases that a non-trivial consumer eventually wants.

The framework already has the data — it just isn't exposed via a serializable surface.

## What we want

A way to:

1. **Snapshot the world** into some self-describing byte stream (likely serde-compatible, e.g. JSON for debug / postcard or bincode for compact storage). Inputs: a `&World`. Output: bytes.
2. **Restore the world** from the same byte stream. Inputs: bytes + a registry of known types. Output: a `World` equivalent (component-wise, resource-wise, entity-id-wise) to the one that was snapshotted.
3. **Skip volatile state.** The change-log (`pending` and `published` buffers), the per-phase resource lock, and any future per-tick scratchpad are *not* part of the snapshot — those are tick-machinery state, not world state.

The motivating shape (without committing to it):

```rust
let mut world = World::new()
    .register_serializable::<Position>("Position")
    .register_serializable::<Velocity>("Velocity")
    .with_tracked::<Position>();

// ... simulation runs ...

let bytes = world.snapshot()?;       // -> Vec<u8> (or some Snapshot type)
std::fs::write("save.bin", &bytes)?;

// Later:
let bytes = std::fs::read("save.bin")?;
let mut restored = World::new()
    .register_serializable::<Position>("Position")
    .register_serializable::<Velocity>("Velocity")
    .with_tracked::<Position>();
restored.restore(&bytes)?;
```

## What stays the same

- Public API for everything *except* the new register / snapshot / restore methods. `Component`, `Resource`, `Phase`, `Schedule`, `Query`, the lifecycle reads — all unchanged.
- Type erasure of components and resources (`Box<dyn Any + Send + Sync>`). The registry adds a per-type serialize/deserialize sidecar; it doesn't change the storage.
- The framework's "no Component bound beyond `Any + Send + Sync`" stance. Serialization is opt-in per type via the registry; types that aren't registered can still live in the world, they just don't appear in snapshots.

## Why this is shelved (and not yet `feature/`)

Two reasons:

1. **No concrete consumer is asking for it yet.** The current sims (Conway, evolution-style) build their state from code at startup and don't need persistence. Without a real workload, the design risks over-engineering for hypothetical needs.
2. **The implementation has a non-trivial dependency choice (serde) and an architectural sub-choice (registry shape) that benefit from a concrete use case to anchor them.** Designing in a vacuum tends to ship the wrong set of features.

When this graduates to `feature/`, the research stage answers the open questions below.

## Open design questions (for research, when promoted)

These are the architectural questions any future research stage would need to settle:

1. **Type erasure → serialize.** `Box<dyn Any>` carries no `Serialize` impl. The registry needs to store, per registered type, a pair of erased closures: `fn(&AnyComponent) -> SerdeValue` and `fn(SerdeValue) -> AnyComponent`. Built via `register_serializable::<C: Component + Serialize + DeserializeOwned>(name)`. Untracked-in-the-registry types are silently skipped (or surface as a load error if the saved file references them — decision point).
2. **Stable type identity.** `TypeId::of::<C>()` is not stable across processes or builds. The registry needs a stable name per type — string is the obvious choice; a numeric ID would be smaller but harder to evolve.
3. **Versioning / schema evolution.** If `Position` changes shape between saves, what happens on load? Three rungs: (a) hard-fail on mismatch, (b) per-type version tags + user-supplied migration fn, (c) skip unknown fields. (a) is cheapest, (b) is fullest, (c) gets you serde's default permissive mode.
4. **Components vs resources.** Both have the same type-erasure problem; both probably want the same registry mechanism. Either one trait + one register method covers both, or separate trait/registry per kind.
5. **Entity ID preservation.** Either (a) preserve `EntityId`s verbatim and restore `next_id` so future spawns don't collide, or (b) remap IDs on load and rewrite references. (a) is dramatically simpler if every reference to an entity is *also* in the world (no external entity references). The framework's current model satisfies this.
6. **What's serialized.** Entities + their components + resources + tracked-type set. Definitely not: `change_log` (per-tick scratchpad), `locked` (mid-step state). Debatable: tracked-type set membership — re-derivable from registration, but useful to capture so a loaded world behaves identically without the user re-calling `track::<C>`.
7. **Serde dependency placement.** Snapshot/restore needs serde — that's a real `[dependencies]` addition (the second one, after rayon). Or: feature-flag it so consumers who don't want serde can opt out (`[features] snapshot = ["dep:serde", "dep:serde_derive"]`). Feature flag is the conservative choice but doubles the maintenance surface.
8. **Format choice.** Self-describing (JSON, YAML) is great for debugging; compact binary (postcard, bincode) is great for production. Either picks one or supports both behind a serde `Serializer` parameter. The latter is more flexible at minimal extra surface.

## Non-goals (even when promoted)

- **Snapshot a running simulation.** Snapshot is between `Schedule::step`s, with `pending` already flushed. Mid-step snapshots have no defined semantics.
- **Time-travel / undo.** Capturing every tick into a snapshot log is a *consumer* problem; the framework provides the snapshot primitive, not the storage strategy.
- **Diff snapshots / incremental save.** Full-world snapshots only. Incremental save is a layer the consumer can build (using lifecycle events as the change source).
- **Cross-version compatibility guarantees.** A saved world's loadability is only guaranteed across the same version of the consumer's component types (and the same framework version). Forward-compat is the consumer's policy via question 3.

## Pointers for the future picker

- `docs/feature/5-lifecycle-events/` for the per-type opt-in registry precedent (`World::track::<C>`).
- `src/erased.rs` for the existing type-erasure machinery — the registry sidecar would live alongside `Erased<C, R>` and `ErasedReducer`.
- `src/world.rs` for the field-add site; `ChangeLog` / `tracked` / `locked` are already `pub(crate)` and would inform what *not* to serialize.
