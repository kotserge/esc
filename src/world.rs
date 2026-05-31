//! The world — stores entities, their components, and world-level resources.

use crate::{
    change_log::{ChangeLog, PendingEvents},
    column::{ErasedColumn, TypedColumn},
    component::{Component, ComponentBundle, ComponentId, MAX_COMPONENTS},
    entity::EntityId,
    erased::AnyComponent,
    query::Query,
    resource::{Resource, Resources},
};
use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};

/// Tracks the resources mutably borrowed by the currently executing phase.
///
/// Lifecycle: set by [`World::lock_resources`] at the start of a phase's step and
/// cleared by [`World::unlock_resources`] before the step returns (including on unwind).
pub(crate) struct LockedResources {
    pub(crate) phase_name: String,
    pub(crate) type_ids: HashSet<TypeId>,
}

/// Owns every entity, the components attached to them, and the world's resources.
///
/// Components are stored column-per-type. Mutate a world directly to set it up, then let
/// a [`Schedule`](crate::Schedule) drive it forward through reduced proposals.
#[derive(Default)]
pub struct World {
    resources: Resources,
    // Generational entity-id allocation: `generations[i]` is the current generation
    // for index `i`; `free_indices` holds indices freed by despawn, available for
    // reuse. Liveness itself stays in `entities`.
    generations: Vec<u32>,
    free_indices: Vec<u32>,
    entities: HashSet<EntityId>,
    // Component registration (feature 10): `registry` maps a component `TypeId` to
    // its dense `ComponentId`; `columns` is indexed by that id (array, no hash).
    // Columns are created at `register::<C>()` and are permanent for the world's
    // life — the apply path never mints one, so a write to an unregistered type
    // panics rather than silently creating a column.
    pub(crate) registry: HashMap<TypeId, ComponentId>,
    pub(crate) columns: Vec<Box<dyn ErasedColumn>>,
    // Per-entity component signature: `signatures[entity.index()]` is a `u64` bitmask
    // with bit `id` set iff the entity has the component with that `ComponentId`.
    // Maintained on every insert/remove/despawn; queries match a candidate in O(1)
    // mask ops instead of probing each filtered column (feature 10, step 2). Grown
    // lazily on insert; an out-of-range or never-written index reads as `0` (no
    // components) via [`World::signature`].
    signatures: Vec<u64>,
    pub(crate) locked: Option<LockedResources>,
    pub(crate) change_log: ChangeLog,
    // Lifecycle tracking (feature 10, step 3): `tracked_mask` is a `u64` with bit `id`
    // set iff that component type opted into lifecycle tracking via `track`. Which
    // tracked components an entity has is read straight off its signature
    // (`signature & tracked_mask`) — no separate per-entity index is kept.
    pub(crate) tracked_mask: u64,
}

impl World {
    /// Creates an empty world.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a resource, returning the previous value if one was present.
    pub fn insert_resource<R: Resource>(&mut self, resource: R) -> Option<R> {
        self.resources.insert(resource)
    }

    /// Builder-style counterpart to [`insert_resource`](Self::insert_resource).
    ///
    /// ```
    /// use esc::prelude::*;
    ///
    /// struct Bounds(u32, u32);
    ///
    /// let world = World::new().with_resource(Bounds(5, 5));
    /// assert!(world.resource::<Bounds>().is_some());
    /// ```
    #[must_use]
    pub fn with_resource<R: Resource>(mut self, resource: R) -> Self {
        self.insert_resource(resource);
        self
    }

