//! Querying the world for entities that match a set of component filters.

use crate::{
    change_log::ChangeLogBuffer,
    component::Component,
    entity::EntityId,
    world::{World, assert_tracked},
};
use std::any::TypeId;

/// A filter over the entities in a [`World`].
///
/// Obtained from [`World::query`](crate::World::query); narrow it with
/// [`with`](Query::with) and [`without`](Query::without), then iterate it to get one
/// `EntityView` per matching entity.
pub struct Query<'w> {
    pub(crate) world: &'w World,
    with: Vec<TypeId>,
    without: Vec<TypeId>,
    pub(crate) event_filters: Vec<EventFilter>,
}

/// One lifecycle-event filter on a [`Query`]. Tagged with the source buffer (published vs
/// pending) and the event kind (added vs changed) — the same `QueryIter` code path
/// intersects against either buffer.
#[derive(Clone, Copy)]
pub(crate) enum EventFilter {
    PublishedAdded(TypeId),
    PublishedChanged(TypeId),
    PendingAdded(TypeId),
    PendingChanged(TypeId),
}

impl<'w> Query<'w> {
    pub(crate) fn new(world: &'w World) -> Self {
        Self {
            world,
            with: Vec::new(),
            without: Vec::new(),
            event_filters: Vec::new(),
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

    /// Narrows the query to entities where component `C` first appeared in the previous
    /// tick (the `(None -> Some)` transition). Disjoint from [`changed`](Self::changed) —
    /// an entity that just got `C` this tick appears here, *not* in `changed`.
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`World::track`](crate::World::track).
    #[must_use]
    pub fn added<C: Component>(mut self) -> Self {
        let type_id = TypeId::of::<C>();
        assert_tracked::<C>(&self.world.tracked);
        self.event_filters
            .push(EventFilter::PublishedAdded(type_id));
        self
    }

    /// Narrows the query to entities whose component `C` was modified in the previous tick
    /// (the `(Some -> Some)` transition). Disjoint from [`added`](Self::added) — an entity
    /// that just got `C` does not appear here.
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`World::track`](crate::World::track).
    #[must_use]
    pub fn changed<C: Component>(mut self) -> Self {
        let type_id = TypeId::of::<C>();
        assert_tracked::<C>(&self.world.tracked);
        self.event_filters
            .push(EventFilter::PublishedChanged(type_id));
        self
    }

    /// Switches into the namespaced [`PendingQuery`] surface, whose `added` / `changed`
    /// filters read from the current tick's in-progress `pending` buffer instead of the
    /// previous tick's `published` buffer.
    ///
    /// Use this for same-tick reactivity. The bare [`Self::added`] / [`Self::changed`]
    /// filters remain bound to `published`; the two windows are disjoint.
    #[must_use]
    pub fn pending(self) -> PendingQuery<'w> {
        PendingQuery { query: self }
    }
}

/// Namespaced sibling of the bare [`Query::added`] / [`Query::changed`] filters that
/// intersects against the current tick's in-progress `pending` buffer.
///
/// Obtained from [`Query::pending`]. Each method returns the underlying [`Query`] so
/// further chaining (or `into_iter()`) is unchanged.
pub struct PendingQuery<'w> {
    query: Query<'w>,
}

impl<'w> PendingQuery<'w> {
    /// See [`Query::added`]; intersects against `pending` instead of `published`.
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`World::track`](crate::World::track).
    #[must_use]
    pub fn added<C: Component>(mut self) -> Query<'w> {
        let type_id = TypeId::of::<C>();
        assert_tracked::<C>(&self.query.world.tracked);
        self.query
            .event_filters
            .push(EventFilter::PendingAdded(type_id));
        self.query
    }

    /// See [`Query::changed`]; intersects against `pending` instead of `published`.
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`World::track`](crate::World::track).
    #[must_use]
    pub fn changed<C: Component>(mut self) -> Query<'w> {
        let type_id = TypeId::of::<C>();
        assert_tracked::<C>(&self.query.world.tracked);
        self.query
            .event_filters
            .push(EventFilter::PendingChanged(type_id));
        self.query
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
            event_filters,
        } = self;

        let candidates: Box<dyn Iterator<Item = EntityId> + 'w> = if with.is_empty() {
            Box::new(world.entities())
        } else {
            match with
                .iter()
                .filter_map(|type_id| world.column(type_id))
                .min_by_key(|column| column.len())
            {
                Some(column) => Box::new(column.entities().iter().copied()),
                None => Box::new(std::iter::empty()),
            }
        };

        QueryIter {
            world,
            with,
            without,
            event_filters,
            candidates,
        }
    }
}

/// Iterator over the entities matched by a [`Query`].
pub struct QueryIter<'w> {
    world: &'w World,
    with: Vec<TypeId>,
    without: Vec<TypeId>,
    event_filters: Vec<EventFilter>,
    candidates: Box<dyn Iterator<Item = EntityId> + 'w>,
}

impl<'w> Iterator for QueryIter<'w> {
    type Item = EntityView<'w>;

    fn next(&mut self) -> Option<Self::Item> {
        for entity in self.candidates.by_ref() {
            let has_all = self.with.iter().all(|type_id| {
                self.world
                    .column(type_id)
                    .is_some_and(|column| column.contains(entity))
            });
            let has_none = self.without.iter().all(|type_id| {
                self.world
                    .column(type_id)
                    .is_none_or(|column| !column.contains(entity))
            });
            let passes_events = self
                .event_filters
                .iter()
                .all(|filter| event_filter_matches(self.world, *filter, entity));
            if has_all && has_none && passes_events {
                return Some(EntityView {
                    id: entity,
                    world: self.world,
                });
            }
        }
        None
    }
}

fn event_filter_matches(world: &World, filter: EventFilter, entity: EntityId) -> bool {
    let (buffer, type_id, kind) = match filter {
        EventFilter::PublishedAdded(t) => (&world.change_log.published, t, EventKind::Added),
        EventFilter::PublishedChanged(t) => (&world.change_log.published, t, EventKind::Changed),
        EventFilter::PendingAdded(t) => (&world.change_log.pending, t, EventKind::Added),
        EventFilter::PendingChanged(t) => (&world.change_log.pending, t, EventKind::Changed),
    };
    buffer_contains(buffer, type_id, kind, entity)
}

fn buffer_contains(
    buffer: &ChangeLogBuffer,
    type_id: TypeId,
    kind: EventKind,
    entity: EntityId,
) -> bool {
    buffer
        .per_component
        .get(&type_id)
        .is_some_and(|events| match kind {
            EventKind::Added => events.added.contains(&entity),
            EventKind::Changed => events.changed.contains(&entity),
        })
}

#[derive(Clone, Copy)]
enum EventKind {
    Added,
    Changed,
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
