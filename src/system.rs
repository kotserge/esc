use crate::{component::Component, entity::EntityId, world::World};
use std::any::{Any, TypeId};

pub trait System: Send + Sync {
    fn name(&self) -> &str {
        std::any::type_name::<Self>()
    }
    fn run(&self, world: &World) -> Vec<Proposal>;
}

impl<F> System for F
where
    F: Fn(&World) -> Vec<Proposal> + Send + Sync,
{
    fn run(&self, w: &World) -> Vec<Proposal> {
        self(w)
    }
}

pub enum Proposal {
    Set {
        entity: EntityId,
        type_id: TypeId,
        value: Box<dyn Any + Send + Sync>,
    },
    Remove {
        entity: EntityId,
        type_id: TypeId,
    },
    Spawn {
        components: Vec<(TypeId, Box<dyn Any + Send + Sync>)>,
    },
    Despawn {
        entity: EntityId,
    },
}

impl Proposal {
    pub fn set<C: Component>(entity: EntityId, c: C) -> Self {
        Self::Set {
            entity,
            type_id: TypeId::of::<C>(),
            value: Box::new(c),
        }
    }
    pub fn remove<C: Component>(entity: EntityId) -> Self {
        Self::Remove {
            entity,
            type_id: TypeId::of::<C>(),
        }
    }
    pub fn despawn(entity: EntityId) -> Self {
        Self::Despawn { entity }
    }
    pub fn spawn() -> SpawnBuilder {
        SpawnBuilder::default()
    }
}

// TODO SKO: This seems to be collapsable with EntityBuilder at World
#[derive(Default)]
pub struct SpawnBuilder {
    components: Vec<(TypeId, Box<dyn Any + Send + Sync>)>,
}
impl SpawnBuilder {
    pub fn with<C: Component>(mut self, c: C) -> Self {
        self.components.push((TypeId::of::<C>(), Box::new(c)));
        self
    }
    pub fn build(self) -> Proposal {
        Proposal::Spawn {
            components: self.components,
        }
    }
}