    /// Registers component type `C`, assigning it a dense component id and
    /// creating its (empty) storage column. Idempotent. A component **must be
    /// registered before it is used** in any way — reading, writing, querying, or
    /// tracking an unregistered type panics. The contract is that the set of
    /// component types is fixed at build time: a type the world was never told about
    /// is assumed not to exist in the simulation, so touching it is a programming
    /// error, not a silent "absent". Registration is idempotent.
    ///
    /// # Panics
    /// Panics on the 65th distinct type registered — the query signature is a 64-bit
    /// mask, so a world holds at most 64 component types.
    ///
    /// ```
    /// use esc::prelude::*;
    /// struct Position(i32, i32);
    /// let mut world = World::new();
    /// world.register::<Position>();
    /// let e = world.spawn(ComponentBundle::new().with(Position(1, 2)));
    /// assert!(world.get::<Position>(e).is_some());
    /// ```
    pub fn register<C: Component>(&mut self) -> &mut Self {
        let type_id = TypeId::of::<C>();
        if !self.registry.contains_key(&type_id) {
            let next = self.columns.len();
            assert!(
                next < MAX_COMPONENTS,
                "cannot register more than {MAX_COMPONENTS} component types in one world \
                 (the query signature is a {MAX_COMPONENTS}-bit mask)"
            );
            let id = ComponentId(next as u16);
            self.registry.insert(type_id, id);
            self.columns.push(Box::<TypedColumn<C>>::default());
            self.change_log.register_component();
        }
        self
    }

    /// Builder-style counterpart to [`register`](Self::register).
    #[must_use]
    pub fn with_component<C: Component>(mut self) -> Self {
        self.register::<C>();
        self
    }

    /// The [`ComponentId`] for `type_id`, or `None` if the type is not registered.
    pub(crate) fn component_id(&self, type_id: TypeId) -> Option<ComponentId> {
        self.registry.get(&type_id).copied()
    }

    /// `entity`'s component signature — a `u64` bitmask with bit `id` set iff the
    /// entity has the component with that [`ComponentId`]. An entity with no
    /// components (or one whose index has never been written) reads as `0`.
    pub(crate) fn signature(&self, entity: EntityId) -> u64 {
        self.signatures
            .get(entity.index() as usize)
            .copied()
            .unwrap_or(0)
    }

    /// Sets `entity`'s bit for `id`, growing the signature table to cover the index.
    fn set_signature_bit(&mut self, entity: EntityId, id: ComponentId) {
        let i = entity.index() as usize;
        if i >= self.signatures.len() {
            self.signatures.resize(i + 1, 0);
        }
        self.signatures[i] |= 1u64 << id.0;
    }

    /// Clears `entity`'s bit for `id`. No-op if the index is not covered yet.
    fn clear_signature_bit(&mut self, entity: EntityId, id: ComponentId) {
        if let Some(sig) = self.signatures.get_mut(entity.index() as usize) {
            *sig &= !(1u64 << id.0);
        }
    }

    /// Whether the component with `id` opted into lifecycle tracking via [`track`](Self::track).
    pub(crate) fn is_tracked(&self, id: ComponentId) -> bool {
        self.tracked_mask & (1u64 << id.0) != 0
    }

    /// The [`ComponentId`] for `C`, panicking if `C` has not been registered. Every
    /// access path that names `C` — read, write, query, or track — resolves through
    /// here, so an unregistered type fails fast with a message naming it.
    pub(crate) fn require_component_id<C: Component>(&self) -> ComponentId {
        self.component_id(TypeId::of::<C>()).unwrap_or_else(|| {
            panic!(
                "component `{name}` used before World::register::<{name}>(); \
                 every component type must be registered before it is read, written, \
                 queried, or tracked",
                name = std::any::type_name::<C>(),
            )
        })
    }

    /// As [`require_component_id`](Self::require_component_id) but from a `TypeId`
    /// (proposal-driven `Set` / `Remove` / `Spawn`, which don't name `C`).
    pub(crate) fn require_component_id_for(&self, type_id: TypeId) -> ComponentId {
        self.component_id(type_id).unwrap_or_else(|| {
            panic!(
                "a proposal targets an unregistered component type {type_id:?}; \
                 register it on the world before driving the schedule"
            )
        })
    }

    /// Builder-style counterpart to [`spawn`](Self::spawn) that drops the returned
    /// [`EntityId`]. Useful when populating a world with entities you won't need
    /// to refer to by id; fall back to [`spawn`](Self::spawn) when you do.
    ///
    /// ```
    /// use esc::prelude::*;
    ///
    /// struct Tile;
    ///
    /// let world = World::new()
    ///     .with_component::<Tile>()
    ///     .with_entity(ComponentBundle::new().with(Tile))
    ///     .with_entity(ComponentBundle::new().with(Tile));
    /// assert_eq!(world.entities().count(), 2);
    /// ```
    #[must_use]
    pub fn with_entity(mut self, bundle: ComponentBundle) -> Self {
        self.spawn(bundle);
        self
    }

