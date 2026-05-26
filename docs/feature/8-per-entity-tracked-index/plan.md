# Feature - Plan: Per-entity tracked-type index for fast despawn

Six commits in order. Each commit must end green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo test`. `cargo bench` is not in the gate set; the bench re-run happens after step 6. Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/).

## Step 1 — Field + helpers (shadow state, no call sites yet)

**Commit:** `refactor: add entity_tracked_types index field + maintenance helpers`

Pure plumbing. The new field exists and three `pub(crate)` helpers exist, but nothing calls them yet. Existing tests pass; the field is empty after every operation. The helpers carry `#[allow(dead_code)]` annotations that step 2 removes when wiring lands.

**`src/world.rs`** — add the field next to the existing `tracked: HashSet<TypeId>`:

```rust
pub struct World {
    // existing fields ...
    pub(crate) change_log: ChangeLog,
    pub(crate) tracked: HashSet<TypeId>,
    pub(crate) entity_tracked_types: HashMap<EntityId, Vec<TypeId>>,
}
```

Default-derived initialization gives an empty `HashMap`; no change to `World::new()`.

Add three `pub(crate)` helpers in `impl World` (next to the existing `record_*_event` helpers):

```rust
/// Adds `type_id` to the entity's tracked-type list if `type_id` is currently tracked
/// and not already present (dedupe per D2). No-op for untracked types.
#[allow(dead_code)] // wired up in step 2
pub(crate) fn record_tracked_membership_add(&mut self, type_id: TypeId, entity: EntityId) {
    if !self.tracked.contains(&type_id) {
        return;
    }
    let types = self.entity_tracked_types.entry(entity).or_default();
    if !types.contains(&type_id) {
        types.push(type_id);
    }
}

/// Removes `type_id` from the entity's tracked-type list. No-op for untracked types or
/// when the entry doesn't exist. Drops the entity's entry entirely when its list goes
/// empty to keep the map size proportional to "entities with tracking", not "entities
/// that ever had tracking."
#[allow(dead_code)] // wired up in step 2
pub(crate) fn record_tracked_membership_remove(&mut self, type_id: TypeId, entity: EntityId) {
    if !self.tracked.contains(&type_id) {
        return;
    }
    if let Some(types) = self.entity_tracked_types.get_mut(&entity)
        && let Some(pos) = types.iter().position(|&t| t == type_id)
    {
        types.swap_remove(pos);
        if types.is_empty() {
            self.entity_tracked_types.remove(&entity);
        }
    }
}

/// Drops the entity's entry from the index and returns the list of tracked types it
/// had (or `None` if it had none). Used by both `record_despawn_events` (step 4) and
/// `World::despawn` (step 2) — the second caller passes through the returned value
/// and discards it.
#[allow(dead_code)] // wired up in step 2
pub(crate) fn record_tracked_membership_drop_entity(
    &mut self,
    entity: EntityId,
) -> Option<Vec<TypeId>> {
    self.entity_tracked_types.remove(&entity)
}
```

**Verification:**
- `cargo fmt --check` — clean.
- `cargo clippy --all-targets -- -D warnings` — clean (allow-dead-code suppresses unused-fn warnings on the helpers; the field is read by struct init).
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` — clean.
- `cargo test` — full suite passes; no behavior change since the field stays empty.

---

## Step 2 — Wire helpers into all six mutation sites

**Commit:** `refactor: maintain entity_tracked_types on every mutation site`

Hooks the helpers into the public mutations (`spawn` / `insert` / `remove` / `despawn`) and the apply-path raw mutations (`raw_insert_component` / `raw_remove_component`). After this commit, the index is consistent with the columns for every entity that exists post-step-1. `record_despawn_events` still uses the old loop (it doesn't read the index yet); existing tests pass because the asymptotic shift hasn't landed.

The `#[allow(dead_code)]` from step 1's helpers is removed in this commit — they're now called.

