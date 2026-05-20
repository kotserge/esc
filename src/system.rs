//! Systems — read-only logic that inspects the world and proposes changes.

use crate::{proposal::Proposal, world::World};

/// Read-only logic run by a [`Schedule`](crate::Schedule).
///
/// A system inspects the [`World`] and returns [`Proposal`]s; it never mutates the world
/// itself. Blanket-implemented for any `Fn(&World) -> Vec<Proposal>`, so a plain function
/// works as a system.
pub trait System: Send + Sync {
    /// Inspects `world` and returns the changes this system proposes.
    fn run(&self, world: &World) -> Vec<Proposal>;
}

impl<F> System for F
where
    F: Fn(&World) -> Vec<Proposal> + Send + Sync,
{
    fn run(&self, world: &World) -> Vec<Proposal> {
        self(world)
    }
}
