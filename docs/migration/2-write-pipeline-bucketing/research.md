# Migration 2 — Research: ComponentId-bucketed, sparse-routed writes

The fix `why.md` points at: replace the global `by_component: HashMap<(TypeId,
EntityId), ErasedChanges>` in `Phase::step` with **per-`ComponentId` bucketing** that
resolves each entity through its column's already-hash-free sparse index. This
supersedes `docs/idea/3-component-storage-performance/d5-write-pipeline-at-scale/`
rung (a) for the post-feature-10 codebase: d5 was written against the pre-feature-10
map-of-maps storage and proposed *introducing* a sparse index and bucketing by
`TypeId`; feature 10 already gave us the dense `ComponentId`, the sparse-set columns,
and the per-entity signature, so the routing structure is simpler than d5 described.

Each decision below carries a `> Note:` slot for review before `plan.md` is written.

## Baseline to beat (current `main`, feature 10 merged, this machine)

`composition_step/full`, quick criterion run (point estimates):

| N | M | T = N·M | ns/set |
|---|---|---|--------|
| 10 000  | 1  | 10k  | 189 |
| 1 000   | 16 | 16k  | 206 |
| 100 000 | 1  | 100k | 356 |
| 10 000  | 16 | 160k | 433 |
| 100 000 | 4  | 400k | 598 |
| 100 000 | 16 | 1.6M | 956 |

Target: flatten the ns/set-vs-`T` curve toward the small-`T` number (~190 ns).
`allocs/set` is already 1 and must stay 1. `composition_step/lead` must stay flat in M.
The gate is re-running these + `write_path_attribution` on the same box (`results.md`).

## What the pipeline does today (the O(T) structure)

`Phase::step` (`phase.rs`): collect every `Set`/`Remove` into one pre-sized
`HashMap<(TypeId, EntityId), ErasedChanges>` → `retain` drops groups for
despawned/missing entities → reduce each group (`dispatch_reducer` re-fetches `current`
via a `TypeId`-keyed `column()` lookup + the column's sparse `get`) → apply
(`was_present` re-lookup + `raw_insert`/`raw_remove` + lifecycle event). At high `T`
the `T`-entry `(TypeId, EntityId)` map is hashed/probed `T` times into a table far
bigger than cache (the measured balloon), and each applied set re-resolves
`TypeId → ComponentId` through the registry ~3–5 times.

## The contract — what must stay identical

- **Public API.** `System` returns `Proposals`; `Reducer<C>` over `Changes<C>`;
  `DefaultStrategy`; `Phase::step`'s `PhaseReport` (incl. the `groups` count's
  meaning). All unchanged — this is a `pub(crate)` pipeline rewrite.
- **Reducer semantics (the hard one).** A registered `Reducer<C>` must see **all**
  changes for a `(type, entity)` in one `Changes<C>`. Multi-system writes to the same
  pair must still be *grouped* before the reducer runs.
- **Change-collection order.** `DefaultStrategy::LastWriteWins` keeps "the last `Set`
  in collection order" via `into_last()`. The new bucketing must accumulate a pair's
  changes in the **same order the global map sees today**, or LWW could pick a
  different winner on a multi-write collision. This is *the* spot a careless restructure
  silently changes behaviour — pinned by the multi-system-same-pair test (D8.1).
- **Ordering.** despawn-before-reduce-before-spawn; proposals targeting a despawned or
  never-existent entity are dropped before reduce.
- **Lifecycle events.** `record_set_event` (added vs changed via pre-apply presence),
  `record_remove_event`, despawn/spawn events — byte-for-byte identical.
- **Parallelism.** Still composes with `parallel_reduce`; must not regress the serial
  path. Dep-free; `rayon`-only.

## Open decisions

### D1 — The routing structure (the crux)

**Recommended: a `Vec` of per-type buckets indexed by `ComponentId`, each a sequential
change list; resolve entities through the column's existing sparse index at reduce
time.**

1. Bucket proposals by **`ComponentId`**, not a `(TypeId, EntityId)` hash. Resolve
   `type_id → ComponentId` **once per proposal** (one registry lookup) at collect, then
   index a `Vec<TypeWrites>` of length = registered-type-count (≤ 64) — array index, no
   outer hash. Each `TypeWrites` is a sequential `Vec<(EntityId, ErasedChange)>`
   (cache-friendly appends, no per-element hashing). Spawns/despawns stay as they are
   today (separate `Vec`/`HashSet`).
2. Per occupied bucket, reduce+apply against that `ComponentId`'s column. The column's
   `slot_of` is **already array-indexed (sparse `Vec<u32>`)**, so resolving each
   change's entity to its dense slot is hash-free, and the reducer's `current` is
   `dense[slot]` right there. Thread the `ComponentId` straight into the apply helpers
   so `raw_insert`/`was_present`/`record_set_event` stop re-resolving `TypeId` (kills
   the per-set registry re-lookups too).

This replaces `T` random 24-byte hash probes with one M-length `Vec` walk + `T`
sequential appends + `T` array-indexed slot lookups. Alternatives weighed:

- **Per-type `HashMap<EntityId, …>`:** still `T` total hash entries (8-byte key vs 24)
  — marginal, not the locality win. Rejected as primary.
- **Sort each bucket by `EntityId`, group runs:** hash-free but `O(T log(T/M))`; viable
  plan-B if slot-keyed grouping (D2) proves fiddly.

