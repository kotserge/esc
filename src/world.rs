//! The world — stores entities, their components, and world-level resources.

use crate::{
    component::{Component, ComponentBundle},
    entity::EntityId,
    erased::AnyComponent,
    query::Query,
    resource::{Resource, Resources},
};
use std::any::TypeId;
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
    next_id: u64,
    entities: HashSet<EntityId>,
    columns: HashMap<TypeId, HashMap<EntityId, AnyComponent>>,
    pub(crate) locked: Option<LockedResources>,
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
    ///     .with_entity(ComponentBundle::new().with(Tile))
    ///     .with_entity(ComponentBundle::new().with(Tile));
    /// assert_eq!(world.entities().count(), 2);
    /// ```
    #[must_use]
    pub fn with_entity(mut self, bundle: ComponentBundle) -> Self {
        self.spawn(bundle);
        self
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
    pub fn despawn(&mut self, entity: EntityId) {
        self.entities.remove(&entity);
        for column in self.columns.values_mut() {
            column.remove(&entity);
        }
        self.columns.retain(|_, column| !column.is_empty());
    }

    /// Whether `entity` exists in the world.
    pub fn exists(&self, entity: EntityId) -> bool {
        self.entities.contains(&entity)
    }

    /// Iterates the ids of all live entities.
    pub fn entities(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.entities.iter().copied()
    }

    /// Inserts `component` on `entity`, returning the previous value if one was present.
    pub fn insert<C: Component>(&mut self, entity: EntityId, component: C) -> Option<C> {
        let type_id = TypeId::of::<C>();
        self.columns
            .entry(type_id)
            .or_default()
            .insert(entity, Box::new(component))
            .map(|previous| *previous.downcast::<C>().unwrap())
    }

    /// Removes and returns component `C` from `entity`, if present.
    pub fn remove<C: Component>(&mut self, entity: EntityId) -> Option<C> {
        let type_id = TypeId::of::<C>();
        self.columns
            .get_mut(&type_id)?
            .remove(&entity)
            .map(|component| *component.downcast::<C>().unwrap())
    }

    /// Borrows component `C` of `entity`, or `None` if absent.
    pub fn get<C: Component>(&self, entity: EntityId) -> Option<&C> {
        self.columns
            .get(&TypeId::of::<C>())?
            .get(&entity)?
            .downcast_ref::<C>()
    }

    /// Whether `entity` has component `C`.
    pub fn contains<C: Component>(&self, entity: EntityId) -> bool {
        self.columns
            .get(&TypeId::of::<C>())
            .is_some_and(|column| column.contains_key(&entity))
    }

    /// Starts a [`Query`] over this world.
    pub fn query(&self) -> Query<'_> {
        Query::new(self)
    }

    pub(crate) fn column(&self, type_id: &TypeId) -> Option<&HashMap<EntityId, AnyComponent>> {
        self.columns.get(type_id)
    }

    pub(crate) fn raw_get_component(
        &self,
        type_id: &TypeId,
        entity: EntityId,
    ) -> Option<&AnyComponent> {
        self.columns.get(type_id)?.get(&entity)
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
    }

    pub(crate) fn raw_remove_component(&mut self, type_id: TypeId, entity: EntityId) {
        if let Some(column) = self.columns.get_mut(&type_id) {
            column.remove(&entity);
        }
    }

    fn allocate_id(&mut self) -> EntityId {
        let entity = EntityId(self.next_id);
        self.next_id += 1;
        self.entities.insert(entity);
        entity
    }
}
