# Idea 3 · D5 (a) — Plan: per-type, sparse-routed writes

From the approved `research.md`, with **one refinement to D1** (below): implement
the per-type routing in **two phases** — a low-risk per-type *grouping map* first
(captures the cache win by bounding the working set), then the hash-free
*slot-keyed* form only if the measurement says it's still worth it. Each commit
ends green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo test`.

## D1 refinement — why phase it (per-type map first, slot-keyed second)

Research D1 recommended the slot-keyed (hash-free) form and dismissed per-type maps
as "marginal." A cache-size look changes that for the *first cut*:

- The global `by_component` at T = 1.6M entries is ~80–90 MB — **~5× past the
  16 MB L3** on the baseline box, so every probe is a DRAM miss (the balloon).
- Routing per type and processing **one type at a time** bounds the active
  grouping map to **N entries** (~4–5 MB at N = 100k) — **fits L3**, turning DRAM
  misses into L3 hits. That alone should recover most of the balloon, and it does
  it with *apply-by-entity* (the sparse index handles `swap_remove`), so it has
  **none** of the slot-staging hazards.
- The slot-keyed form (no hash at all) is the further ~1.5–2× on top, but carries
  the intricate part (column-owned per-slot scratch, sets-before-removes ordering).

So: bank the L3-fit win cheaply and safely first, measure, and only build the
slot-keyed machinery if we're still hash-bound (not bandwidth-bound). This also
matches the experiment's "cheap → measure → optimize" intent. **Flagging for your
call:** phase it (recommended), or go straight to slot-keyed.

## Step 1 — Per-type routing via a reused grouping map (one commit)

Rewrite `Phase::step`'s collect → reduce → apply (the part after `batches`):

1. **Bucket by `TypeId`** into `by_type: HashMap<TypeId, Vec<(EntityId,
   ErasedChange)>>` (M entries; T sequential `Vec` pushes — cache-friendly, no
   per-element hashing) plus `spawns` / `despawns` as today.
2. Record despawn events + `despawn` (unchanged order).
3. **Process one type fully, then drop it** — reusing a single
   `groups: HashMap<EntityId, ErasedChanges>` across types (`clear()` between,
   retaining capacity, so the active map is ≤ N entries and L3-resident):
   - For each `(entity, change)` in the type's `Vec`, in order: skip if
     `despawns.contains(entity) || !world.exists(entity)`; else
     `groups.entry(entity).or_default().push(change)` — **push order preserved**, so
     `LastWriteWins`'s `into_last()` picks the same winner (research "Change-
     collection order").
   - For each `(entity, changes)` in `groups`: `dispatch_reducer(type_id, entity,
     changes, …)` (its `current` lookup is now within the already-located column) →
     apply by entity exactly as today (`was_present` → `raw_insert`/`raw_remove` +
     `record_set_event`/`record_remove_event`).
   - `groups.clear()` for the next type.
4. `spawns` last (unchanged).

`PhaseReport` counts (`groups` total, proposals, spawns, despawns) computed as
today (sum of per-type group counts).

**`parallel_reduce` parity:** flatten the per-type groups into the same
`Vec<((TypeId, EntityId), ErasedChanges)>` that `run_reduce_parallel` already
consumes, so the parallel path is fed identically — no behaviour change, fan-out
unit unchanged.

**Tests (research D8):** multi-system write to one `(type, entity)` reduces over
all changes with a real (non-LWW) reducer; LWW collision picks the
last-in-system-order winner (pins order preservation); add+update mix; drop-against-
despawn; lifecycle (added/changed/removed) parity under churn; `parallel_reduce`
parity. Plus the full existing suite (the change touches every `step`).

**Gate:** all green.

## Step 2 — Measurement (one commit)

Re-run on the baseline box vs `ace3a55`: `write_path_attribution` (ns/set-vs-T must
flatten; allocs/set stays 1) and `composition_step/full` + `lead`. Guards:
`phase_step_baseline`, `proposal_allocation_density`, `spawn_despawn_churn`,
`tracked_membership_churn`, `conway`, `component_scan` (read, unaffected). Write
`results.md`. **This is the gate:** if ns/set has flattened toward the bandwidth
floor, stop here (Step 3 and rungs (d)/(c) buy little); if it's still rising with T
(hash-bound), proceed to Step 3.

## Step 3 — (Gated) hash-free slot-keyed staging

Only if Step 2 shows residual hash-bound cost. Replace the per-type `groups` map
with the column's **sparse slot** as the key: a column-owned `pending:
Vec<ErasedChanges>` indexed by slot + a step-local `touched: Vec<usize>` (first
touch when `pending[slot]` is `Empty` → push to `touched`; reset touched slots to
`Empty` after) for updates/removes (no hash), and a small per-type adds map for new
entities. Apply **all sets in place by slot first** (no element moves), **then
removes by entity** (`remove_typed`, whose `swap_remove` the sparse index handles) —
the ordering that keeps slots valid. New `pub(crate)` `ErasedColumn` primitives
(`slot_of`, `set_at_slot`; `get_any_at` exists). Re-measure; the same D8 tests +
suite gate it. (Folded into research D1/D2/D4 if pursued.)

## Risk

- **Behaviour preservation is the bar** (not the API): the sharp spot is LWW's
  collection-order tie-break (Step 1 keeps push order) — pinned by the
  multi-system-same-pair test. Reducer grouping, lifecycle events, and despawn/spawn
  ordering are otherwise the same logic, just bucketed per type.
- Step 1 is low-risk (apply-by-entity, no slot hazards). Step 3's hazards are
  deferred and only taken if measured to be worth it.
- Public API delta: **none** (`by_type`/`groups`/`dispatch_reducer`/the column
  additions are `pub(crate)`/private).
