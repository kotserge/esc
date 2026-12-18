//! Systems - read-only logic that inspects the world and proposes changes.
//!
//! Any `Fn(&World) -> Proposals + Send + Sync` is a `System`. `SystemExt::when` gates a
//! system on a predicate; the gated `Conditional` is itself a system, so gates nest.
//! Systems that need `&mut R` resources register through `Phase::with_mut_system`
//! (`erased.rs`).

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

/// Extension methods for composing [`System`]s.
pub trait SystemExt: System + Sized {
    /// Wraps this system in a predicate gate: the wrapped system runs only when
    /// `predicate(world)` returns `true`. When the predicate returns `false`, the
    /// system's body is not called and an empty [`Proposals`] is contributed to the
    /// phase.
    ///
    /// Predicates compose: `system.when(p1).when(p2)` runs the body only if both
    /// predicates pass. The outer predicate is evaluated first.
    ///
    /// ```
    /// use esc::prelude::*;
    ///
    /// struct Paused;
    ///
    /// fn physics(_w: &World) -> Proposals {
    ///     Proposals::new()
    /// }
    ///
    /// let _ = Phase::new("tick")
    ///     .with_default_strategy(DefaultStrategy::LastWriteWins)
    ///     .with_system(physics.when(|w| w.resource::<Paused>().is_none()));
    /// ```
    fn when<P>(self, predicate: P) -> Conditional<Self, P>
    where
        P: Fn(&World) -> bool + Send + Sync,
    {
        Conditional {
            system: self,
            predicate,
        }
    }
}

impl<S: System + Sized> SystemExt for S {}

/// A [`System`] wrapped in a `Fn(&World) -> bool` predicate. The wrapped system's body
/// runs only when the predicate returns `true`; otherwise the wrapper contributes an
/// empty [`Proposals`].
///
/// Built via [`SystemExt::when`]; not constructed directly.
pub struct Conditional<S, P> {
    system: S,
    predicate: P,
}

impl<S, P> System for Conditional<S, P>
where
    S: System,
    P: Fn(&World) -> bool + Send + Sync,
{
    fn run(&self, world: &World) -> Proposals {
        if (self.predicate)(world) {
            self.system.run(world)
        } else {
            Proposals::new()
        }
    }
}
