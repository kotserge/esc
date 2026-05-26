# Feature - Research: Per-entity tracked-type index for fast despawn

## Goal

Land the per-entity → tracked-types sidecar index sketched in `description.md`. The end-state contract is unchanged from there: `record_despawn_events` becomes `O(tracked_types_on_this_entity)` instead of `O(all_tracked_types)`; the public API surface gains nothing; untracked sims see zero overhead.

## The contract (recap)

From `description.md`, decided and not up for re-negotiation in research:

- The index is `pub(crate)`, no public API additions.
- Component / resource storage stays column-per-type (no archetype rewrite).
- Lifecycle event production semantics unchanged — disjoint `added`/`changed`/`removed`, direct-mutation silence, double-buffered `ChangeLog` per feature 5.
- `record_set_event` / `record_remove_event` already operate on a known `(type_id, entity)` pair and stay O(1); the index doesn't enter their hot path.
- Untracked component types pay zero extra cost on every maintenance site.

## Constraints that drive every decision below

1. **No new external dependencies.** The framework added `rayon` in migration 1 as a measured trade. Pulling in a second dep (e.g. `smallvec`) requires the same level of justification. For typical sims the per-entity tracked-type list is small (single digits); `std::vec::Vec` is good enough and the bar to do better is "show me the bench."
2. **The index sidecars existing state — it does not replace it.** Component columns stay the source of truth for what exists; the index records what's *tracked* about what exists. If the index disagrees with the columns, the bug is in maintenance, not in reads.
3. **Maintenance call sites must be exhaustive.** Every code path that mutates component membership (`spawn`, `World::insert`, `World::remove`, `World::despawn`, the apply path's `raw_insert_component` / `raw_remove_component`, and `World::track::<C>` itself) must keep the index consistent. Missing one is a correctness bug — despawn events will be dropped or doubled.
4. **Each commit ends green.** The plan must keep `cargo fmt --check` / `cargo clippy --all-targets -- -D warnings` / `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` / `cargo test` clean per commit, including the existing 21 lifecycle-event tests.

## Guiding principles in play

- **Minimum public surface.** Zero new public methods. The index is a `pub(crate)` field on `World` and a few `pub(crate)` helper methods.
- **Match existing patterns.** The maintenance helpers should look like the existing `record_*_event` helpers (small, focused, single-purpose).
- **Self-contained tests over architectural arguments.** The existing `spawn_despawn_churn` bench is the regression check; a new bench covers the maintenance cost. If both look right, the design is right.

## Open decisions

### D1 — Storage shape for the per-entity list

Three candidates from `description.md` Q1:

- **Option A — `Vec<TypeId>`.** Cheapest in storage. O(n) `contains`, O(n) `position`+`swap_remove`, O(1) `push`. For small n (typical: 1–10 tracked types per entity), the linear scan beats a hash computation.
- **Option B — `SmallVec<[TypeId; 4]>`.** Avoids the heap allocation when the entity has ≤4 tracked types. Same O(n) operations. Requires the `smallvec` external dependency.
- **Option C — `HashSet<TypeId>`.** O(1) insert/remove/contains. One heap allocation per set. Per-entity memory overhead is larger (bucket headers, etc.).

`TypeId` is 16 bytes on 64-bit Rust. A linear scan over 4–10 of them touches 64–160 bytes — one to three cache lines. A `HashSet` lookup computes a hash (~10–30 ns) and probes the bucket table (~10 ns per probe, cache-friendly only if hot). For the small-n regime, the `Vec` scan wins on raw speed and on allocation density.

The `SmallVec` argument is real for the heap-alloc-density angle (one allocation per entity that has any tracked component). But: per Constraint 1, a new external dep needs justification, and `proposal_allocation_density` (feature 7) already showed that allocator overhead at this scale is in the noise.

**Recommendation: A — `Vec<TypeId>`.** Use `contains` for dedupe (D2), `swap_remove` for removal. If a future bench shows the per-entity heap-alloc churn dominates, `SmallVec` is a one-commit follow-on.

### D2 — Dedupe semantics

Per `description.md` Q2: `World::insert::<C>` silently replaces the existing value. Calling `insert<Position>(e, ...)` twice on the same entity gives the entity one `Position`. The index must reflect that — one `TypeId` for `Position`, regardless of how many `insert` calls landed.

If the index doesn't dedupe (push unconditionally), the `Vec<TypeId>` grows unboundedly under repeated `insert` of the same type. `record_despawn_events` would then iterate the duplicate entries and insert into `pending.per_component[t].removed` multiple times — the underlying `HashSet` dedupes the event itself, but the iteration cost is wasted *and* the `remove` path's `swap_remove` becomes ambiguous (which duplicate to remove?).

**Recommendation: dedupe on insert via `contains` check.** Implementation:

```rust
fn record_tracked_membership_add(&mut self, type_id: TypeId, entity: EntityId) {
    if !self.tracked.contains(&type_id) {
        return;
    }
    let types = self.entity_tracked_types.entry(entity).or_default();
    if !types.contains(&type_id) {
        types.push(type_id);
    }
}
```

The `contains` check is O(n) where n is the entity's tracked-type count. For the typical small-n case this is a few comparisons — cheaper than a full `HashSet` insert.

### D3 — Late `track::<C>()`

Per `description.md` Q3: what happens if `track::<C>()` is called after entities with `C` already exist?

Two options:

- **Option A — Retroactive.** When `track::<C>()` is called, scan `world.columns.get(&TypeId::of::<C>())` and add `TypeId::of::<C>()` to every matching entity's tracked-type list.
- **Option B — Forward-only.** Only entities spawned/inserted after the `track` call appear in the index for `C`. Existing entities don't.

Option B has a real correctness bug. Consider:

1. User spawns entity `e` with `Position`.
2. User calls `world.track::<Position>()`.
3. Later, a `Despawn` proposal targets `e`.
4. `record_despawn_events(e)` looks up the index — `e` isn't in it, or its entry doesn't include `Position`.
5. **No `removed::<Position>` event fires.** But the entity *did* have `Position` and *did* lose it.

The user opted into tracking expecting the framework to report despawn-driven removals. Option B silently breaks that.

Important nuance: tracking is "forward-only" for *event production* — lifecycle events only fire for transitions that happen after `track::<C>()` returns. But the *index* needs to reflect current state so future despawns produce correct events. These are different concerns; the index is a structural sidecar, not an event log.

**Recommendation: A — retroactive.** On `track::<C>()`:

```rust
pub fn track<C: Component>(&mut self) {
    let type_id = TypeId::of::<C>();
    if !self.tracked.insert(type_id) {
        return; // already tracked; no-op (idempotent)
    }
    if let Some(column) = self.columns.get(&type_id) {
        let entities: Vec<EntityId> = column.keys().copied().collect();
        for entity in entities {
            self.entity_tracked_types.entry(entity).or_default().push(type_id);
        }
    }
}
```

(The intermediate `Vec` is needed to drop the `column` borrow before mutating `entity_tracked_types`.)

Cost: one-time O(entities_with_C) scan per `track::<C>()` call. For users that `track::<C>` at setup time before any spawns, the column is empty and this is free. For users that `track::<C>` mid-sim, they pay a one-time scan — acceptable given it's an unusual pattern.

### D4 — Maintenance call sites

Per `description.md` Q4: every mutation path that changes which components an entity has needs to keep the index consistent.

Full list, with the helper each call site uses:

| Site                                       | Helper                                          |
|--------------------------------------------|-------------------------------------------------|
| `World::spawn(bundle)`                     | per `TypeId` in bundle: `…membership_add`       |
| `World::insert::<C>`                       | `…membership_add(TypeId::of::<C>(), entity)`    |
| `World::remove::<C>`                       | `…membership_remove(TypeId::of::<C>(), entity)` |
| `World::despawn(entity)`                   | `…membership_drop_entity(entity)`               |
| `World::raw_insert_component` (apply path) | `…membership_add(type_id, entity)`              |
| `World::raw_remove_component` (apply path) | `…membership_remove(type_id, entity)`           |
| `World::track::<C>()`                      | retroactive scan (D3)                           |

`World::insert` does not call `raw_insert_component` today; both mutation paths exist in parallel. Each must call the helper directly — no implicit unification.

`World::despawn` calls `membership_drop_entity` unconditionally; for despawns that go through the apply path, `record_despawn_events` will have already taken (and emitted from) the entity's list — the `membership_drop_entity` call is then a no-op `HashMap::remove` on the absent key. Cheap, idempotent, no ordering coupling required.

The maintenance helpers:

```rust
fn record_tracked_membership_add(&mut self, type_id: TypeId, entity: EntityId) {
    if !self.tracked.contains(&type_id) { return; }
    let types = self.entity_tracked_types.entry(entity).or_default();
    if !types.contains(&type_id) { types.push(type_id); }
}

fn record_tracked_membership_remove(&mut self, type_id: TypeId, entity: EntityId) {
    if !self.tracked.contains(&type_id) { return; }
    if let Some(types) = self.entity_tracked_types.get_mut(&entity)
        && let Some(pos) = types.iter().position(|&t| t == type_id) {
        types.swap_remove(pos);
        // Drop the entry entirely if the entity has no more tracked types — keeps
        // the map small for sims where entities drift in and out of tracked status.
        if types.is_empty() {
            self.entity_tracked_types.remove(&entity);
        }
    }
}
```

Untracked sims pay one `HashSet::contains` per call (fast, hot in cache). Tracked components pay the dedupe scan / `swap_remove` (O(types_on_entity), typically small).

**Recommendation: maintain at all six mutation sites + `track::<C>`** via three small helpers (`add`, `remove`, `drop_entity`).

### D5 — `record_despawn_events` shape after the index lands

The replacement function:

```rust
pub(crate) fn record_despawn_events(&mut self, entity: EntityId) {
    let pending = &mut self.change_log.pending;
    if let Some(types) = self.entity_tracked_types.remove(&entity) {
        for type_id in types {
            pending.per_component.entry(type_id).or_default().removed.insert(entity);
        }
    }
    pending.despawned.insert(entity);
}
```

Note: `entity_tracked_types.remove(&entity)` both reads and clears the entry in one step, since the entity is about to be despawned anyway. This means the subsequent `World::despawn` call's `membership_drop_entity` finds nothing to drop — exactly the no-op we documented in D4.

Asymptotic shift: from `O(all_tracked_types × 2 HashMap lookups)` per despawn → `O(types_on_this_entity)` plus one `HashMap::remove`.

### D6 — Bench coverage

Per `description.md` Q6, two bench updates:

1. **Re-run `spawn_despawn_churn` to confirm the asymptotic improvement.** Criterion's auto-baseline will print the change percentage; the expected shape is the `tracked_X` axis flattening out (despawn cost depends on what entities actually have, not on how many types are declared tracked). The bench's setup spawns every entity with every tracked type, so the worst case is `tracked × n_entities` operations — same asymptotic before vs after at the bench's *worst case*, but the constant factor should improve (one `HashMap::remove` + one `Vec` iteration vs `tracked` HashMap lookups + entry inserts).
2. **New bench: `tracked_membership_churn`** covering the new ongoing maintenance cost on the insert/remove paths. Shape: a system that calls `world.insert::<C>` and `world.remove::<C>` per entity per tick (via a mut system, since direct mutation doesn't go through proposals — but the maintenance does). Two variants: untracked types (should see no overhead vs an unmodified branch) and tracked types (the new maintenance cost). Parametric over entity count.

The second bench is the regression check for the *new* hot path the feature introduces. Without it we can't tell whether the despawn win is paid for by a quiet ongoing tax elsewhere.

**Recommendation: re-run existing bench (auto-baseline does the comparison) + add `tracked_membership_churn`** as the seventh bench in feature 7's suite.

### D7 — Field placement on `World`

The new field is a `HashMap<EntityId, Vec<TypeId>>`. Two placement options:

- **Option A — Direct field on `World`.** Add `entity_tracked_types: HashMap<EntityId, Vec<TypeId>>` next to the existing `tracked: HashSet<TypeId>`. Matches the pattern of feature 5's `change_log` + `tracked` fields.
- **Option B — Nest inside `tracked`.** Wrap the existing `HashSet<TypeId>` and the new `HashMap<EntityId, Vec<TypeId>>` into a new struct (e.g. `TrackedTypes`).

Option B is more "neat" but introduces a layer of indirection for one field's worth of payoff. Option A matches the existing field-per-concern shape on `World` and keeps each invariant local.

**Recommendation: A — direct field on `World` named `entity_tracked_types`.** No new module needed; lives in `world.rs` alongside the existing fields.

### D8 — Test coverage

The 21 lifecycle-event integration tests already exercise the despawn → `removed`/`despawned` event paths. They must continue to pass unchanged — the asymptotic improvement is invisible at their test granularity.

One new test is worth adding to lock in the specific correctness story for D3 (late `track::<C>` retroactivity):

- **`track_after_spawn_emits_despawn_event_for_existing_entity`**: spawn an entity with `Position` *before* calling `world.track::<Position>()`. Then `flush_events` (clear any spurious state). Then a `Schedule::step` that despawns the entity via proposal. Assert `world.removed::<Position>()` contains the entity. This catches the Option-B-retroactive-bug from D3 directly.

That's the only new test the feature genuinely needs. Everything else is regression-checked by the existing suite.

**Recommendation: one new test in `tests/it-lifecycle-events.rs`** (the existing test file is the right home — same surface area).

## Sequencing notes / risk

Small feature; the work is bounded:

1. New `entity_tracked_types` field on `World`. Default empty.
2. Three `pub(crate)` helpers: `record_tracked_membership_add` / `..remove` / `..drop_entity`.
3. Wire the helpers into the six mutation sites + retroactive scan inside `track::<C>`.
4. Rewrite `record_despawn_events` to use the index.
5. New regression test (D8) + new maintenance bench (D6).

**Risk:** low. The change is a structural sidecar with well-defined invariants, all maintenance sites are enumerable, and the existing test suite locks the observable contract. The one subtle risk is missing a maintenance site (per Constraint 3) — mitigated by enumerating them exhaustively in D4 and by the test suite which would surface a "despawn event didn't fire" regression immediately.

**Public API delta:** none. Pure internal change.

**Performance delta:**

- **Despawn:** asymptotic win as described.
- **Spawn:** unchanged (already iterates bundle types).
- **`World::insert` / `World::remove` for tracked types:** new O(types_on_entity) maintenance per call.
- **`World::insert` / `World::remove` for untracked types:** one `HashSet::contains` per call (negligible).
- **Apply path's `raw_insert_component` / `raw_remove_component` for tracked types:** new O(types_on_entity) maintenance per call.
- **Memory:** one `HashMap` entry per entity that has at least one tracked type. Each entry is a `Vec<TypeId>` with small constant capacity.

## What `plan.md` will contain

Assuming recommendations stand, `plan.md` lays out:

1. **Add `entity_tracked_types` field + three `pub(crate)` helpers.** No call sites wired yet; the field is empty and unread. One commit; ends green.
2. **Wire helpers into `World::spawn` / `World::insert` / `World::remove` / `World::despawn` and the apply path's `raw_insert_component` / `raw_remove_component`.** Maintenance is now live but `record_despawn_events` still uses the old loop. Existing tests pass — the index is shadow-state at this point. One commit.
3. **Add retroactive scan inside `World::track::<C>`.** Required before step 4 so the new despawn path produces correct events for entities that were inserted before tracking was enabled. One commit.
4. **Rewrite `record_despawn_events` to read from the index.** Now the asymptotic improvement lands. Existing tests pass; the existing `spawn_despawn_churn` bench shows the win on next run. One commit.
5. **New regression test** for the D3 late-track case. One commit.
6. **New `tracked_membership_churn` bench** measuring the ongoing maintenance cost on the insert/remove paths. One commit.

Each step ends green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo test`. `cargo bench` is not in the gate set; the bench re-run happens after step 6.