    /// Opts into tracking lifecycle events for component type `C`.
    ///
    /// After calling this, [`Phase::step`](crate::Phase::step) records `added` / `changed`
    /// / `removed` transitions for `C` into the world's change log. The corresponding read
    /// methods on `World` and [`Query`](crate::Query) — [`Self::removed`], [`Query::added`],
    /// [`Query::changed`] (and their [`Self::pending`] siblings) — then return non-panicking
    /// iterators; reads on a type that has not been tracked panic. Tracking is idempotent —
    /// calling twice for the same type is a no-op.
    ///
    /// Entity-level [`Self::spawned`] / [`Self::despawned`] events are always tracked and
    /// require no opt-in.
    ///
    /// # Panics
    /// Panics if `C` was not first registered via [`register`](Self::register) — you
    /// cannot track a type the world does not know about.
    ///
    /// ```
    /// use esc::prelude::*;
    ///
    /// #[derive(Debug)]
    /// struct Position(i32, i32);
    ///
    /// fn lww(_c: Option<&Position>, changes: Changes<Position>) -> Option<Position> {
    ///     let mut next = None;
    ///     for ch in changes {
    ///         if let ComponentChange::Set(p) = ch { next = Some(p); }
    ///     }
    ///     next
    /// }
    ///
    /// let mut world = World::new().with_component::<Position>().with_tracked::<Position>();
    /// let e = world.spawn(ComponentBundle::new());
    /// let set = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(1, 1))]);
    /// let schedule = Schedule::new()
    ///     .with_phase(Phase::new("p").with_reducer(lww).with_system(set));
    /// schedule.step(&mut world); // tick 1 writes
    /// schedule.step(&mut world); // tick 2 publishes tick 1's writes
    ///
    /// assert!(world.query().added::<Position>().into_iter().any(|v| v.id() == e));
    /// ```
    pub fn track<C: Component>(&mut self) {
        let id = self.require_component_id::<C>();
        // Setting the bit is all that's needed, even for entities that already have C:
        // a despawn reads which tracked components an entity holds from
        // `signature & tracked_mask`, and those entities' signatures already carry C's
        // bit — so a late `track::<C>` retroactively covers them with no backfill.
        self.tracked_mask |= 1u64 << id.0;
    }

    /// Builder-style counterpart to [`track`](Self::track).
    #[must_use]
    pub fn with_tracked<C: Component>(mut self) -> Self {
        self.track::<C>();
        self
    }

    /// Publishes the events accumulated in the world's pending buffer (making them visible
    /// via the bare lifecycle reads) and clears the now-prior buffer in place to receive
    /// the next tick's writes.
    ///
    /// Called automatically at the start of every [`Schedule::step`](crate::Schedule::step);
    /// also available for direct [`Phase::step`](crate::Phase::step) callers that manage
    /// their own tick boundary.
    pub fn flush_events(&mut self) {
        self.change_log.swap_and_clear();
    }

    /// Borrows the resource of type `R`, or `None` if none was inserted.
    ///
    /// # Panics
    /// Panics if `R` is mutably borrowed by a system in the currently executing
    /// phase. Outside of `Phase::step` this never panics.
    pub fn resource<R: Resource>(&self) -> Option<&R> {
        self.assert_unlocked::<R>();
        self.resources.get::<R>()
    }

    /// Mutably borrows the resource of type `R`, or `None` if none was inserted.
    ///
    /// Intended for setup and teardown outside of [`Phase::step`](crate::Phase::step) —
    /// systems running inside a phase receive `&mut R` through the per-phase
    /// mutable-system builder on [`Phase`](crate::Phase).
    ///
    /// # Panics
    /// Panics if `R` is mutably borrowed by a system in the currently executing
    /// phase. Outside of `Phase::step` this never panics.
    pub fn resource_mut<R: Resource>(&mut self) -> Option<&mut R> {
        self.assert_unlocked::<R>();
        self.resources.get_mut::<R>()
    }

