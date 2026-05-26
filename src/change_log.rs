//! Per-tick lifecycle events for tracked component types.
//!
//! The [`World`](crate::World) keeps a [`ChangeLog`] with two [`ChangeLogBuffer`]s:
//! `published` (visible via the bare `World::removed` / `Query::changed` etc. reads) and
//! `pending` (being built during the current tick; visible via `World::pending()` /
//! `Query::pending()` reads). [`World::flush_events`](crate::World::flush_events) swaps
//! them and clears the new `pending` in place.

use crate::entity::EntityId;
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
