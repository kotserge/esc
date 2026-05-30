# Idea 3 · D5 (a) — Research: per-type, sparse-routed writes

Rung **(a)** of `d5-write-pipeline-at-scale/` — the dep-free, API-preserving fix the
attribution pointed at: replace the global `by_component: HashMap<(TypeId,
EntityId), ErasedChanges>` with per-type routing that resolves each entity through
its column's **sparse index** (array, no hash). This is the rung with real design
questions; decisions below each carry a `> Note:` slot for review.

## Baseline (this branch, merged main `ace3a55`, `write_path_attribution`, release)

| N | M | T = N·M | ns/set | allocs/set |
|---|---|---|--------|-----------|
| 10 000 | 1 | 10k | 173 | 1 |
| 1 000 | 16 | 16k | 181 | 1 |
| 100 000 | 1 | 100k | 318 | 1 |
| 10 000 | 16 | 160k | 381 | 1 |
| 100 000 | 4 | 400k | 559 | 1 |
| 100 000 | 16 | 1.6M | 923 | 1 |

The target: flatten the ns/set-vs-T curve (allocs/set already 1). Success = the
balloon (173 → 923) collapses toward the small-T number; `composition_step/full`
and the harness are the gate.

## What the pipeline does today (the O(T) structure)

`Phase::step`: collect every `Set`/`Remove` into one
`HashMap<(TypeId, EntityId), ErasedChanges>` (pre-sized, D1b) → `retain` drops
groups for despawned/missing entities → reduce each group (`dispatch_reducer`
re-fetches `current` via a `(TypeId)`-keyed column lookup + sparse lookup) → apply
(`was_present` re-lookup + `raw_insert`/`raw_remove` + lifecycle event). At high T
the `T`-entry `(TypeId, EntityId)` map is hashed/probed `T` times into a table far
bigger than cache — the measured balloon.

## The contract — what must stay identical

- **Public API.** `System` returns `Proposals`; `Reducer<C>` over `Changes<C>`;
  `DefaultStrategy`; `Phase::step`'s `PhaseReport`. All unchanged — this is a
  `pub(crate)` pipeline rewrite.
- **Reducer semantics (the hard one).** A registered `Reducer<C>` must see **all**
  changes for a `(type, entity)` in one `Changes<C>`. So multi-system writes to the
  same pair must still be *grouped* before the reducer runs — a fast path that
  applied a single change directly must fall back to accumulate-then-reduce-once on
  a collision, or non-LWW reducers (e.g. sum) change.
- **Change-collection order must be preserved.** `DefaultStrategy::LastWriteWins`
  keeps "the last `Set` in system order" via `into_last()`, so (a) must accumulate a
  pair's changes in the **same batch/push order the global map sees today**, or LWW
  could pick a different winner on a multi-write collision. (The framework's
  "reducers must be commutative / no order guaranteed between systems" note is in
  latent tension with LWW's documented order-sensitivity; (a) preserves today's
  order to stay strictly behaviour-identical rather than lean on that contract.)
  This is *the* spot where a careless restructure would silently change behaviour —
  pinned by the multi-system-same-pair test (D8.1).
- **Ordering.** despawn-before-reduce-before-spawn; proposals targeting a despawned
  or never-existent entity are dropped before reduce.
- **Lifecycle events.** `record_set_event` (added vs changed via pre-apply
  presence), `record_remove_event`, despawn/spawn events — byte-for-byte.
- **Parallelism.** Must still compose with `parallel_reduce` (and not regress the
  serial path). Dep-free; `rayon`-only.

## Open decisions

### D1 — The routing structure (the crux)

**Recommended: per-type buckets + slot-keyed staging on the column, with an adds
side-list.**

1. Bucket proposals by **`TypeId` only**: `HashMap<TypeId, TypeWrites>` — **M**
   entries (tiny, cache-resident), each `TypeWrites` a sequential `Vec` of
   `(EntityId, ErasedChange)` (cache-friendly appends, no per-element hashing).
2. Per `TypeId`, resolve against its column. Split each change by whether the entity
   is **already in the column** (the sparse index has a slot — *update/remove*) or
   **not** (*add*):
   - **Updates/removes** (the bulk at high T — `composition_step` is all updates):
     look up the slot via the sparse index (array, **no hash**); accumulate into a
     **slot-keyed staging** structure; the reducer's `current` is then `dense[slot]`
     *right there* (no separate lookup). Reduce + apply in place.
   - **Adds** (entity lacks the component): no slot yet → collect in a small
     per-type side structure (see D3), reduce, then append to the column.

This turns `T` random hash probes into `M` tiny `TypeId` lookups + `T` sequential
appends + `T` array-indexed slot lookups — the locality fix. Alternatives weighed:

- **Per-type `HashMap<EntityId, …>` (M maps):** still `T` total hash entries (just
  an 8-byte key vs 24) — marginal, not the locality win. Rejected as the primary.
- **Sort each type's `Vec` by `EntityId`, group runs:** hash-free and cache-friendly
  but `O(T log(T/M))`; viable fallback if slot-keyed staging proves fiddly, but
  more work per element than array indexing. Hold as plan-B.

> Note:

### D2 — Grouping for reducers without a hash (collision handling)

