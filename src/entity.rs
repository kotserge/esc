//! Entity identifiers.

use std::fmt;

/// An opaque handle to an entity.
///
/// Returned by [`World::spawn`](crate::World::spawn). It is cheap to copy and compare;
/// the inner value carries no meaning beyond identity.
///
/// Internally the `u64` packs a recyclable `index` (low 32 bits) and a `generation`
/// (high 32 bits): [`World::despawn`](crate::World::despawn) frees the index and bumps
/// its generation, so a stale id held past despawn never aliases the entity that later
/// reuses the index. This layout is `pub(crate)` — the public token stays opaque.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntityId(pub(crate) u64);

impl EntityId {
    /// Packs an `(index, generation)` pair into the id.
    pub(crate) fn new(index: u32, generation: u32) -> Self {
        EntityId(((generation as u64) << 32) | index as u64)
    }

    /// The recyclable index (the sparse-set / `generations` key).
    pub(crate) fn index(self) -> u32 {
        self.0 as u32
    }

    /// The generation, bumped each time this index is recycled.
    pub(crate) fn generation(self) -> u32 {
        (self.0 >> 32) as u32
    }
}

impl fmt::Debug for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntityId")
            .field("index", &self.index())
            .field("generation", &self.generation())
            .finish()
    }
}
