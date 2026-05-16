use crate::{component::Component, entity::EntityId, world::World};
use std::any::TypeId;

pub struct Query<'w> {
    world: &'w World,
    with: Vec<TypeId>,
    without: Vec<TypeId>,
}

impl<'w> Query<'w> {
    pub fn new(world: &'w World) -> Self {
        Self {
            world,
            with: Vec::new(),
            without: Vec::new(),
        }
    }

    pub fn with<C: Component>(mut self) -> Self {
        self.with.push(TypeId::of::<C>());
        self
    }

    pub fn without<C: Component>(mut self) -> Self {
        self.without.push(TypeId::of::<C>());
        self
    }

    pub fn iter(self) -> impl Iterator<Item = EntityView<'w>> + 'w {
        let Query {
            world,
            with,
            without,
        } = self;

        let candidate_set: Box<dyn Iterator<Item = EntityId> + 'w> = if with.is_empty() {
            Box::new(world.entities())
        } else {
            match with
                .iter()
                .filter_map(|tid| world.column(tid))
                .min_by_key(|col| col.len())
            {
                Some(col) => Box::new(col.keys().copied()),
                None => Box::new(std::iter::empty()),
            }
        };

        candidate_set
            .filter(move |&e| {
                let has_all = with
                    .iter()
                    .all(|tid| world.column(tid).map_or(false, |c| c.contains_key(&e)));
                let has_none = without
                    .iter()
                    .all(|tid| world.column(tid).map_or(true, |c| !c.contains_key(&e)));
                has_all && has_none
            })
            .map(move |id| EntityView { id, world })
    }
}

pub struct EntityView<'w> {
    pub id: EntityId,
    world: &'w World,
}

impl<'w> EntityView<'w> {
    pub fn get<C: Component>(&self) -> Option<&C> {
        self.world.get::<C>(self.id)
    }
    pub fn has<C: Component>(&self) -> bool {
        self.world.has::<C>(self.id)
    }
}
