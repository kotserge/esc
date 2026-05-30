# Idea 3 · D5 — Write pipeline at scale (many entities × many components)

Sub-idea of `docs/idea/3-component-storage-performance/`. The rung after D4. Where
D2/D3 fixed *storage* and D4 trimmed *per-set allocation*, this targets the
**proposal → reduce → apply pipeline's behaviour at high `T = N·M`** (entities ×
components-set-per-step), surfaced by the `composition_step/full` bench.

## Observation

`composition_step/full` (each of `N` entities re-`Set`s `M` components per tick)
shows per-set cost **ballooning ~4.5× with scale** — not flat as a "constant work
per set" model would predict:

| N | M | T = N·M | ns/step | ns/set |
|---|---|---|---|---|
| 10 000 | 1 | 10k | 1.82 ms | 182 |
| 100 000 | 1 | 100k | 30.4 ms | 304 |
| 100 000 | 4 | 400k | 184 ms | 460 |
| 100 000 | 16 | 1.6M | 1.31 s | 821 |

A workload that re-sets many components on many entities each tick (an agent /
particle sim) pays a growing per-set tax exactly where it hurts.

## Attribution

`perf` / `valgrind` aren't available in the dev sandbox, so a dep-free harness —
`examples/write_path_attribution.rs` (a counting global allocator + `Instant`,
release build) — answers "is the balloon *allocation* or *memory hierarchy*?":

| N | M | T | ns/set | **allocs/set** | bytes/set |
|---|---|---|--------|----------------|-----------|
| 10 000 | 1 | 10k | 182 | **1** | 285 |
| 1 000 | 16 | 16k | 239 | **1** | 246 |
| 100 000 | 1 | 100k | 304 | **1** | 238 |
| 10 000 | 16 | 160k | 321 | **1** | 285 |
| 100 000 | 4 | 400k | 460 | **1** | 238 |
| 100 000 | 16 | 1.6M | 821 | **1** | 238 |

Two clean findings:

1. **Allocation is exactly 1 per set, flat across the whole matrix.** D4 already
   cut the per-set heap traffic to the lone proposal box (the LWW default-strategy
   path avoids the reducer re-box, and the inline `ErasedChanges` avoids the
   per-group `Vec`). So **allocation is *not* the balloon** — it's a constant the
   per-set cost rides on top of, not the thing that grows.

2. **Per-set wall-clock rises with `T`, independent of the N/M split.** Points at
   similar `T` cost about the same regardless of how `T` divides between entities
   and components — `T = 100k` (100k×1) is 304 ns/set vs `T = 160k` (10k×16) at
   321 ns/set; `T = 16k` (1k×16) is 239 vs `T = 10k` (10k×1) at 182. Cost tracks
   the **total working-set size**, the signature of **cache misses on the O(T)
   per-step structures** — chiefly the `by_component:
   HashMap<(TypeId, EntityId), ErasedChanges>`, which holds `T` entries (tens of MB
   at 1.6M), is rebuilt every step, and is hashed `T` times into a table far larger
   than cache; plus the scattered per-column writes.

**Conclusion:** the high-`T` write cost is memory-hierarchy bound on the global
`by_component` map, not allocation. The lever is the **bucketing**, not the box.

## Improvement ladder (highest-leverage first)

### (a) Eliminate the global `(TypeId, EntityId)` map — route writes through the per-type sparse index. [dep-free · API-preserving · highest leverage]

Storage is *already* per-type columns with a sparse-set `EntityId → slot`. The
global `by_component` map re-derives, with a hash over a 24-byte key into a `T`-entry
table, what each column can answer with an O(1) **array** index. The direction:
bucket changes by `TypeId` and resolve the entity within the target column's
sparse-set (no hash), staging into per-column scratch instead of one giant map.
Replaces `T` cache-hostile hash inserts with `T` array-indexed slot lookups +
per-column (smaller, more local) staging — attacking the measured balloon directly.
Internal only (`pub(crate)` pipeline); the public API and reducer semantics are
untouched.

*Open design questions (the real work):*
- **Grouping for reducers.** A `(type, entity)` may get changes from several systems
  and the registered `Reducer<C>` must see all of them. Per-column staging needs to
  group by entity *without* re-introducing a hash — e.g. a per-column scratch indexed
  by dense slot (`Vec<ErasedChanges>` parallel to `dense`), accumulating per slot.
- **Adds vs updates.** A `Set` that *adds* a component targets an entity with no slot
  yet — the sparse-set can't index it. Needs an append/staging path for new members,
  reconciled before reduce/apply.
- **Clearing cost.** Per-column scratch must be cleared each step; keep that O(touched)
  not O(column) (e.g. track touched slots), or it trades one O(T) cost for another.
- **Despawn-before-reduce-before-spawn** ordering and the lifecycle change-log must
  stay intact.

### (b) Arena / bump allocation for the proposal boxes. [the constant floor · needs a bump allocator]
The 1-alloc-per-set floor (confirmed above). A per-step bump arena (allocate, reset
wholesale, never individually free) collapses `T` allocs to a handful. Attacks the
*constant*, not the balloon, so lower priority for this corner — and needs `bumpalo`
(a dependency, against the one-prod-dep posture) or a hand-rolled typed bump, plus
lifetime threading through reduce → apply.

### (c) Typed command buffers (skip erasure on the write path). [biggest ceiling · public API change]
Let a system emit a *typed* batch (`Vec<(EntityId, C)>`) routed straight into `C`'s
column — no box, no `TypeId` hash, no downcast, no global map. Subsumes (a) and (b)
but is a large redesign touching the public `System` / `Proposal` surface and trades
the runtime-typed "any system emits any proposal" flexibility. A separate, bigger
direction; capture if a consumer is genuinely write-bound after (a).

### (d) Parallel apply across columns. [moderate · composes with `parallel_reduce`]
Columns are independent per type, so writes to distinct `TypeId`s can fan out over
rayon (disjoint `&mut`). Naturally follows (a) once work is grouped per column;
helps most when `M` is large.

### (e) Minor: small-buffer `Proposals`, batch `Proposal::set_many`.
Amortize per-proposal overhead. Small change, small win.

## Why shelved / when to promote

No in-framework consumer writes at this scale today (`evolution-simulation` is a few
hundred entities). But the cost is now *characterized and benched*: `composition_step`
(full matrix) + `examples/write_path_attribution.rs` are the before/after gate.
Promote — most likely starting at **(a)** — when a concrete consumer re-sets many
components across `10⁴–10⁶` entities each tick (agent / particle / large-grid sim)
and the per-set balloon bites. (a) is dep-free and API-preserving; its open questions
above are the research a promotion would resolve first.

See also: `benches/composition_step.rs`, `benches/composition_scan.rs`,
`d4-pipeline-allocation/results.md` (the per-set box floor this rides on),
`d3-sparse-set-index/` (the sparse index (a) would route through).
