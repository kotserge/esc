//! Systems — read-only logic that inspects the world and proposes changes.

use crate::{proposal::Proposals, world::World};

/// Read-only logic run by a [`Schedule`](crate::Schedule).
///
/// A system inspects the [`World`] and returns [`Proposals`]; it never mutates the world
/// itself. Blanket-implemented for any `Fn(&World) -> Proposals`, so a plain function
/// works as a system.
pub trait System: Send + Sync {
    /// Inspects `world` and returns the changes this system proposes.
    fn run(&self, world: &World) -> Proposals;
}

impl<F> System for F
where
    F: Fn(&World) -> Proposals + Send + Sync,
{
    fn run(&self, world: &World) -> Proposals {
        self(world)
    }
}