> Note:

### D2 — Grouping for reducers without a hash (collision handling)

In the dominant case **one change per `(type, entity)` per step** — no grouping needed,
apply directly from the bucket. Grouping only matters when ≥2 systems write the same
pair in a step (e.g. `evolution-simulation`'s two `Energy` writers). Detect it with a
**generation-stamped scratch** per column: a `stamp: Vec<u32>` indexed by dense slot +
a per-step counter. First touch this step (`stamp[slot] != gen`) seeds a fresh
`ErasedChanges`; a second touch (`stamp[slot] == gen`) accumulates (spilling
`ErasedChanges::One` → `Many`). Keeps clear-cost **O(touched), not O(column)** — no
per-step `Vec::clear` of the whole column. Reducer runs once per touched slot over its
accumulated changes, in push order (preserving D's LWW order contract). Common case
stays a single store.

> Note: open sub-question — own the stamp scratch on the column (`pub(crate)`,
> reset per step) vs. a step-local structure keyed by slot. See D4.

### D3 — The adds path

A `Set` whose entity lacks the component has no dense slot yet. Adds are rare in the
steady-state high-`T` regime (everything already exists; `composition_step/full` is all
updates). A **small per-type `HashMap<EntityId, ErasedChanges>` for adds-this-step** is
acceptable — its size is the number of *newly added* pairs, not `T`. Reduce each, then
append to the column (assigning the slot, setting the signature bit, firing `added`).
Adds and slot-keyed updates are disjoint per `(type, entity)` within a step (an entity
that started absent is purely an add). Sanity-check against a mixed-systems test (D8.2).

> Note:

### D4 — Where the staging lives + column trait additions

The slot-keyed staging + stamp scratch are transient per-step state. Leaning
**step-local in `phase.rs`**, with a small hash-free `ErasedColumn` surface addition to
(i) resolve `EntityId → slot` (expose what `slot_of` already computes) and (ii)
read `current` at slot / write a resolved value at slot / append a new member. Keeps the
staging logic in the phase and the column offering only hash-free primitives; the
column's state model (D2/D3 of idea 3) stays intact. Exact method set is a plan detail.

> Note:

### D5 — Composition with `parallel_reduce`

Per-`ComponentId` buckets are a natural parallel unit: distinct ids touch disjoint
columns, so reduce+apply per type is data-race-free across types (this is also what
idea/3·d5 rung (d) — parallel apply — would build on). For this migration, keep the
serial path correct first; structure the per-type loop so `parallel_reduce` can fan out
over types without rework. Note: today `parallel_reduce` fans out over `(type, entity)`
groups; this shifts the unit to per-type (coarser) — confirm existing `parallel_reduce`
tests still hold (same results, mode-independent), and decide whether the fan-out unit
becomes per-type or stays per-group within a type.

> Note:

### D6 — Ordering + lifecycle events

- **Drop-against-despawn:** filter each bucket's changes against `despawns` /
  `world.exists` before staging (replaces the global `retain`).
- **Order:** still despawn → reduce/apply → spawn.
- **`was_present`:** slot-keyed routing *knows* presence (update = present slot,
  add = no slot) without the extra `was_present` lookup the current apply does — so
  `record_set_event`'s added-vs-changed split comes for free from which path the change
  took. The signature bit corroborates it. Verify identical events to today (D8.4).

> Note:

### D7 — Measurement

Re-run on the same box: `composition_step/full` (ns/set must flatten vs `T`) +
`composition_step/lead` (control, stays flat in M) + `examples/write_path_attribution.rs`
(allocs/set must stay 1; ns/set should flatten). No-regression guards (the bucketing
touches every `step`, not just high-`T`): `phase_step_baseline`,
`proposal_allocation_density`, `spawn_despawn_churn`, `tracked_membership_churn`,
`conway_end_to_end`. **This migration's ns/set-vs-`T` result is the gate**: if it
flattens toward the bandwidth floor, the parallel-apply rung (idea/3·d5 (d)) is not
needed for the current consumer.

> Note:

### D8 — Tests (behaviour gate — the pipeline change must be invisible)

Existing suite plus:
1. **Multi-system write to one `(type, entity)`** reduces over *all* changes with a
   real non-LWW reducer (e.g. sum) — pins D2 grouping + the LWW order contract.
2. **Add + update mix in one step** across types — pins D3.
3. **Drop-against-despawn:** a `Set` to an entity despawned the same step is dropped.
4. **Lifecycle parity:** added/changed/removed identical under a churny step — pins
   D6's "presence from the path" shortcut.
5. **`parallel_reduce` parity:** same results serial vs parallel — pins D5.

> Note:

## Risk / sequencing

Medium risk — it rewrites the core `Phase::step` collect→reduce→apply, behind a stable
public API with a thorough existing suite. Likely commits:
1. `ComponentId` bucketing + slot-keyed staging + adds side-list + `ComponentId`-threaded
   apply helpers (serial path); existing suite + new tests green.
2. Measurement + `results.md` (the gate).
3. *(only if the gate says so)* the parallel-apply follow-on.

Each green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo test`.

## Public API delta

**None.** `by_component`, `ErasedChanges`, `dispatch_reducer`, the apply helpers, and
the new `ErasedColumn` primitives are all `pub(crate)`/private. `System` / `Reducer<C>`
/ `Proposal` / `DefaultStrategy` / `PhaseReport` unchanged.
