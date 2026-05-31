//! Querying the world for entities that match a set of component filters.

use crate::{
    change_log::ChangeLogBuffer,
    column::ErasedColumn,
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

        // Fold the `with` / `without` type lists into bitmasks over `ComponentId`s,
        // so per-candidate matching is O(1) mask ops (feature 10, step 2). An
        // unregistered `with` type can never be satisfied — nothing has it — so the
        // query matches nothing (`impossible`); an unregistered `without` type is
        // always absent, a no-op constraint.
        let mut with_mask = 0u64;
        let mut impossible = false;
        for type_id in &with {
            match world.component_id(*type_id) {
                Some(id) => with_mask |= 1u64 << id.0,
                None => impossible = true,
            }
        }
        let mut without_mask = 0u64;
        for type_id in &without {
            if let Some(id) = world.component_id(*type_id) {
                without_mask |= 1u64 << id.0;
            }
        }

        let candidates = if impossible {
            Candidates::All(Box::new(std::iter::empty()))
        } else if with.is_empty() {
            Candidates::All(Box::new(world.entities()))
        } else {
            // Walk the smallest registered `with` column; the bitmask check then
            // confirms the rest of the filters per candidate.
            match with
                .iter()
                .filter_map(|type_id| world.column(type_id).map(|column| (*type_id, column)))
                .min_by_key(|(_, column)| column.len())
            {
                Some((type_id, column)) => Candidates::Column {
                    column,
                    type_id,
                    pos: 0,
                },
                None => Candidates::All(Box::new(std::iter::empty())),
            }
        };

        QueryIter {
            world,
            with_mask,
            without_mask,
            event_filters,
            candidates,
        }
    }
}

/// The candidate set a [`QueryIter`] walks.
///
/// `All` (no `with` filter) iterates every live entity by id. `Column` walks the
/// smallest matching `with` column by **dense position**, so the slot is known when
/// the view is yielded — that is what lets [`EntityView::get`] of the candidate type
/// skip the `EntityId → slot` hash (idea-3 D2b).
enum Candidates<'w> {
    All(Box<dyn Iterator<Item = EntityId> + 'w>),
    Column {
        column: &'w dyn ErasedColumn,
        type_id: TypeId,
        pos: usize,
    },
}

/// Iterator over the entities matched by a [`Query`].
pub struct QueryIter<'w> {
    world: &'w World,
    with_mask: u64,
    without_mask: u64,
    event_filters: Vec<EventFilter>,
    candidates: Candidates<'w>,
}

impl<'w> Iterator for QueryIter<'w> {
    type Item = EntityView<'w>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            // Pull the next candidate (and its dense-slot hint) first, so the
            // `&mut candidates` borrow is released before the `&self` filter check.
            let (entity, candidate) = match &mut self.candidates {
                Candidates::All(iter) => (iter.next()?, None),
                Candidates::Column {
                    column,
                    type_id,
                    pos,
                } => {
                    let column: &'w dyn ErasedColumn = *column;
                    let entities = column.entities();
                    if *pos >= entities.len() {
                        return None;
                    }
                    let index = *pos;
                    *pos += 1;
                    let hint = CandidateHint {
                        type_id: *type_id,
                        column,
                        index,
                    };
                    (entities[index], Some(hint))
                }
            };
            if self.passes(entity) {
                return Some(EntityView {
                    id: entity,
                    world: self.world,
                    candidate,
                });
            }
        }
    }
}

impl<'w> QueryIter<'w> {
    /// Whether `entity` satisfies the `with` / `without` / event filters.
    ///
    /// The `with` / `without` constraints reduce to two mask tests against the
    /// entity's component signature — flat in the number of filters. A candidate
    /// pulled from a `with` column already has that column's bit set, so the
    /// `with_mask` test subsumes the "skip the candidate type" shortcut the
    /// per-column probe used to need.
    fn passes(&self, entity: EntityId) -> bool {
        let sig = self.world.signature(entity);
        sig & self.with_mask == self.with_mask
            && sig & self.without_mask == 0
            && self
                .event_filters
                .iter()
                .all(|filter| event_filter_matches(self.world, *filter, entity))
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
    /// Set when this view came from a `with`-column candidate scan: the candidate
    /// column and the dense slot the entity was yielded from. Lets
    /// [`get`](Self::get) of the candidate type read `dense[index]` directly instead
    /// of hashing (idea-3 D2b).
    candidate: Option<CandidateHint<'w>>,
}

/// The candidate column + dense slot an [`EntityView`] was produced from.
#[derive(Clone, Copy)]
struct CandidateHint<'w> {
    type_id: TypeId,
    column: &'w dyn ErasedColumn,
    index: usize,
}

impl<'w> EntityView<'w> {
    /// The id of this entity.
    pub fn id(&self) -> EntityId {
        self.id
    }
    /// Borrows component `C`, or `None` if the entity lacks it.
    pub fn get<C: Component>(&self) -> Option<&C> {
        if let Some(hint) = &self.candidate
            && hint.type_id == TypeId::of::<C>()
        {
            // Candidate type during a column scan: the dense slot is already known,
            // so read it directly and skip the `EntityId → slot` hash.
            return hint.column.get_any_at(hint.index).downcast_ref::<C>();
        }
        self.world.get::<C>(self.id)
    }
    /// Whether the entity has component `C`.
    pub fn contains<C: Component>(&self) -> bool {
        self.world.contains::<C>(self.id)
    }
}
