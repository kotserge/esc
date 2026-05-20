//! Entity identifiers.

/// An opaque handle to an entity.
///
/// Returned by [`World::spawn`](crate::World::spawn). It is cheap to copy and compare;
/// the inner value carries no meaning beyond identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntityId(pub(crate) u64);
