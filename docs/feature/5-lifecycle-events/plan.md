# Feature - Plan: Lifecycle events / change detection

Seven commits in order. Each commit must end green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo test`. Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/).

## Step 1 — `ChangeLog` skeleton + `World` opt-in + `flush_events`

**Commit:** `feat: World change_log skeleton with track / with_tracked / flush_events`

Plumbing only. New `pub(crate)` storage on `World` plus three new public methods. No writes from `Phase::step` yet (step 2), no reads yet (steps 4–5). Existing tests pass unchanged.

**New file: `src/change_log.rs`**

```rust
//! Per-tick lifecycle events for tracked component types.
//!
//! The [`World`] keeps a [`ChangeLog`] with two [`ChangeLogBuffer`]s: `published` (visible
//! via the bare `World::removed` / `Query::changed` etc. reads) and `pending` (being built
//! during the current tick; visible via `World::pending()` / `Query::pending()` reads).
//! [`World::flush_events`] swaps them and clears the new `pending` in place.

use crate::entity::EntityId;
use std::any::TypeId;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct ComponentEvents {
    pub added: HashSet<EntityId>,   // (None -> Some) transitions
    pub changed: HashSet<EntityId>, // (Some -> Some) transitions; disjoint from added
    pub removed: HashSet<EntityId>, // (Some -> None) transitions, plus per-type loss via Despawn
}

impl ComponentEvents {
    pub(crate) fn clear(&mut self) {
        self.added.clear();
        self.changed.clear();
        self.removed.clear();
    }
}

#[derive(Default)]
pub(crate) struct ChangeLogBuffer {
    pub spawned: HashSet<EntityId>,
    pub despawned: HashSet<EntityId>,
    pub per_component: HashMap<TypeId, ComponentEvents>,
}

impl ChangeLogBuffer {
    pub(crate) fn clear(&mut self) {
        self.spawned.clear();
        self.despawned.clear();
        for events in self.per_component.values_mut() {
            events.clear();
        }
    }
}

#[derive(Default)]
pub(crate) struct ChangeLog {
    pub published: ChangeLogBuffer,
    pub pending: ChangeLogBuffer,
}

impl ChangeLog {
    /// Publishes `pending` (becomes the new `published`) and clears the now-prior buffer in
    /// place so it can be reused as the new `pending` next tick. Capacity retained.
    pub(crate) fn swap_and_clear(&mut self) {
        std::mem::swap(&mut self.published, &mut self.pending);
        self.pending.clear();
    }
}
```

**`src/lib.rs`** — add `mod change_log;` (private module; types stay `pub(crate)`).

**`src/world.rs`** — add two fields and three methods:

```rust
use crate::change_log::ChangeLog;

#[derive(Default)]
pub struct World {
    // existing fields
    pub(crate) change_log: ChangeLog,
    pub(crate) tracked: HashSet<TypeId>,
}

impl World {
    /// Opts into tracking lifecycle events for component type `C`. After calling this,
    /// `Phase::step` records `added` / `changed` / `removed` transitions for `C`, and the
    /// `Query::added::<C>` / `Query::changed::<C>` / `World::removed::<C>` reads return
    /// non-panicking iterators. Idempotent.
    pub fn track<C: Component>(&mut self) {
        self.tracked.insert(TypeId::of::<C>());
    }

    /// Builder-style counterpart to [`track`](Self::track).
    #[must_use]
    pub fn with_tracked<C: Component>(mut self) -> Self {
        self.track::<C>();
        self
    }