**`src/world.rs`** — modify the six call sites:

```rust
pub fn spawn(&mut self, bundle: ComponentBundle) -> EntityId {
    let entity = self.allocate_id();
    for (type_id, value) in bundle.parts {
        self.raw_insert_component(type_id, entity, value);
        // raw_insert_component handles the membership_add call (see below);
        // spawn does not need a separate one.
    }
    entity
}

pub fn despawn(&mut self, entity: EntityId) {
    self.entities.remove(&entity);
    for column in self.columns.values_mut() {
        column.remove(&entity);
    }
    self.columns.retain(|_, column| !column.is_empty());
    // Drop the index entry. If record_despawn_events already drained it
    // (apply-path case), this is a no-op HashMap::remove.
    let _ = self.record_tracked_membership_drop_entity(entity);
}

pub fn insert<C: Component>(&mut self, entity: EntityId, component: C) -> Option<C> {
    let type_id = TypeId::of::<C>();
    let previous = self
        .columns
        .entry(type_id)
        .or_default()
        .insert(entity, Box::new(component))
        .map(|previous| *previous.downcast::<C>().unwrap());
    self.record_tracked_membership_add(type_id, entity);
    previous
}

pub fn remove<C: Component>(&mut self, entity: EntityId) -> Option<C> {
    let type_id = TypeId::of::<C>();
    let removed = self
        .columns
        .get_mut(&type_id)?
        .remove(&entity)
        .map(|component| *component.downcast::<C>().unwrap());
    if removed.is_some() {
        self.record_tracked_membership_remove(type_id, entity);
    }
    removed
}

pub(crate) fn raw_insert_component(
    &mut self,
    type_id: TypeId,
    entity: EntityId,
    value: AnyComponent,
) {
    self.columns
        .entry(type_id)
        .or_default()
        .insert(entity, value);
    self.record_tracked_membership_add(type_id, entity);
}

pub(crate) fn raw_remove_component(&mut self, type_id: TypeId, entity: EntityId) {
    if let Some(column) = self.columns.get_mut(&type_id) {
        if column.remove(&entity).is_some() {
            self.record_tracked_membership_remove(type_id, entity);
        }
    }
}
```

Notes on subtleties:
- `World::insert` calls `record_tracked_membership_add` *unconditionally* on tracked types — even when it's replacing an existing value. The `record_tracked_membership_add` helper dedupes internally (per D2), so the second call for the same `(type_id, entity)` is a no-op past the `contains` check.
- `World::remove` and `raw_remove_component` only call `record_tracked_membership_remove` when something was actually removed (the column had the entity). Otherwise we'd touch the index for a no-op removal.
- `World::despawn`'s membership-drop call ignores the return value — the apply path's `record_despawn_events` (step 4 will use it) will have already consumed and emitted from the list before `despawn` runs. Direct `world.despawn(e)` calls (outside `Phase::step`) come through this path without `record_despawn_events` having run; the drop still happens, just without emitting events. That matches the "direct mutations are silent" contract.
- `spawn` no longer needs its own `record_tracked_membership_add` calls because it dispatches through `raw_insert_component`, which now does the maintenance per bundle type.

Remove the three `#[allow(dead_code)]` annotations on the helpers — they have call sites now.

**Verification:**
- All four green-gates pass.
- The existing 21 lifecycle-event tests still pass — the index is shadow state, observable contracts unchanged.

---

## Step 3 — Retroactive scan in `World::track::<C>`

**Commit:** `feat: World::track::<C> retroactively populates the tracked-type index`

Per D3, late tracking must populate the index for entities that already have `C`. Without this step, step 4's rewrite would silently drop despawn events for any entity that was spawned before its component type was tracked.

**`src/world.rs`** — modify `World::track`:

```rust
pub fn track<C: Component>(&mut self) {
    let type_id = TypeId::of::<C>();
    if !self.tracked.insert(type_id) {
        return; // already tracked; idempotent no-op
    }
    if let Some(column) = self.columns.get(&type_id) {
        // Collect entities first so we don't hold a borrow on `columns` while
        // mutating `entity_tracked_types`.
        let entities: Vec<EntityId> = column.keys().copied().collect();
        for entity in entities {
            self.entity_tracked_types
                .entry(entity)
                .or_default()
                .push(type_id);
        }
    }
}
```

The intermediate `Vec` is the partial-borrow workaround. For users that call `track::<C>()` at setup time before any spawns, the column is `None` and the scan is free. For users that call it mid-sim, they pay a one-time `O(entities_with_C)` scan — acceptable for an unusual pattern, and the user-facing cost is bounded.

The `push` doesn't need a `contains` check: `tracked.insert(type_id)` short-circuited the function if `type_id` was already tracked, so no entity can already have `type_id` in its list. (If the entity has *other* tracked types from prior `track::<X>()` calls, those entries are preserved; the new push appends.)

**Verification:**
- All four green-gates pass.
- Existing tests pass — no observable change yet (the new path matters only after step 4 rewires `record_despawn_events`).

---

## Step 4 — Rewrite `record_despawn_events` to read from the index

**Commit:** `perf: record_despawn_events reads tracked types from the per-entity index`

The asymptotic win lands. `record_despawn_events` goes from `O(all_tracked_types)` per call to `O(types_on_this_entity)`.

**`src/world.rs`** — replace the body:

```rust
pub(crate) fn record_despawn_events(&mut self, entity: EntityId) {
    let pending = &mut self.change_log.pending;
    if let Some(types) = self.entity_tracked_types.remove(&entity) {
        for type_id in types {
            pending
                .per_component
                .entry(type_id)
                .or_default()
                .removed
                .insert(entity);
        }
    }
    pending.despawned.insert(entity);
}
```

The `entity_tracked_types.remove(&entity)` both reads and clears the entry — the entity is about to be despawned, so its index entry is dead state after this call. The subsequent `World::despawn`'s `record_tracked_membership_drop_entity` call (from step 2) becomes a no-op `HashMap::remove` on the absent key; that's the documented behavior.

**Verification:**
- All four green-gates pass.
- Existing 21 lifecycle-event tests still pass — observable contract unchanged, only the cost shape moves.
- Run `cargo bench --bench spawn_despawn_churn` once locally to confirm the asymptotic shift shows up vs the prior baseline in `target/criterion/`. The bench's worst case (every entity carries every tracked type) shouldn't see a huge change — that's still the asymptotic worst case. The win lands on sparse workloads, which the existing bench doesn't model directly; that's what the new bench in step 6 (and a real consumer's workload) confirm.

---

## Step 5 — Regression test for late `track::<C>` retroactivity

**Commit:** `test: late track::<C> still fires removed event on subsequent despawn`

Locks in the D3 decision. Without step 3's retroactive scan, this test fails — exactly the silent-event-drop bug we wanted to prevent.

**`tests/it-lifecycle-events.rs`** — add one new test at the end of the file:

```rust
// ---------------------------------------------------------------------------
// Track after spawn: late track::<C> retroactively indexes existing entities
// so subsequent despawns still fire `removed::<C>`.
// ---------------------------------------------------------------------------

#[test]
fn track_after_spawn_emits_removed_event_for_existing_entity() {
    let mut world = World::new();
    let e = world.spawn(ComponentBundle::new().with(Position(1, 1)));

    // Enable tracking AFTER the entity exists with Position.
    world.track::<Position>();

    // Flush so the published view starts clean.
    world.flush_events();

    // Despawn via a proposal-driven schedule step.
    let despawn = move |_w: &World| Proposals::from_iter([Proposal::despawn(e)]);
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(despawn),
    );
    schedule.step(&mut world);

    let removed: HashSet<EntityId> = world.removed::<Position>().collect();
    assert!(
        removed.contains(&e),
        "late track::<Position> must still fire removed event for an entity that had \
         Position before tracking was enabled"
    );
}
```

