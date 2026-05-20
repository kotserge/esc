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

    /// Borrows the resource of type `R`, or `None` if none was inserted.
    pub fn resource<R: Resource>(&self) -> Option<&R> {
        self.resources.get::<R>()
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