    /// Publishes the events accumulated in `pending` (making them visible via the bare
    /// reads) and clears the now-prior buffer in place to receive the next tick's writes.
    /// Called automatically at the start of every [`Schedule::step`](crate::Schedule::step);
    /// also available for direct `Phase::step` callers that manage their own tick boundary.
    pub fn flush_events(&mut self) {
        self.change_log.swap_and_clear();
    }
}
```

**Verification:**

- `cargo test` — existing suite passes; the new fields default to empty, no behavior change.
- `cargo clippy` — clean. New methods are exercised by the doctest examples (write small ones if clippy flags dead code).
- `cargo doc` — `track`, `with_tracked`, `flush_events` each get the doc comments above.

---

## Step 2 — `Phase::step` writes events into `pending`

**Commit:** `feat: Phase::step writes lifecycle events into pending buffer`

Wires the apply loop to record events. Writes go into `world.change_log.pending`; bare reads still don't exist, so the writes are unobservable from the public API. Existing tests pass — no end-state changes; only the per-tracked-type bookkeeping cost (which is zero when no types are tracked).

**`src/world.rs`** — add three `pub(crate)` helper methods to keep `Phase::step` borrow-clean:

```rust
impl World {
    /// Records the lifecycle events for a despawn: per-tracked-type `removed` + entity-level
    /// `despawned`. Call **before** `World::despawn` so the component columns are still
    /// populated.
    pub(crate) fn record_despawn_events(&mut self, entity: EntityId) {
        let tracked = &self.tracked;
        let columns = &self.columns;
        let pending = &mut self.change_log.pending;
        for type_id in tracked {
            if columns.get(type_id).is_some_and(|c| c.contains_key(&entity)) {
                pending.per_component.entry(*type_id).or_default().removed.insert(entity);
            }
        }
        pending.despawned.insert(entity);
    }

    /// Records a single `(component, entity)` transition. `was_present` reflects the
    /// component's presence on `entity` *before* the apply mutation.
    pub(crate) fn record_set_event(&mut self, type_id: TypeId, entity: EntityId, was_present: bool) {
        if !self.tracked.contains(&type_id) {
            return;
        }
        let events = self.change_log.pending.per_component.entry(type_id).or_default();
        if was_present {
            events.changed.insert(entity);
        } else {
            events.added.insert(entity);
        }
    }

    /// Mirror of `record_set_event` for `(Some -> None)` transitions in the apply loop.
    /// Only call when the component was present (the apply loop already discriminates).
    pub(crate) fn record_remove_event(&mut self, type_id: TypeId, entity: EntityId) {
        if !self.tracked.contains(&type_id) {
            return;
        }
        self.change_log.pending.per_component.entry(type_id).or_default().removed.insert(entity);
    }

    /// Records a spawn: entity-level `spawned` + per-tracked-type `added` for every component
    /// in the bundle's `type_ids`. Call **after** `World::spawn` with the bundle's TypeIds
    /// captured before spawn consumed it.
    pub(crate) fn record_spawn_events(&mut self, entity: EntityId, type_ids: &[TypeId]) {
        self.change_log.pending.spawned.insert(entity);
        for type_id in type_ids {
            if self.tracked.contains(type_id) {
                self.change_log.pending.per_component
                    .entry(*type_id)
                    .or_default()
                    .added
                    .insert(entity);
            }
        }
    }
}
```

(The partial-borrow pattern in `record_despawn_events` — taking `&self.tracked`, `&self.columns`, and `&mut self.change_log.pending` simultaneously through `self` — relies on the same disjoint-field borrows used elsewhere in `World`.)

**`src/phase.rs`** — modify the apply section of `Phase::step` (after reduce, before existing despawn/apply/spawn). Despawn enumeration runs *before* despawn is applied; reduce-transition events run *during* the apply iterator; spawn events run *after* each `world.spawn`:

```rust
// Existing: bucketing into by_component / despawns / spawns is unchanged.

// Despawn-driven events: enumerate component presence BEFORE deletion.
for entity in &despawns {
    world.record_despawn_events(*entity);
}
for entity in &despawns {
    world.despawn(*entity);
}

// Reduce + apply: discriminate (None -> Some) from (Some -> Some) via pre-apply presence.
let resolved: Vec<_> = /* existing serial or parallel reduce */;

for (type_id, entity, next) in resolved {
    let was_present = world
        .columns
        .get(&type_id)
        .is_some_and(|c| c.contains_key(&entity));
    match next {
        Some(value) => {
            world.raw_insert_component(type_id, entity, value);
            world.record_set_event(type_id, entity, was_present);
        }
        None => {
            world.raw_remove_component(type_id, entity);
            if was_present {
                world.record_remove_event(type_id, entity);
            }
        }
    }
}