    pub(crate) fn take_resource<R: Resource>(&mut self) -> Option<R> {
        self.resources.remove::<R>()
    }

    pub(crate) fn lock_resources(&mut self, phase_name: &str, type_ids: &HashSet<TypeId>) {
        self.locked = Some(LockedResources {
            phase_name: phase_name.to_string(),
            type_ids: type_ids.clone(),
        });
    }

    pub(crate) fn unlock_resources(&mut self) {
        self.locked = None;
    }

    fn assert_unlocked<R: Resource>(&self) {
        if let Some(lock) = &self.locked
            && lock.type_ids.contains(&TypeId::of::<R>())
        {
            panic!(
                "resource '{}' is mutably borrowed by phase '{}'; \
                 access via the system's &mut R parameter, \
                 or move the reader to a different phase",
                std::any::type_name::<R>(),
                lock.phase_name,
            );
        }
    }

    /// Spawns a new entity carrying `bundle` and returns its id.
    pub fn spawn(&mut self, bundle: ComponentBundle) -> EntityId {
        let entity = self.allocate_id();
        for (type_id, value) in bundle.parts {
            self.raw_insert_component(type_id, entity, value);
        }
        entity
    }

    /// Removes `entity` along with all of its components.
    ///
    /// Recycles the entity's index for reuse with a bumped generation. A stale copy
    /// of `entity` held past this call never aliases the next occupant of the index
    /// (its generation no longer matches). Despawning an id that is not live — a
    /// stale id, or a second despawn — is a no-op (and must be, so the index is not
    /// freed twice).
    pub fn despawn(&mut self, entity: EntityId) {
        if !self.entities.remove(&entity) {
            return;
        }
        // Columns are permanent (created at `register`), so the entity is removed from
        // each but no column is dropped.
        for column in &mut self.columns {
            column.remove(entity);
        }
        // Clear the whole signature in one write — the index may be recycled, so a
        // fresh occupant must start from no components.
        if let Some(sig) = self.signatures.get_mut(entity.index() as usize) {
            *sig = 0;
        }
        // Recycle the index with a bumped generation (wraps after u32::MAX reuses of
        // this index; see the D3 research note on generation exhaustion).
        let index = entity.index() as usize;
        self.generations[index] = self.generations[index].wrapping_add(1);
        self.free_indices.push(entity.index());
    }

    /// Whether `entity` exists in the world.
    pub fn exists(&self, entity: EntityId) -> bool {
        self.entities.contains(&entity)
    }

    /// Iterates the ids of all live entities.
    pub fn entities(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.entities.iter().copied()
    }

