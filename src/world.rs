use crate::{component::Component, entity::EntityId};
use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};

pub struct World {
    next_id: u64,
    entities: HashSet<EntityId>,
    columns: HashMap<TypeId, HashMap<EntityId, Box<dyn Any + Send + Sync>>>,
}

impl World {
    pub fn new() -> Self {
        Self {
            next_id: 0,
            entities: HashSet::new(),
            columns: HashMap::new(),
        }
    }

    pub fn spawn(&mut self) -> EntityBuilder<'_> {
        let entity_id = EntityId(self.next_id);
        self.next_id += 1;
        EntityBuilder {
            world: self,
            entity_id,
        }
    }

    pub fn despawn(&mut self, entity: EntityId) {
        for column in self.columns.values_mut() {
            column.remove(&entity);
        }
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

    pub(crate) fn get<C: Component>(&self, entity: EntityId) -> Option<&C> {
        self.columns
            .get(&TypeId::of::<C>())?
            .get(&entity)?
            .downcast_ref::<C>()
    }

    pub(crate) fn has<C: Component>(&self, entity: EntityId) -> bool {
        self.columns
            .get(&TypeId::of::<C>())
            .map_or(false, |c| c.contains_key(&entity))
    }
}

pub struct EntityBuilder<'w> {
    world: &'w mut World,
    entity_id: EntityId,
}

impl<'w> EntityBuilder<'w> {
    pub fn with<C: Component>(self, component: C) -> Self {
        let type_id = TypeId::of::<C>();
        let column = self.world.columns.entry(type_id).or_default();
        column.insert(self.entity_id, Box::new(component));
        self
    }

    pub fn id(self) -> EntityId {
        self.entity_id
    }
}
