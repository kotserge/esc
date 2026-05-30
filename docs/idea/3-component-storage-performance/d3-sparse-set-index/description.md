# Idea 3 · D3 — Sparse-set index (kill the per-entity hash)

Sub-idea of `docs/idea/3-component-storage-performance/`. The rung after D2b.
Builds on the dense columns (D2a) and the dense-iteration fast path (D2b).

## Task

Replace each column's `index: HashMap<EntityId, usize>` (entity → dense slot)
with a **sparse-set**: a plain `Vec<u32>` indexed by the entity's *index*, giving
an O(1), hash-free slot lookup. This makes **every** column's slot resolution
hash-free — `get` / `contains` / `insert` / `remove` — not just the single
candidate column D2b already streams.

Enabling change (decided up front): **entity ids are recycled with generations.**
`EntityId` becomes an `(index, generation)` pair packed into its existing `u64`
(still opaque — no public API change). `World::despawn` frees the index to a
free-list and bumps its generation; allocation reuses a freed index with the
bumped generation. This bounds the sparse arrays by *live* entities (not lifetime
spawns), and the generation tag keeps a stale `EntityId` from aliasing a recycled
slot.

## Why (idea 3, rung D3)

`d2-.../results.md` and `d2b-.../results.md` localized the two remaining costs:

1. **Multi-component read** — `component_scan/two` is ~40 % faster after D2b but
   still pays a hash on the *non-candidate* column's `get` / `contains`
   (`d2b-.../results.md`). A sparse-set makes that lookup hash-free, so the
   two-component scan should approach the single-component one.
2. **Churn regression** — D2a made each `remove` do two hashes (slot lookup +
   moved-element fix-up), regressing `spawn_despawn_churn` /
   `tracked_membership_churn` ~11–23 % (`d2-.../results.md`). A sparse-set does
   both with array indexing — **zero hashes** — repaying the regression.

A sparse-set needs array indices bounded by live-entity count, which is exactly
what id reuse + generations provides (see `research.md` D2). It also closes the
latent stale-`EntityId` aliasing window that `docs/bug/1-entitiy-id-leak/` flagged
(today’s monotonic-never-reused ids sidestep aliasing by never reusing; once we
reuse, generations are what keep stale ids safe).

## In scope

- `EntityId` as packed `(index: u32, generation: u32)` with `pub(crate)`
  accessors; **public API unchanged** (still an opaque `Copy` token).
- `World` id allocation: a `generations: Vec<u32>` + `free_indices: Vec<u32>`
  free-list; despawn bumps generation + frees the index; allocation reuses.
- `TypedColumn<C>`: `index: HashMap` → `sparse: Vec<u32>` (sentinel for absent);
  `get` / `contains` / `insert` / `remove` become hash-free; stale ids rejected by
  validating `dense_entities[slot] == id`.
- Re-run the bench suite (read **and** churn) to confirm the multi-column read win
  and the repaid churn regression.

## Out of scope

- **Archetypes** — co-locating multiple component types so a multi-component query
  streams one contiguous block. D3 keeps column-per-type; each column is
  independently a sparse-set. Cross-column co-location is a separate, larger step.
- **D4 pipeline boxing** — the proposal/reducer transient boxes are still untouched.
- Making the lifecycle change-log / per-entity tracked index (features 5/8) into
  sparse-sets — they stay `HashMap`-keyed by `EntityId`; only the component columns
  go sparse.

## Status / placement

Sub-idea on the `idea/3-component-storage-performance` branch; inherits the
"reconsider before `main`" posture. The biggest rung in the ladder (touches
`EntityId`, allocation, despawn, and every column), so phased into separate green
commits. Research → plan → implementation as usual.