// Spawn events: capture TypeIds BEFORE world.spawn consumes the bundle.
for bundle in spawns {
    let type_ids: Vec<TypeId> = bundle.parts.iter().map(|(t, _)| *t).collect();
    let entity = world.spawn(bundle);
    world.record_spawn_events(entity, &type_ids);
}
```

Notes:
- The two-pass over `despawns` (record then despawn) is intentional — the recording phase needs the columns intact.
- The `world.columns` field access from inside `phase.rs` requires `columns` to remain at least `pub(crate)`. It already is.
- The `is_some_and` pattern is consistent with feature 4's idiom.

**Verification:**

- `cargo test` — full existing suite passes. End-state unchanged; the new event writes are unobservable.
- `cargo clippy` — clean.
- `cargo doc` — no new public API; helper methods are `pub(crate)` and get one-line `///` summaries.

---

## Step 3 — `Schedule::step` calls `flush_events` at start

**Commit:** `feat: Schedule::step publishes events at tick start`

One-line behavior change. Existing tests pass because nothing reads events yet.

**`src/schedule.rs`** — add `world.flush_events()` as the first line of `Schedule::step`:

```rust
pub fn step(&self, world: &mut World) {
    world.flush_events();
    for phase in &self.phases {
        phase.step(world);
    }
}
```

**Doc update on `Schedule::step`** — add one sentence:

> Each call begins by publishing the events accumulated during the previous tick (see
> [`World::flush_events`](crate::World::flush_events)), so systems read a stable snapshot of
> "what changed last tick" through the bare read APIs (`World::removed`, `Query::changed`,
> etc.).

**Verification:**

- `cargo test` — green. The flush is observably a no-op for any test that doesn't track types.
- `cargo clippy` — clean.
- `cargo doc` — the inline link to `World::flush_events` must resolve.

---

## Step 4 — Previous-tick reads (bare API)

**Commit:** `feat: World and Query previous-tick event reads`

Exposes `published` through the bare-read surface: three `World` accessors and two `Query` filters. Reads from `published`; panics on untracked types.

**`src/world.rs`** — three accessors:

```rust
impl World {
    /// Iterates ids of entities that lost component `C` in the previous tick — either via a
    /// `Remove` proposal or via despawn of an entity that had `C`.
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`World::track`].
    pub fn removed<C: Component>(&self) -> impl Iterator<Item = EntityId> + '_ {
        let type_id = TypeId::of::<C>();
        assert_tracked::<C>(&self.tracked);
        self.change_log
            .published
            .per_component
            .get(&type_id)
            .into_iter()
            .flat_map(|e| e.removed.iter().copied())
    }

    /// Iterates ids of entities that were despawned in the previous tick via a `Despawn`
    /// proposal. Direct out-of-`Phase::step` despawns are silent (see contract recap).
    pub fn despawned(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.change_log.published.despawned.iter().copied()
    }

    /// Iterates ids of entities that were spawned in the previous tick via a `Spawn`
    /// proposal. Each tracked component in the spawn bundle also appears in
    /// [`Query::added`](crate::Query::added) for the new entity.
    pub fn spawned(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.change_log.published.spawned.iter().copied()
    }
}

fn assert_tracked<C: Component>(tracked: &HashSet<TypeId>) {
    if !tracked.contains(&TypeId::of::<C>()) {
        panic!(
            "lifecycle event read on `{}` requires World::track::<{}>() first",
            std::any::type_name::<C>(),
            std::any::type_name::<C>(),
        );
    }
}
```

`assert_tracked` is a small free function in `world.rs`; it's reused by `Query::added` / `Query::changed` in the same commit and by the pending-side accessors in step 5.

**`src/query.rs`** — add the `EventFilter` enum and two builder methods:

```rust
#[derive(Clone, Copy)]
pub(crate) enum EventFilter {
    PublishedAdded(TypeId),
    PublishedChanged(TypeId),
    PendingAdded(TypeId),   // declared now; populated in step 5
    PendingChanged(TypeId), // declared now; populated in step 5
}

pub struct Query<'w> {
    world: &'w World,
    with: Vec<TypeId>,
    without: Vec<TypeId>,
    event_filters: Vec<EventFilter>, // new
}

impl<'w> Query<'w> {
    /// Narrows the query to entities where component `C` first appeared in the previous tick
    /// (the `(None -> Some)` transition). Disjoint from [`changed`](Self::changed).
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`World::track`].
    #[must_use]
    pub fn added<C: Component>(mut self) -> Self {
        let type_id = TypeId::of::<C>();
        crate::world::assert_tracked::<C>(&self.world.tracked);
        self.event_filters.push(EventFilter::PublishedAdded(type_id));
        self
    }

    /// Narrows the query to entities whose component `C` was modified in the previous tick
    /// (the `(Some -> Some)` transition). Disjoint from [`added`](Self::added).
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`World::track`].
    #[must_use]
    pub fn changed<C: Component>(mut self) -> Self {
        let type_id = TypeId::of::<C>();
        crate::world::assert_tracked::<C>(&self.world.tracked);
        self.event_filters.push(EventFilter::PublishedChanged(type_id));
        self
    }
}
```

