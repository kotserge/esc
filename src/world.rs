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
    pub(crate) tracked: HashSet<TypeId>,
    pub(crate) entity_tracked_types: HashMap<EntityId, Vec<TypeId>>,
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
    fn require_component_id_for(&self, type_id: TypeId) -> ComponentId {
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
        let type_id = TypeId::of::<C>();
        let id = self.require_component_id::<C>();
        if !self.tracked.insert(type_id) {
            return; // already tracked; idempotent no-op
        }
        // Retroactively populate the per-entity index for entities that already have C.
        // Without this, despawns of pre-tracked entities would silently drop their
        // `removed::<C>` events once `record_despawn_events` starts reading the index.
        let entities: Vec<EntityId> = self.columns[id.0 as usize].entities().to_vec();
        for entity in entities {
            self.entity_tracked_types
                .entry(entity)
                .or_default()
                .push(type_id);
        }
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
        // Drop the index entry. If record_despawn_events already drained it (apply-path
        // case), this is a no-op HashMap::remove on the absent key.
        let _ = self.record_tracked_membership_drop_entity(entity);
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
        let type_id = TypeId::of::<C>();
        assert_tracked::<C>(&self.tracked);
        self.change_log
            .published
            .per_component
            .get(&type_id)
            .into_iter()
            .flat_map(|e| e.removed.iter().copied())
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
        self.record_tracked_membership_add(TypeId::of::<C>(), entity);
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
            self.record_tracked_membership_remove(TypeId::of::<C>(), entity);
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

    pub(crate) fn raw_get_component(
        &self,
        type_id: &TypeId,
        entity: EntityId,
    ) -> Option<&(dyn Any + Send + Sync)> {
        let id = self.component_id(*type_id)?;
        self.columns[id.0 as usize].get_any(entity)
    }

    pub(crate) fn raw_insert_component(
        &mut self,
        type_id: TypeId,
        entity: EntityId,
        value: AnyComponent,
    ) {
        let id = self.require_component_id_for(type_id);
        self.columns[id.0 as usize].insert_erased(entity, value);
        self.set_signature_bit(entity, id);
        self.record_tracked_membership_add(type_id, entity);
    }

    pub(crate) fn raw_remove_component(&mut self, type_id: TypeId, entity: EntityId) {
        let id = self.require_component_id_for(type_id);
        if self.columns[id.0 as usize].remove(entity) {
            self.clear_signature_bit(entity, id);
            self.record_tracked_membership_remove(type_id, entity);
        }
    }

    /// Records the lifecycle events for a despawn — per-tracked-type `removed` for every
    /// tracked component the entity has, plus the entity-level `despawned`.
    ///
    /// Reads the entity's tracked-type list from the per-entity index and clears it in
    /// one step (the entity is about to be despawned anyway). The subsequent
    /// [`Self::despawn`] call's drop-entity helper finds nothing to drop — that's a
    /// documented no-op `HashMap::remove` on the absent key.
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

    /// Records a single `(component, entity)` transition produced by the apply step.
    /// `was_present` is the component's presence on `entity` *before* the apply mutation;
    /// `false` writes to `added`, `true` writes to `changed`. No-op for untracked types.
    pub(crate) fn record_set_event(
        &mut self,
        type_id: TypeId,
        entity: EntityId,
        was_present: bool,
    ) {
        if !self.tracked.contains(&type_id) {
            return;
        }
        let events = self
            .change_log
            .pending
            .per_component
            .entry(type_id)
            .or_default();
        if was_present {
            events.changed.insert(entity);
        } else {
            events.added.insert(entity);
        }
    }

    /// Records a `(Some -> None)` transition in the apply loop. Caller must only invoke
    /// when the component was present pre-apply (the apply loop already discriminates).
    /// No-op for untracked types.
    pub(crate) fn record_remove_event(&mut self, type_id: TypeId, entity: EntityId) {
        if !self.tracked.contains(&type_id) {
            return;
        }
        self.change_log
            .pending
            .per_component
            .entry(type_id)
            .or_default()
            .removed
            .insert(entity);
    }

    /// Records the lifecycle events for a proposal-driven spawn — entity-level `spawned`
    /// plus per-tracked-type `added` for every component in the bundle's `type_ids`.
    /// Caller captures the TypeIds before the bundle is consumed by [`Self::spawn`].
    pub(crate) fn record_spawn_events(&mut self, entity: EntityId, type_ids: &[TypeId]) {
        self.change_log.pending.spawned.insert(entity);
        for type_id in type_ids {
            if self.tracked.contains(type_id) {
                self.change_log
                    .pending
                    .per_component
                    .entry(*type_id)
                    .or_default()
                    .added
                    .insert(entity);
            }
        }
    }

    /// Adds `type_id` to `entity`'s tracked-type list if `type_id` is currently tracked
    /// and not already present (dedupe per feature 8 D2). No-op for untracked types.
    /// Used by the despawn fast-path to enumerate which tracked types an entity had
    /// without iterating every column.
    pub(crate) fn record_tracked_membership_add(&mut self, type_id: TypeId, entity: EntityId) {
        if !self.tracked.contains(&type_id) {
            return;
        }
        let types = self.entity_tracked_types.entry(entity).or_default();
        if !types.contains(&type_id) {
            types.push(type_id);
        }
    }

    /// Removes `type_id` from `entity`'s tracked-type list. No-op for untracked types or
    /// when the entry doesn't exist. Drops the entity's entry entirely when its list
    /// goes empty to keep the map proportional to "entities with tracking", not
    /// "entities that ever had tracking."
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
    /// had (or `None` if it had none). Used by both `record_despawn_events` and
    /// `World::despawn` — the second caller passes through the returned value and
    /// discards it.
    pub(crate) fn record_tracked_membership_drop_entity(
        &mut self,
        entity: EntityId,
    ) -> Option<Vec<TypeId>> {
        self.entity_tracked_types.remove(&entity)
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

/// Panics with a uniform message if `C` is not in `tracked`. Shared by the bare
/// `World` / `Query` reads and the pending-side reads.
pub(crate) fn assert_tracked<C: Component>(tracked: &HashSet<TypeId>) {
    if !tracked.contains(&TypeId::of::<C>()) {
        panic!(
            "lifecycle event read on `{name}` requires World::track::<{name}>() first",
            name = std::any::type_name::<C>(),
        );
    }
}
