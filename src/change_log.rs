//! Per-tick lifecycle events for tracked component types.
//!
//! The [`World`](crate::World) keeps a [`ChangeLog`] with two [`ChangeLogBuffer`]s:
//! `published` (visible via the bare `World::removed` / `Query::changed` etc. reads) and
//! `pending` (being built during the current tick; visible via `World::pending()` /
//! `Query::pending()` reads). [`World::flush_events`](crate::World::flush_events) swaps
//! them and clears the new `pending` in place.

use crate::component::Component;
use crate::entity::EntityId;
use crate::world::{World, require_tracked_id};
use std::collections::HashSet;

/// Per-type lifecycle event sets for one component type.
///
/// `added` and `changed` are disjoint by construction over the whole tick window, across
/// phases: the apply step writes to one or the other based on the pre-apply presence of
/// the component, and re-sets later in the same tick keep the entity in its original set
/// (see `World::record_set_event_by_id`). `removed` may overlap either — an entity that
/// transiently lost the component within the tick stays visible to `removed` readers.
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
///
/// `per_component` is indexed by `ComponentId` (feature 10, step 3): slot `id` holds
/// the events for the component with that id. Both buffers grow a slot whenever a
/// component is registered (see [`ChangeLog::register_component`]), so the index space
/// matches the world's columns exactly.
#[derive(Default)]
pub(crate) struct ChangeLogBuffer {
    pub spawned: HashSet<EntityId>,
    pub despawned: HashSet<EntityId>,
    pub per_component: Vec<ComponentEvents>,
}

impl ChangeLogBuffer {
    pub(crate) fn clear(&mut self) {
        self.spawned.clear();
        self.despawned.clear();
        for events in &mut self.per_component {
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

    /// Adds a per-component event slot to both buffers, keeping `per_component`
    /// indexed by `ComponentId` in lockstep with the world's columns. Called by
    /// [`World::register`](crate::World::register) when it mints a new id.
    pub(crate) fn register_component(&mut self) {
        self.published
            .per_component
            .push(ComponentEvents::default());
        self.pending.per_component.push(ComponentEvents::default());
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
        let id = require_tracked_id::<C>(self.world);
        self.world.change_log.pending.per_component[id.index()]
            .removed
            .iter()
            .copied()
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