**`QueryIter`** — carry the `event_filters` through and check each candidate against them:

```rust
pub struct QueryIter<'w> {
    world: &'w World,
    with: Vec<TypeId>,
    without: Vec<TypeId>,
    event_filters: Vec<EventFilter>, // new
    candidates: Box<dyn Iterator<Item = EntityId> + 'w>,
}

impl<'w> Iterator for QueryIter<'w> {
    type Item = EntityView<'w>;
    fn next(&mut self) -> Option<Self::Item> {
        for entity in self.candidates.by_ref() {
            let has_all = /* existing */;
            let has_none = /* existing */;
            let passes_events = self.event_filters.iter().all(|filter| {
                event_filter_matches(self.world, *filter, entity)
            });
            if has_all && has_none && passes_events {
                return Some(EntityView { id: entity, world: self.world });
            }
        }
        None
    }
}

fn event_filter_matches(world: &World, filter: EventFilter, entity: EntityId) -> bool {
    let (buffer, type_id, kind) = match filter {
        EventFilter::PublishedAdded(t)   => (&world.change_log.published, t, EventKind::Added),
        EventFilter::PublishedChanged(t) => (&world.change_log.published, t, EventKind::Changed),
        EventFilter::PendingAdded(t)     => (&world.change_log.pending,   t, EventKind::Added),
        EventFilter::PendingChanged(t)   => (&world.change_log.pending,   t, EventKind::Changed),
    };
    buffer.per_component.get(&type_id).is_some_and(|events| match kind {
        EventKind::Added   => events.added.contains(&entity),
        EventKind::Changed => events.changed.contains(&entity),
    })
}

enum EventKind { Added, Changed }
```

Notes:
- `event_filter_matches` is a single function used by both step 4 (bare filters) and step 5 (pending filters via the same machinery).
- No candidate-set narrowing yet — we iterate the entire candidate set and filter per-entity. Optimization (narrow the candidate set to the smallest event set if any event filter is present) is a follow-on; current shape is correct and simple.

**Verification:**

- `cargo test` — green; new tests come in step 6. Doctests for the three `World` accessors and the two `Query` filters should compile (build a tracked world, run an empty schedule step, call the accessor; trivial doctest).
- `cargo clippy` — clean.
- `cargo doc` — five new public methods carry the doc comments above.

---

## Step 5 — Intra-step reads (`pending()` API, D13)

**Commit:** `feat: PendingEvents and PendingQuery for same-tick reads`

Exposes `pending` through a namespaced sibling surface. Two new wrapper types (`PendingEvents<'w>`, `PendingQuery<'w>`), two accessor methods (`World::pending`, `Query::pending`). Reuses the `EventFilter` enum from step 4 — the `PendingAdded` / `PendingChanged` variants get their first call sites here.

**`src/change_log.rs`** — add the two wrapper types:

```rust
use crate::component::Component;
use crate::entity::EntityId;
use crate::world::{World, assert_tracked};
use std::any::TypeId;

/// Same shape as the bare reads on [`World`], but against the *current tick's in-progress*
/// `pending` buffer instead of the previous tick's `published`.
///
/// Obtained from [`World::pending`]. See `World::removed` / `despawned` / `spawned` for the
/// semantics of each method; the only difference is the visibility window.
pub struct PendingEvents<'w> {
    pub(crate) world: &'w World,
}

impl<'w> PendingEvents<'w> {
    /// See [`World::removed`](World::removed); reads from `pending` instead of `published`.
    pub fn removed<C: Component>(&self) -> impl Iterator<Item = EntityId> + '_ {
        let type_id = TypeId::of::<C>();
        assert_tracked::<C>(&self.world.tracked);
        self.world
            .change_log
            .pending
            .per_component
            .get(&type_id)
            .into_iter()
            .flat_map(|e| e.removed.iter().copied())
    }

    /// See [`World::despawned`](World::despawned); reads from `pending`.
    pub fn despawned(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.world.change_log.pending.despawned.iter().copied()
    }

    /// See [`World::spawned`](World::spawned); reads from `pending`.
    pub fn spawned(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.world.change_log.pending.spawned.iter().copied()
    }
}
```

