use crate::{component::Component, entity::EntityId, query::Query};
use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};

pub struct World {
    pub bounds: Option<Bounds>,
    next_id: u64,
    entities: HashSet<EntityId>,
    columns: HashMap<TypeId, HashMap<EntityId, Box<dyn Any + Send + Sync>>>,
}

impl World {
    pub fn new(bounds: Option<Bounds>) -> Self {
        Self {
            bounds,
            next_id: 0,
            entities: HashSet::new(),
            columns: HashMap::new(),
        }
    }

    pub fn spawn(&mut self) -> EntityBuilder<'_> {
        let id = self.allocate_id();
        EntityBuilder {
            world: self,
            entity: id,
        }
    }

    pub fn despawn(&mut self, entity: EntityId) {
        self.entities.remove(&entity);
        for column in self.columns.values_mut() {
            column.remove(&entity);
        }
    }

    pub fn contains(&self, e: EntityId) -> bool {
        self.entities.contains(&e)
    }

    pub fn insert<C: Component>(&mut self, e: EntityId, c: C) {
        let tid = TypeId::of::<C>();
        self.columns.entry(tid).or_default().insert(e, Box::new(c));
    }

    pub fn remove<C: Component>(&mut self, e: EntityId) -> Option<C> {
        let tid = TypeId::of::<C>();
        self.columns
            .get_mut(&tid)?
            .remove(&e)
            .map(|c| *c.downcast::<C>().unwrap())
    }

    pub fn get<C: Component>(&self, entity: EntityId) -> Option<&C> {
        self.columns
            .get(&TypeId::of::<C>())?
            .get(&entity)?
            .downcast_ref::<C>()
    }

    pub fn has<C: Component>(&self, entity: EntityId) -> bool {
        self.columns
            .get(&TypeId::of::<C>())
            .map_or(false, |c| c.contains_key(&entity))
    }

    pub fn query(&self) -> Query<'_> {
        Query::new(self)
    }

    pub(crate) fn column(
        &self,
        tid: &TypeId,
    ) -> Option<&HashMap<EntityId, Box<dyn Any + Send + Sync>>> {
        self.columns.get(tid)
    }

    pub(crate) fn entities(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.entities.iter().copied()
    }

    pub(crate) fn raw_get(&self, tid: &TypeId, e: EntityId) -> Option<&(dyn Any + Send + Sync)> {
        self.columns.get(tid)?.get(&e).map(|b| &**b)
    }

    pub(crate) fn raw_insert(&mut self, tid: TypeId, e: EntityId, v: Box<dyn Any + Send + Sync>) {
        self.columns.entry(tid).or_default().insert(e, v);
    }

    pub(crate) fn raw_remove(&mut self, tid: TypeId, e: EntityId) {
        if let Some(column) = self.columns.get_mut(&tid) {
            column.remove(&e);
        }
    }

    pub(crate) fn allocate_id(&mut self) -> EntityId {
        let id = EntityId(self.next_id);
        self.next_id += 1;
        self.entities.insert(id);
        id
    }
}

// TODO SKO: This seems to be collapsable with SpawnBuilder at Proposal
pub struct EntityBuilder<'w> {
    world: &'w mut World,
    entity: EntityId,
}

impl<'w> EntityBuilder<'w> {
    pub fn with<C: Component>(self, component: C) -> Self {
        let type_id = TypeId::of::<C>();
        let column = self.world.columns.entry(type_id).or_default();
        column.insert(self.entity, Box::new(component));
        self
    }

    pub fn id(self) -> EntityId {
        self.entity
    }
}

#[derive(Debug, Clone)]
pub enum BoundaryConditions {
    Periodic,
    Reflective,
    Open,
}

#[derive(Debug, Clone)]
pub struct Bounds {
    pub size: (usize, usize),
    pub boundary: BoundaryConditions,
}