The test uses `Position` (already imported and used by the existing tests in the file); no new test fixtures needed.

**Verification:**
- All four green-gates pass.
- The new test passes; the existing 21 tests still pass (the new test is purely additive).

---

## Step 6 — New bench: `tracked_membership_churn`

**Commit:** `bench: tracked_membership_churn measures the new maintenance cost`

Closes the loop on D6. The new ongoing maintenance cost on `World::insert` / `World::remove` for tracked types is now measurable; the existing `spawn_despawn_churn` bench (re-run) confirms the despawn win.

**`Cargo.toml`** — add:

```toml
[[bench]]
name = "tracked_membership_churn"
harness = false
```

**New file: `benches/tracked_membership_churn.rs`**

```rust
//! Measures the per-tick cost of `World::insert` + `World::remove` churn under two
//! conditions: the component type is tracked (so the membership index is maintained)
//! or untracked (so no maintenance runs). The delta tells us the ongoing cost the
//! per-entity tracked-type index introduces on the direct mutation paths.

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

#[derive(Clone, Copy)]
struct Marker;

fn tracked_membership_churn(c: &mut Criterion) {
    let mut group = c.benchmark_group("tracked_membership_churn");
    for &n in &[100usize, 1_000, 10_000] {
        for &tracked in &[false, true] {
            let label = if tracked { "tracked" } else { "untracked" };
            group.bench_with_input(
                BenchmarkId::new(label, n),
                &(n, tracked),
                |b, &(n, tracked)| {
                    let mut world = if tracked {
                        World::new().with_tracked::<Marker>()
                    } else {
                        World::new()
                    };
                    let ids: Vec<EntityId> = (0..n)
                        .map(|_| world.spawn(ComponentBundle::new()))
                        .collect();
                    b.iter(|| {
                        for &id in &ids {
                            world.insert(id, Marker);
                        }
                        for &id in &ids {
                            world.remove::<Marker>(id);
                        }
                    });
                },
            );
        }
    }
    group.finish();
}

criterion_group!(benches, tracked_membership_churn);
criterion_main!(benches);
```

Notes:
- Direct `world.insert` / `world.remove` calls (not via proposals) exercise the new maintenance hooks on these public APIs.
- Tracked vs untracked variants isolate the index-maintenance cost from the underlying column-mutation cost.
- N parametric per the feature 7 convention.

**`benches/README.md`** — append `tracked_membership_churn` to the table at the bottom:

```markdown
| `tracked_membership_churn`     | Direct insert/remove churn cost with vs without tracking. New per-entity index. |
```

**Verification:**
- All four green-gates pass.
- `cargo bench --bench tracked_membership_churn` produces tracked vs untracked pairs at three N values; the tracked-vs-untracked delta is the new maintenance cost.

---

## Cross-cutting verification (every step)

After each commit:

```bash
cargo fmt --check && \
cargo clippy --all-targets -- -D warnings && \
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps && \
cargo test
```

If any step fails any gate, fix in place before committing. Step ordering matters: the index must be maintained (step 2) and populated retroactively (step 3) before `record_despawn_events` starts reading from it (step 4). Skipping the order would land observable correctness bugs.

## Out of scope (reaffirmed)

- **Public API additions.** Pure internal change.
- **Touching `record_set_event` / `record_remove_event`.** Already O(1); the index doesn't help.
- **Archetype storage.** Sidecar index, not a storage rewrite.
- **`SmallVec` / non-std storage backings.** `Vec<TypeId>` is sufficient at the small-n regime. Reach for `SmallVec` if a future bench shows per-entity heap-alloc churn dominating.
- **Other hot paths from feature 7.** Boxing density (`proposal_allocation_density`) and parallel break-even (`systems_fan_out`) are documented as inherent and not addressed here.