**`src/world.rs`** — accessor:

```rust
impl World {
    /// Returns a [`PendingEvents`] view into the current tick's in-progress event buffer.
    /// Use this for same-tick reactivity (e.g. a maintenance phase that reacts to a prior
    /// phase's writes). For the cross-tick view see [`World::removed`] / [`despawned`] /
    /// [`spawned`].
    pub fn pending(&self) -> PendingEvents<'_> {
        PendingEvents { world: self }
    }
}
```

**`src/query.rs`** — `PendingQuery` wrapper and `Query::pending` accessor:

```rust
/// Namespaced sibling of the bare `Query::added` / `Query::changed` filters that reads from
/// the current tick's in-progress `pending` buffer.
///
/// Obtained from [`Query::pending`].
pub struct PendingQuery<'w> {
    query: Query<'w>,
}

impl<'w> PendingQuery<'w> {
    /// See [`Query::added`]; intersects against `pending` instead of `published`.
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`World::track`].
    #[must_use]
    pub fn added<C: Component>(mut self) -> Query<'w> {
        let type_id = TypeId::of::<C>();
        crate::world::assert_tracked::<C>(&self.query.world.tracked);
        self.query.event_filters.push(EventFilter::PendingAdded(type_id));
        self.query
    }

    /// See [`Query::changed`]; intersects against `pending` instead of `published`.
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`World::track`].
    #[must_use]
    pub fn changed<C: Component>(mut self) -> Query<'w> {
        let type_id = TypeId::of::<C>();
        crate::world::assert_tracked::<C>(&self.query.world.tracked);
        self.query.event_filters.push(EventFilter::PendingChanged(type_id));
        self.query
    }
}

impl<'w> Query<'w> {
    /// Switches into the namespaced [`PendingQuery`] surface that reads from the current
    /// tick's in-progress events instead of the previous tick's published events.
    #[must_use]
    pub fn pending(self) -> PendingQuery<'w> {
        PendingQuery { query: self }
    }
}
```

**`src/lib.rs`** — re-export the two wrapper types:

```rust
pub use crate::change_log::PendingEvents;
pub use crate::query::PendingQuery;
```

(And in `prelude`.)

The `change_log` module's wrapper types need to be visible: change `mod change_log;` to keep the module private but re-export the types at the crate root.

**Verification:**

- `cargo test` — green; new tests in step 6.
- `cargo clippy` — clean. The `PendingAdded` / `PendingChanged` variants are now used (no dead-code allowance needed).
- `cargo doc` — the four new methods (`World::pending`, `PendingEvents::{removed, despawned, spawned}`, `Query::pending`, `PendingQuery::{added, changed}`) all have doc comments; intra-doc links to the bare counterparts resolve.

---

## Step 6 — Integration tests

**Commit:** `test: contract suite for lifecycle events`

Per D11, tests 2–19 plus 5b. New file `tests/it-lifecycle-events.rs`. Each test is one `#[test]` function; the existing suite continues to pass.

**Common helpers at the top:**

```rust
use esc::prelude::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[derive(Debug, PartialEq, Clone, Copy)]
struct Position(i32, i32);

#[derive(Debug, PartialEq, Clone, Copy)]
struct Velocity(i32, i32);

#[derive(Debug, PartialEq, Clone, Copy)]
struct Marker;

fn lww_position(_current: Option<&Position>, changes: Changes<Position>) -> Option<Position> {
    let mut next = None;
    for ch in changes {
        if let ComponentChange::Set(p) = ch { next = Some(p); }
    }
    next
}
```

### Test 2 — `Query::changed::<C>()` returns `(Some -> Some)` entities

