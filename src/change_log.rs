//! Per-tick lifecycle events for tracked component types.
//!
//! The [`World`](crate::World) keeps a [`ChangeLog`] with two [`ChangeLogBuffer`]s:
//! `published` (visible via the bare `World::removed` / `Query::changed` etc. reads) and
//! `pending` (being built during the current tick; visible via `World::pending()` /
//! `Query::pending()` reads). [`World::flush_events`](crate::World::flush_events) swaps
//! them and clears the new `pending` in place.

use crate::component::Component;
use crate::entity::EntityId;
use crate::world::{World, assert_tracked};
use std::any::TypeId;
use std::collections::{HashMap, HashSet};

/// Per-type lifecycle event sets for one component type.
///
/// `added` and `changed` are disjoint by construction (the apply step writes to one or the
/// other based on the pre-apply presence of the component on the entity).
#[derive(Default)]
pub(crate) struct ComponentEvents {
    pub added: HashSet<EntityId>,
    pub changed: HashSet<EntityId>,
    pub removed: HashSet<EntityId>,
}

impl ComponentEvents {
    pub(crate) fn clear(&mut self) {
        self.added.clear();
        self.changed.clear();
        self.removed.clear();
    }
}

/// One full snapshot of a tick's lifecycle events. The [`ChangeLog`] holds two of these:
/// `published` (read by the bare API) and `pending` (being built this tick).
#[derive(Default)]
pub(crate) struct ChangeLogBuffer {
    pub spawned: HashSet<EntityId>,
    pub despawned: HashSet<EntityId>,
    pub per_component: HashMap<TypeId, ComponentEvents>,
}

impl ChangeLogBuffer {
    pub(crate) fn clear(&mut self) {
        self.spawned.clear();
        self.despawned.clear();
        for events in self.per_component.values_mut() {
            events.clear();
        }
    }
}

/// Double-buffered lifecycle event store owned by [`World`](crate::World).
#[derive(Default)]
pub(crate) struct ChangeLog {
    pub published: ChangeLogBuffer,
    pub pending: ChangeLogBuffer,
}

impl ChangeLog {
    /// Publishes `pending` (becomes the new `published`) and clears the now-prior buffer in
    /// place so it can be reused as the new `pending` next tick. Capacity is retained.
    pub(crate) fn swap_and_clear(&mut self) {
        std::mem::swap(&mut self.published, &mut self.pending);
        self.pending.clear();
    }
}

/// A view into the [`World`]'s in-progress (this-tick) lifecycle events.
///
/// Obtained from [`World::pending`]. Mirrors the bare reads on `World` (`removed`,
/// `despawned`, `spawned`), but every method reads from the `pending` buffer instead of
/// `published` — exposing writes that the current tick's earlier phases have produced
/// but that have not yet been published.
///
/// The two read surfaces are disjoint by construction; a consumer that wants both
/// reads both APIs and unions client-side.
pub struct PendingEvents<'w> {
    world: &'w World,
}

impl<'w> PendingEvents<'w> {
    pub(crate) fn new(world: &'w World) -> Self {
        Self { world }
    }

    /// Iterates the ids of entities that have lost component `C` so far in the current
    /// tick. Same semantics as [`World::removed`](World::removed); reads from `pending`.
    ///
    /// # Panics
    /// Panics if `C` was not registered via [`World::track`](World::track).
    pub fn removed<C: Component>(&self) -> impl Iterator<Item = EntityId> + '_ {
        let type_id = TypeId::of::<C>();
        assert_tracked::<C>(&self.world.tracked);
        self.world
            .change_log
            .pending
            .per_component
            .get(&type_id)
            .into_iter()
            .flat_map(|e| e.removed.iter().copied())
    }

    /// Iterates the ids of entities despawned so far in the current tick via a `Despawn`
    /// proposal. Same semantics as [`World::despawned`](World::despawned); reads from
    /// `pending`.
    pub fn despawned(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.world.change_log.pending.despawned.iter().copied()
    }

    /// Iterates the ids of entities spawned so far in the current tick via a `Spawn`
    /// proposal. Same semantics as [`World::spawned`](World::spawned); reads from
    /// `pending`.
    pub fn spawned(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.world.change_log.pending.spawned.iter().copied()
    }
}