In the dominant case **one change per `(type, entity)` per step**, so no grouping is
needed — apply directly. Grouping only matters when ≥2 systems write the same pair.
Detect that on the slot-keyed staging with a **generation-stamped scratch** per
column: `stamp: Vec<u32>` indexed by slot + a per-step counter. First touch this
step (`stamp[slot] != gen`) starts a fresh `ErasedChanges`; a second touch
(`stamp[slot] == gen`) accumulates (spilling the inline-1 `ErasedChanges` to `Many`).
This keeps clear-cost **O(touched), not O(column)** (no per-step `Vec::clear` of the
whole column). Then the reducer runs once per touched slot over its accumulated
`ErasedChanges`. Semantics preserved; common case stays a single store.

> Note:

### D3 — The adds path

A `Set` whose entity lacks the component has no slot. Adds are rare in the
steady-state high-T regime (everything already exists), so a **small per-type
`HashMap<EntityId, ErasedChanges>`** for adds-this-step is acceptable — its size is
the number of distinct *newly-added* `(type, entity)` pairs, not T. Reduce each,
then append to the column (which also assigns the slot + fires the `added` event).
Interaction: an entity could be added *and* updated in the same step only if it
started absent (then it's purely an add) — so adds and slot-keyed updates are
disjoint per `(type, entity)` within a step. (Sanity-check this against a
mixed-systems test.)

> Note:

### D4 — Where the staging lives + column trait additions

The slot-keyed staging + stamp scratch are *transient per-step* state. Options:
own them on the column (a `pub(crate)` staging area reset each step) vs. a
step-local structure the apply pass drives via new `ErasedColumn` methods. Leaning
**step-local**, with a small `ErasedColumn` surface addition to (i) resolve
`EntityId → slot` (expose what `contains`/`get` already compute) and (ii)
apply-a-resolved-value-at-slot / append-new — so the staging logic stays in
`phase.rs` and the column just offers hash-free primitives. Keeps the column's
state model (D2/D3) intact. Exact method set is a plan detail; the research
position is "add hash-free slot primitives to `ErasedColumn`, keep staging in the
phase."

> Note:

### D5 — Composition with `parallel_reduce`

Per-type buckets are a natural parallel unit: distinct `TypeId`s touch disjoint
columns, so reducing+applying each type on its own rayon task is data-race-free
(this is also exactly what rung **(d)** builds on). For (a) itself, keep the serial
path correct first; structure the per-type loop so `parallel_reduce` can fan out
over types without reworking. Note: today `parallel_reduce` fans out over
`(type, entity)` groups; (a) shifts the unit to per-type (coarser) — confirm the
existing `parallel_reduce` tests still hold (same results, mode-independent).

> Note:

### D6 — Ordering + lifecycle events

- **Drop-against-despawn**: filter each type's changes against `despawns` /
  `world.exists` before staging (replaces the global `retain`).
- **Order**: still despawn → reduce/apply → spawn.
- **`was_present`**: with slot-keyed routing we *know* presence (update = present,
  add = absent) without the extra `was_present` hash lookup the current apply does —
  so `record_set_event`'s added-vs-changed split comes for free from which path
  (add vs update) the change took. Verify this yields identical events to today.

> Note:

### D7 — Measurement

Re-run on the same box: `write_path_attribution` (allocs/set must stay 1; ns/set
should flatten vs T) and `composition_step/full` (+ `lead` as the control — should
stay flat). Also `phase_step_baseline`, `proposal_allocation_density`,
`spawn_despawn_churn`, `tracked_membership_churn`, `conway` as no-regression guards
(the bucketing change touches every `step`, not just high-T). **(a)'s ns/set-vs-T
result is the gate for whether (d)/(c) are worth pursuing** (per the umbrella: if
this flattens toward the bandwidth floor, stop).

> Note:

### D8 — Tests

Existing suite is the behaviour gate (the pipeline change must be invisible). Add:
1. **Multi-system write to one `(type, entity)`** still reduces over *all* changes
   (a real `Reducer`, e.g. sum, not just LWW) — pins D2 grouping.
2. **Add + update mix in one step** across types (some entities gain a component,
   others have theirs updated) — pins D3.
3. **Drop-against-despawn**: a `Set` to an entity despawned the same step is dropped.
4. **Lifecycle parity**: added/changed/removed identical to pre-(a) under a churny
   step (pins D6's "presence from the path" shortcut).
5. **`parallel_reduce` parity**: same results serial vs parallel (pins D5).

> Note:

## Risk / sequencing

Medium risk — it rewrites the core `Phase::step` collect→reduce→apply, but behind a
stable public API with a thorough existing suite. Likely commits:
1. Per-type bucketing + slot-keyed staging + adds side-list (serial path); existing
   suite + new tests green.
2. Measurement + `results.md` (the gate).
3. *(only if the gate says so)* proceed to rung (d).

Each green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo test`.

## Public API delta

**None.** `by_component`, `ErasedChanges`, `dispatch_reducer`, the `ErasedColumn`
additions are all `pub(crate)`/private. `System` / `Reducer<C>` / `Proposal` /
`DefaultStrategy` / `PhaseReport` unchanged.