Track `Position`. Spawn an entity with `Position(0,0)`. Step. Step again with a system that sets `Position(1,1)`. In the *third* step, `query().with::<Position>().changed::<Position>()` returns that entity. Confirms `(Some → Some)` shows in `changed`.

### Test 3 — `Query::added::<C>()` returns only first-time appearance + disjoint from changed

Same shape as test 2 but: in tick T spawn with `Position`, in tick T+1 modify, in tick T+2 collect both `added` and `changed` and assert their intersection is empty AND that the modify-target appears only in `changed`. The spawn-target was added two ticks ago and should appear in neither in tick T+2.

### Test 4 — `World::removed::<C>()` covers both Remove and Despawn-with-C

Two sub-cases in one test:
1. Tick T spawns entity with Position; tick T+1 emits `Proposal::remove::<Position>(e)`. Tick T+2: `world.removed::<Position>()` contains `e`.
2. Tick T spawns entity with Position; tick T+1 emits `Proposal::despawn(e)`. Tick T+2: `world.removed::<Position>()` contains `e`.

### Test 5 — `World::despawned()` only via `Proposal::despawn`

Tick T spawns; tick T+1 despawns via proposal. Tick T+2: `world.despawned()` contains the entity.

### Test 5b — Direct world mutations are silent

Build a world, `track::<Position>()`, call `world.spawn(...)` and `world.despawn(...)` and `world.insert::<Position>(...)` and `world.remove::<Position>(...)` directly between `flush_events` calls. Assert all five bare read accessors are empty after the next `flush_events`.

### Test 6 — `World::spawned()` + per-component `added` on spawn

Tick T+1 emits `Proposal::spawn(ComponentBundle::new().with(Position(0,0)).with(Velocity(0,0)))`. Tick T+2: `world.spawned()` contains the new entity; `query().added::<Position>()` and `query().added::<Velocity>()` both contain it.

### Test 7 — Same-tick consistent snapshot across phases

