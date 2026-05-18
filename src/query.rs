use crate::{component::Component, entity::EntityId, world::World};
use std::any::TypeId;

pub struct Query<'w> {
    world: &'w World,
    with: Vec<TypeId>,
    without: Vec<TypeId>,
}

impl<'w> Query<'w> {
    pub(crate) fn new(world: &'w World) -> Self {
        Self {
            world,
            with: Vec::new(),
            without: Vec::new(),
        }
    }

    #[must_use]
    pub fn with<C: Component>(mut self) -> Self {
        self.with.push(TypeId::of::<C>());
        self
    }

    #[must_use]
    pub fn without<C: Component>(mut self) -> Self {
        self.without.push(TypeId::of::<C>());
        self
    }
}

impl<'w> IntoIterator for Query<'w> {
    type Item = EntityView<'w>;
    type IntoIter = QueryIter<'w>;
    fn into_iter(self) -> Self::IntoIter {
        let Query {
            world,
            with,
            without,
        } = self;

        let candidates: Box<dyn Iterator<Item = EntityId> + 'w> = if with.is_empty() {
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

        QueryIter {
            world,
            with,
            without,
            candidates,
        }
    }
}

pub struct QueryIter<'w> {
    world: &'w World,
    with: Vec<TypeId>,
    without: Vec<TypeId>,
    candidates: Box<dyn Iterator<Item = EntityId> + 'w>,
}

impl<'w> Iterator for QueryIter<'w> {
    type Item = EntityView<'w>;

    fn next(&mut self) -> Option<Self::Item> {
        for e in self.candidates.by_ref() {
            let has_all = self
                .with
                .iter()
                .all(|tid| self.world.column(tid).is_some_and(|c| c.contains_key(&e)));
            let has_none = self
                .without
                .iter()
                .all(|tid| self.world.column(tid).is_none_or(|c| !c.contains_key(&e)));
            if has_all && has_none {
                return Some(EntityView {
                    id: e,
                    world: self.world,
                });
            }
        }
        None
    }
}

pub struct EntityView<'w> {
    id: EntityId,
    world: &'w World,
}

impl<'w> EntityView<'w> {
    pub fn id(&self) -> EntityId {
        self.id
    }
    pub fn get<C: Component>(&self) -> Option<&C> {
        self.world.get::<C>(self.id)
    }
    pub fn has<C: Component>(&self) -> bool {
        self.world.has::<C>(self.id)
    }
}
