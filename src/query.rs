//! Querying the world for entities that match a set of component filters.

use crate::{component::Component, entity::EntityId, world::World};
use std::any::TypeId;

/// A filter over the entities in a [`World`].
///
/// Obtained from [`World::query`](crate::World::query); narrow it with
/// [`with`](Query::with) and [`without`](Query::without), then iterate it to get one
/// `EntityView` per matching entity.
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

    /// Keeps only entities that have component `C`.
    #[must_use]
    pub fn with<C: Component>(mut self) -> Self {
        self.with.push(TypeId::of::<C>());
        self
    }

    /// Keeps only entities that lack component `C`.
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
                .filter_map(|type_id| world.column(type_id))
                .min_by_key(|column| column.len())
            {
                Some(column) => Box::new(column.keys().copied()),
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

/// Iterator over the entities matched by a [`Query`].
pub struct QueryIter<'w> {
    world: &'w World,
    with: Vec<TypeId>,
    without: Vec<TypeId>,
    candidates: Box<dyn Iterator<Item = EntityId> + 'w>,
}

impl<'w> Iterator for QueryIter<'w> {
    type Item = EntityView<'w>;

    fn next(&mut self) -> Option<Self::Item> {
        for entity in self.candidates.by_ref() {
            let has_all = self.with.iter().all(|type_id| {
                self.world
                    .column(type_id)
                    .is_some_and(|column| column.contains_key(&entity))
            });
            let has_none = self.without.iter().all(|type_id| {
                self.world
                    .column(type_id)
                    .is_none_or(|column| !column.contains_key(&entity))
            });
            if has_all && has_none {
                return Some(EntityView {
                    id: entity,
                    world: self.world,
                });
            }
        }
        None
    }
}

/// A read-only handle to one matched entity, valid for the duration of iteration.
pub struct EntityView<'w> {
    id: EntityId,
    world: &'w World,
}

impl<'w> EntityView<'w> {
    /// The id of this entity.
    pub fn id(&self) -> EntityId {
        self.id
    }
    /// Borrows component `C`, or `None` if the entity lacks it.
    pub fn get<C: Component>(&self) -> Option<&C> {
        self.world.get::<C>(self.id)
    }
    /// Whether the entity has component `C`.
    pub fn contains<C: Component>(&self) -> bool {
        self.world.contains::<C>(self.id)
    }
}
