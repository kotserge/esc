# Migration 2 — Plan: ComponentId-bucketed, sparse-routed writes

Derived from the approved `research.md`. Three core commits + one conditional, each one
commit ending green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo test`. The public API does
not change at any step (`System` / `Reducer<C>` / `Proposal` / `DefaultStrategy` /
`PhaseReport` untouched); every new item is `pub(crate)`/private.

Steps 1 and 2 are sequenced so each is independently green and independently
measurable: step 1 removes the per-set `TypeId` re-lookups while keeping the global map;
step 2 removes the global map itself (the balloon). Step 1's by-id surface is exactly
what step 2 routes through, so nothing is throwaway.

---

## Step 1 — Thread `ComponentId` through reduce + apply

**Goal:** stop re-resolving `TypeId → ComponentId` (and re-looking-up the reducer) on
every reduced group. Resolve each group's `ComponentId` once and the reducer once per
step; keep the existing `(TypeId, EntityId)` collection map unchanged. This isolates the
"per-set registry hashing" cost from the "global map" cost and banks the former first.

**`world.rs` — add `pub(crate)` by-id helpers** (siblings of the existing `TypeId` ones,
which stay for the `C`-aware `World::insert`/`remove`/`get` fast paths):
- `fn contains_by_id(&self, id: ComponentId, entity) -> bool` → `columns[id.0].contains(entity)`.
- `fn raw_get_by_id(&self, id: ComponentId, entity) -> Option<&(dyn Any + Send + Sync)>`
  → `columns[id.0].get_any(entity)`.
- `fn raw_insert_by_id(&mut self, id: ComponentId, entity, value: AnyComponent)`
  → `columns[id.0].insert_erased(...)` + `set_signature_bit(entity, id)`.
- `fn raw_remove_by_id(&mut self, id: ComponentId, entity) -> bool`
  → `columns[id.0].remove(entity)` + `clear_signature_bit` on `true`.
- `fn record_set_event_by_id(&mut self, id: ComponentId, entity, was_present: bool)` and
  `fn record_remove_event_by_id(&mut self, id: ComponentId, entity)` — the
  `record_set_event`/`record_remove_event` bodies minus the leading `component_id(type_id)`
  resolution (caller already holds `id`); keep the `is_tracked(id)` guard.

  Re-express the existing `TypeId` `record_set_event`/`record_remove_event` as
  `component_id(type_id).map(|id| self.record_*_by_id(id, …))` so there is one
  implementation.

**`phase.rs` — apply pass:**
- Build `reducer_by_id: Vec<Option<&Arc<dyn ErasedReducer>>>` (length `world.columns.len()`)
  once per step by mapping each `(type_id, reducer)` in `self.reducers` through
  `world.component_id(type_id)`. Replaces the per-group `reducers.get(&type_id)`.
- Have `dispatch_reducer` take a resolved `ComponentId` (fetch `current` via
  `raw_get_by_id`, pick reducer via `reducer_by_id`, fall back to `default_strategy`,
  panic naming the `TypeId` when neither exists). The reduce output carries the
  `ComponentId` alongside the `EntityId`.
- Apply loop: read `was_present` via `contains_by_id`, write via
  `raw_insert_by_id`/`raw_remove_by_id`, record via `record_*_event_by_id`. Resolve each
  group's `ComponentId` exactly once (carried from the collection map's `TypeId` key via
  one `component_id` lookup, or threaded through reduce).

**Tests/guards:** existing suite is the behaviour gate (no semantics change). Confirm
`parallel_reduce` parity holds (the reduce signature changed but not its results).

---

## Step 2 — Replace the global map with `ComponentId` buckets + sparse routing

**Goal:** the balloon fix. Drop `by_component: HashMap<(TypeId, EntityId), ErasedChanges>`;
bucket changes by `ComponentId` into a `Vec`, group within each bucket through the
column's hash-free sparse index, reduce, and apply. No outer hash, no per-change hash on
the hot (update) path.

**`column.rs` — add hash-free slot primitives to `ErasedColumn`** (the typed column
already has `slot_of`; expose what the phase needs without leaking the layout):
- `fn slot_of_erased(&self, entity) -> Option<usize>` → wraps `slot_of` (returns `None`
  for absent / stale-generation ids).
- `fn get_any_at` already exists for reading `current` at a known slot.
- `fn append_erased(&mut self, entity, value: AnyComponent)` for the adds path (asserts
  the entity is absent — it is, by construction) — or reuse `insert_erased` (it already
  appends when absent and returns `was_present = false`); prefer reuse unless the assert
  earns its keep.

**`phase.rs` — rewrite `Phase::step`'s collect→reduce→apply:**

1. **Collect** into per-type buckets indexed by `ComponentId`:
   `buckets: Vec<TypeBucket>` (length `world.columns.len()`), where
   `TypeBucket { type_id: Option<TypeId>, changes: Vec<(EntityId, ErasedChange)> }`.
   For each proposal: `Set`/`Remove` → resolve `id` once (`require_component_id_for`,
   preserving today's unregistered-type panic), `buckets[id.0].push(...)` and stamp
   `type_id`; `Spawn`/`Despawn` → the existing `spawns: Vec`/`despawns: HashSet`.
   Sequential appends, no hashing.

2. **Despawn first** (reordered ahead of grouping so dense slots are stable for the rest
   of the step — `swap_remove` during despawn would otherwise invalidate captured slots):
   for each despawn, `record_despawn_events` (reads the pre-despawn signature) then
   `despawn`. This relocates the old `retain`-then-despawn into despawn-then-filter; it is
   behaviour-equivalent (an entity despawned this step or never-existent fails the
   post-despawn `world.exists` check and its changes are dropped — same set as today's
   `!despawns.contains && world.exists`), pinned by test D8.3.

3. **Group + reduce per bucket** (hash-free; reading the column immutably). Step-local,
   one allocation per step regardless of `T`:
   - `seen: Vec<u32>` and `group_at: Vec<u32>` sized to the largest column length, plus a
     `gen: u32` counter incremented per bucket — the generation-stamped slot scratch
     (research D2). Reused across buckets; never cleared (the `gen` bump invalidates last
     bucket's marks), so O(touched), not O(column).
   - Per `(entity, change)` in the bucket: drop if `!world.exists(entity)`. Else
     `slot_of_erased(entity)`:
     - `Some(slot)` (**update**): if `seen[slot] != gen` → `seen[slot] = gen`,
       `group_at[slot] = grouped.len()`, push `(entity, Some(slot), ErasedChanges::One(change))`;
       else accumulate into `grouped[group_at[slot]].2` (`One → Many`), preserving push
       order (the LWW contract).
     - `None` (**add**): group through a small per-bucket `HashMap<EntityId, usize>`
       (research D3 — sized by distinct adds, not `T`), pushing `(entity, None, …)`.
   - Reduce each grouped entry: `current` = `get_any_at(slot)` for updates, `None` for
     adds; run `reducer_by_id[id]` / `default_strategy`. Collect
     `resolved: Vec<(ComponentId, EntityId, was_update: bool, Option<AnyComponent>)>`.
     `groups` (for `PhaseReport`) = total grouped entries — same count/meaning as today.
   - `parallel_reduce`: fan the reduce over the flattened grouped list (each task reads
     `&World` immutably for `current`); apply stays serial. Same results as serial
     (research D5), pinned by D8.5.

4. **Apply** (mutating, by id): for each resolved —
   - `Some(value)`: `raw_insert_by_id(id, entity, value)`; `record_set_event_by_id(id,
     entity, was_present = was_update)` — added-vs-changed comes from the path the change
     took, no extra presence lookup (research D6).
   - `None`: if `was_update` → `raw_remove_by_id(id, entity)` + `record_remove_event_by_id`;
     an add resolving to `None` is a no-op (nothing to remove, no event) — matches today.

5. **Spawn** last (unchanged): capture `type_ids`, `world.spawn(bundle)`,
   `record_spawn_events`.

**New tests (research D8):**
1. Multi-system write to one `(type, entity)` reduced over **all** changes with a
   non-LWW reducer (e.g. sum) — pins D2 grouping + LWW push order.
2. Add + update mix across types in one step — pins D3 (adds map vs slot scratch).
3. `Set` to an entity despawned the same step is dropped — pins the despawn reorder (D6).
4. Lifecycle parity (added/changed/removed) under a churny step — pins D6's
   presence-from-path shortcut.
5. `parallel_reduce` parity serial vs parallel — pins D5.

The full existing suite must stay green (the rewrite is invisible to the public API).

---

## Step 3 — Measurement + `results.md` (the gate)

Re-run on the same box, same quick-then-full discipline as `feature/10`'s results:
- **Primary:** `composition_step/full` (ns/set must flatten vs `T` toward the small-`T`
  number) and `composition_step/lead` (control — stays flat in M).
- **Attribution:** `examples/write_path_attribution.rs` — allocs/set must stay 1; ns/set
  flattens.
- **No-regression guards** (the bucketing touches every `step`): `phase_step_baseline`,
  `proposal_allocation_density`, `spawn_despawn_churn`, `tracked_membership_churn`,
  `conway_end_to_end`.

Write `results.md` closing the loop on `why.md` (before/after per-set table, the
consumer `act`-phase re-measure if convenient). **This is the decision gate:** if ns/set
flattens toward the bandwidth floor, Step 4 is unnecessary for the current consumer and
the migration is complete.

---

## Step 4 — (Conditional on Step 3) Parallel apply across buckets

Only if Step 3 shows the serial apply is now the dominant residual at high `T`. Distinct
`ComponentId` buckets touch disjoint columns, so reduce+apply per bucket can fan out over
rayon (disjoint `&mut`), composing with `parallel_reduce`. This is idea/3·d5 rung (d).
Gate it behind the same `parallel`/`parallel_reduce` opt-in posture; serial stays the
default. Measure again before keeping it (per the `systems_fan_out`/`reduce_fan_out`
precedent that pool dispatch can lose on light per-bucket work).