Schedule with two phases: A writes `Position(e)`, B asserts `query().with::<Position>().changed::<Position>()` is empty (phase B sees the *previous* tick's events). Run a second `Schedule::step` — phase B now sees `e`. Repeat to confirm both phases in the same tick see the same `published`.

### Test 8 — Visibility cleared on next `Schedule::step`

Step 1 modifies `Position(e1)`. Step 2 modifies `Position(e2)`. In step 2's systems, `published` contains e1. In step 3's systems, `published` contains only e2 (e1 was swapped out).

### Test 9 — `flush_events` is the explicit boundary

Build a world, `track::<Position>()`, spawn a `Position` entity via proposal in a directly-invoked `phase.step(&mut world)` (no schedule). Assert `query().added::<Position>()` is empty before `flush_events`. Call `world.flush_events()`. Assert it now contains the entity. Repeat with a second tick.

### Test 10 — Untracked type panics on `Query::changed`

`#[should_panic(expected = "World::track")]`. Build a world without tracking, call `query().changed::<Untracked>()`. Same for `added`.

### Test 11 — Untracked type panics on `World::removed`

Same shape as test 10 for `world.removed::<Untracked>()`.

### Test 12 — `(Some → Some)` no-op reducer still fires `changed` (not `added`)

Reducer always returns `Some(Position(0, 0))` regardless of input. After two steps where a system emits `Set(Position(0,0))`, `query().changed::<Position>()` contains the entity; `query().added::<Position>()` does not.

### Test 13 — Cost-proportional to change

1000 tracked `Position` entities; one system emits `Set(Position(1,1))` for entity 0 only. After a `Schedule::step`, `query().changed::<Position>().into_iter().count() == 1`.

### Test 14 — Composes with `Phase::parallel()`

Build the same schedule twice — one serial, one with `.parallel()`. Run one `Schedule::step` each. Assert `world.spawned()`, `world.despawned()`, and `query().changed::<Position>()` collected as `HashSet<EntityId>` match between the two runs.

### Test 15 — Composes with `Phase::parallel_reduce()`

Same shape as test 14 with `.parallel_reduce()`. Confirms event writes (in the serial apply loop) are unaffected by the reduce-time parallelism.

### Test 16 — `pending()` reads see this-tick writes

Schedule with phase A (writes `Position(e)`) → phase B (reads `world.pending().removed::<Position>()` — well, for *changed*: `query().pending().changed::<Position>()`). Assert phase B sees `e` via the pending accessor *in the same tick A wrote it*.

### Test 17 — Bare reads and pending reads are disjoint

Same schedule shape as test 16. In phase B, assert that `query().changed::<Position>()` (bare = published) does NOT contain phase A's this-tick write, while `query().pending().changed::<Position>()` does.

### Test 18 — `pending().*` reads have the same panic semantics

`#[should_panic]` tests for `world.pending().removed::<Untracked>()` and `query().pending().changed::<Untracked>()`.

### Test 19 — Composes with `Phase::parallel()` for pending reads

Two-phase schedule: phase A under `.parallel()` writes positions; phase B (also `.parallel()`) reads `query().pending().changed::<Position>()`. Assert the read contains phase A's writes. Run twice and compare to serial-mode result.

**Verification:** all 18 tests (2–19 + 5b) pass; full suite green.

---

## Step 7 — Doc pass

**Commit:** `doc: lifecycle events public surface and visibility windows`

Polish across the new public surface. No code changes beyond docstrings and intra-doc links.

**`World::track`, `World::with_tracked`, `World::flush_events`** — already drafted in step 1; review and tighten.

**`World::removed`, `World::despawned`, `World::spawned`** — already drafted in step 4; ensure each cross-references its `pending()` sibling.

**`World::pending`** — short doc with a one-liner example. Cross-reference back to the bare reads.

**`PendingEvents::{removed, despawned, spawned}`** — link each to its `World` counterpart and state "reads from the current tick's pending buffer."

**`Query::added`, `Query::changed`** — already drafted in step 4; add a sentence noting disjointness.

**`Query::pending`, `PendingQuery::{added, changed}`** — short docs; reference the bare counterparts.

**Module-level doc on `src/change_log.rs`** — already drafted in step 1; polish.

**`Schedule::step` doc** — already updated in step 3 to mention the automatic `flush_events`.

**`Phase::step` doc** — add one paragraph to the existing `# Consistency` section:

> Lifecycle event writes (for component types registered via [`World::track`]) happen during
> the apply pass: per-transition `added`/`changed`/`removed` insertions for tracked types,
> plus entity-level `spawned`/`despawned` for proposal-driven entity changes. Writes target
> the `pending` buffer; they become visible via the bare reads after the next
> [`World::flush_events`](crate::World::flush_events) (called automatically by
> [`Schedule::step`](crate::Schedule::step)) and via the `pending()` reads immediately. Empty
> phases write nothing; direct out-of-`Phase::step` mutations on `World` (e.g.
> [`World::spawn`](crate::World::spawn) called between phases) are silent.

**Cross-reference doctest** — one small doctest at the top of `src/change_log.rs` or under `World::track` showing the full lifecycle (track, schedule with a tracked-component system, step, read events). Useful for `cargo doc` browsability.

**Verification:**

- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` — clean. All intra-doc links resolve.
- `cargo test` — doctests pass.

---

## Cross-cutting verification (every step)

After each commit:

```bash
cargo fmt --check && \
cargo clippy --all-targets -- -D warnings && \
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps && \
cargo test
```

If any step fails any gate, fix in place before committing. The plan is linear: do not skip ahead. Step ordering matters — step 2 writes events the bare reads in step 4 will surface, and step 5 reuses step 4's filter machinery; reordering would require unwinding cross-step dependencies.

## Out of scope (reaffirmed)

- Per-reader cursors (Bevy `EventReader` style). Per-tick visibility only (research D5).
- Cross-tick coalescing / multi-tick history. One-tick visibility only (`description.md` non-goals).
- Observer / callback APIs. Out of scope per `description.md`.
- Built-in `PartialEq`-based change suppression. Value-blind by design (research D3).
- Built-in spatial-index types. Consumers maintain their own (`description.md` non-goals).
- A `combined()` accessor that unions `published` and `pending`. Re-introduces the double-processing ambiguity (research D13).
- Automatic candidate-set narrowing in `QueryIter` when event filters are present. Correct but unoptimized first cut; follow-on tuning if profiling shows it matters.
- A `Schedule`-level `with_tracking::<C>()` sugar. Trivially expressible as `world.track::<C>()`; not part of the first cut (research D7).