    /// Iterates the ids of entities that lost component `C` in the previous tick —
    /// either via a `Remove` proposal or via despawn of an entity that had `C`.
    ///
    /// Returns an empty iterator when nothing matches. Direct out-of-`Phase::step`
    /// mutations (e.g. [`Self::despawn`] called between phases or during setup) are
    /// silent — events describe the proposal pipeline's output, not arbitrary world
    /// mutations. For the in-progress current-tick view see
    /// [`Self::pending`]`().removed::<C>()`.
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`Self::track`].
    pub fn removed<C: Component>(&self) -> impl Iterator<Item = EntityId> + '_ {
        let id = require_tracked_id::<C>(self);
        self.change_log.published.per_component[id.0 as usize]
            .removed
            .iter()
            .copied()
    }

    /// Iterates the ids of entities removed entirely in the previous tick via a
    /// `Despawn` proposal. Direct out-of-`Phase::step` `world.despawn(...)` calls are
    /// silent. For the in-progress current-tick view see
    /// [`Self::pending`]`().despawned()`.
    pub fn despawned(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.change_log.published.despawned.iter().copied()
    }

    /// Iterates the ids of entities created in the previous tick via a `Spawn` proposal.
    /// Direct out-of-`Phase::step` `world.spawn(...)` calls are silent. For the in-progress
    /// current-tick view see [`Self::pending`]`().spawned()`.
    pub fn spawned(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.change_log.published.spawned.iter().copied()
    }

    /// Returns a [`PendingEvents`] view into the current tick's in-progress lifecycle
    /// event buffer.
    ///
    /// Use this for same-tick reactivity (e.g. a maintenance phase that reads writes
    /// produced by an earlier phase in the same `Schedule::step`). For the cross-tick
    /// view see [`Self::removed`] / [`Self::despawned`] / [`Self::spawned`] and the
    /// bare filters on [`Query`](crate::Query).
    pub fn pending(&self) -> PendingEvents<'_> {
        PendingEvents::new(self)
    }

    /// Inserts `component` on `entity`, returning the previous value if one was present.
    pub fn insert<C: Component>(&mut self, entity: EntityId, component: C) -> Option<C> {
        let id = self.require_component_id::<C>();
        let previous = self.columns[id.0 as usize]
            .as_any_mut()
            .downcast_mut::<TypedColumn<C>>()
            .expect("BUG: column type mismatch")
            .insert(entity, component);
        self.set_signature_bit(entity, id);
        previous
    }

    /// Removes and returns component `C` from `entity`, or `None` if the entity did
    /// not have it.
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`register`](Self::register).
    pub fn remove<C: Component>(&mut self, entity: EntityId) -> Option<C> {
        let id = self.require_component_id::<C>();
        let removed = self.columns[id.0 as usize]
            .as_any_mut()
            .downcast_mut::<TypedColumn<C>>()
            .expect("BUG: column type mismatch")
            .remove_typed(entity);
        if removed.is_some() {
            self.clear_signature_bit(entity, id);
        }
        removed
    }

    /// Borrows component `C` of `entity`, or `None` if the entity lacks it.
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`register`](Self::register).
    pub fn get<C: Component>(&self, entity: EntityId) -> Option<&C> {
        let id = self.require_component_id::<C>();
        self.columns[id.0 as usize]
            .get_any(entity)?
            .downcast_ref::<C>()
    }

    /// Whether `entity` has component `C`.
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`register`](Self::register).
    pub fn contains<C: Component>(&self, entity: EntityId) -> bool {
        let id = self.require_component_id::<C>();
        self.columns[id.0 as usize].contains(entity)
    }

    /// Starts a [`Query`] over this world.
    pub fn query(&self) -> Query<'_> {
        Query::new(self)
    }

    pub(crate) fn column(&self, type_id: &TypeId) -> Option<&dyn ErasedColumn> {
        let id = self.component_id(*type_id)?;
        Some(self.columns[id.0 as usize].as_ref())
    }

    /// Whether `entity` has the component with [`ComponentId`] `id`. The by-id sibling of
    /// [`contains`](Self::contains) for the apply pass, which has already resolved the id.
    pub(crate) fn contains_by_id(&self, id: ComponentId, entity: EntityId) -> bool {
        self.columns[id.0 as usize].contains(entity)
    }

    /// Borrows `entity`'s value in the column with [`ComponentId`] `id`, or `None` if
    /// absent. The reduce pass's `current` fetch, by id — no `TypeId` hash per group.
    pub(crate) fn raw_get_by_id(
        &self,
        id: ComponentId,
        entity: EntityId,
    ) -> Option<&(dyn Any + Send + Sync)> {
        self.columns[id.0 as usize].get_any(entity)
    }

    /// Inserts `value` into the column with [`ComponentId`] `id` and sets the signature
    /// bit. The apply pass resolves the id once and calls this directly.
    pub(crate) fn raw_insert_by_id(
        &mut self,
        id: ComponentId,
        entity: EntityId,
        value: AnyComponent,
    ) {
        self.columns[id.0 as usize].insert_erased(entity, value);
        self.set_signature_bit(entity, id);
    }

    /// `TypeId` entry point for [`spawn`](Self::spawn), whose bundle parts carry `TypeId`s.
    /// Resolves the id (panicking on an unregistered type) then delegates to
    /// [`raw_insert_by_id`](Self::raw_insert_by_id).
    pub(crate) fn raw_insert_component(
        &mut self,
        type_id: TypeId,
        entity: EntityId,
        value: AnyComponent,
    ) {
        let id = self.require_component_id_for(type_id);
        self.raw_insert_by_id(id, entity, value);
    }

    /// Removes `entity` from the column with [`ComponentId`] `id`, clearing the signature
    /// bit. Returns whether a value was present.
    pub(crate) fn raw_remove_by_id(&mut self, id: ComponentId, entity: EntityId) -> bool {
        let removed = self.columns[id.0 as usize].remove(entity);
        if removed {
            self.clear_signature_bit(entity, id);
        }
        removed
    }

    /// Records the lifecycle events for a despawn — per-tracked-type `removed` for every
    /// tracked component the entity has, plus the entity-level `despawned`.
    ///
    /// Which tracked components the entity holds is read directly off its signature:
    /// `signature & tracked_mask` is the set of tracked-component bits, so each set bit
    /// is a `ComponentId` whose `removed` slot the entity joins. Must run before
    /// [`Self::despawn`] clears the signature.
    pub(crate) fn record_despawn_events(&mut self, entity: EntityId) {
        let mut tracked_present = self.signature(entity) & self.tracked_mask;
        while tracked_present != 0 {
            let id = tracked_present.trailing_zeros() as usize;
            self.change_log.pending.per_component[id]
                .removed
                .insert(entity);
            tracked_present &= tracked_present - 1; // clear the lowest set bit
        }
        self.change_log.pending.despawned.insert(entity);
    }

    /// Records a single `(component, entity)` transition produced by the apply step, by
    /// [`ComponentId`]. `was_present` is the component's presence on `entity` *before* the
    /// apply mutation; `false` writes to `added`, `true` writes to `changed`. No-op for
    /// untracked types.
    pub(crate) fn record_set_event_by_id(
        &mut self,
        id: ComponentId,
        entity: EntityId,
        was_present: bool,
    ) {
        if !self.is_tracked(id) {
            return;
        }
        let events = &mut self.change_log.pending.per_component[id.0 as usize];
        if was_present {
            events.changed.insert(entity);
        } else {
            events.added.insert(entity);
        }
    }

    /// Records a `(Some -> None)` transition in the apply loop, by [`ComponentId`]. Caller
    /// must only invoke when the component was present pre-apply (the apply loop already
    /// discriminates). No-op for untracked types.
    pub(crate) fn record_remove_event_by_id(&mut self, id: ComponentId, entity: EntityId) {
        if !self.is_tracked(id) {
            return;
        }
        self.change_log.pending.per_component[id.0 as usize]
            .removed
            .insert(entity);
    }

    /// Records the lifecycle events for a proposal-driven spawn — entity-level `spawned`
    /// plus per-tracked-type `added` for every component in the bundle's `type_ids`.
    /// Caller captures the TypeIds before the bundle is consumed by [`Self::spawn`].
    pub(crate) fn record_spawn_events(&mut self, entity: EntityId, type_ids: &[TypeId]) {
        self.change_log.pending.spawned.insert(entity);
        for type_id in type_ids {
            if let Some(id) = self.component_id(*type_id)
                && self.is_tracked(id)
            {
                self.change_log.pending.per_component[id.0 as usize]
                    .added
                    .insert(entity);
            }
        }
    }

    fn allocate_id(&mut self) -> EntityId {
        let (index, generation) = match self.free_indices.pop() {
            Some(index) => (index, self.generations[index as usize]),
            None => {
                let index = self.generations.len() as u32;
                self.generations.push(0);
                (index, 0)
            }
        };
        let entity = EntityId::new(index, generation);
        self.entities.insert(entity);
        entity
    }
}

/// Resolves `C` to its [`ComponentId`] for a lifecycle read, panicking if `C` is
/// unregistered (D12) or registered but not tracked. Returns the id so callers index
/// the change-log buffers directly. Shared by the bare `World` / `Query` reads and the
/// pending-side reads.
pub(crate) fn require_tracked_id<C: Component>(world: &World) -> ComponentId {
    let id = world.require_component_id::<C>();
    if !world.is_tracked(id) {
        panic!(
            "lifecycle event read on `{name}` requires World::track::<{name}>() first",
            name = std::any::type_name::<C>(),
        );
    }
    id
}
