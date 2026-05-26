//! The schedule — an ordered list of [`Phase`]s, each a full step cycle.

use crate::{phase::Phase, world::World};
use std::fmt;

/// An ordered list of [`Phase`]s. Calling [`Schedule::step`] runs each phase's
/// full proposal/reduce/apply cycle in turn against `world`; phase B sees the
/// fully-mutated world produced by phase A.
#[derive(Default)]
pub struct Schedule {
    phases: Vec<Phase>,
}

impl Schedule {
    /// Creates an empty schedule.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a phase. Phases run in registration order; the framework will not
    /// reorder them.
    #[must_use]
    pub fn with_phase(mut self, phase: Phase) -> Self {
        self.phases.push(phase);
        self
    }

    /// Runs every phase in turn against `world`.
    ///
    /// Each phase is a full step cycle: its systems run, their proposals are
    /// collected, then despawn-before-reduce-before-spawn is applied — before
    /// the next phase begins.
    ///
    /// Each call begins by publishing the lifecycle events accumulated during
    /// the previous tick (via [`World::flush_events`]) so that systems read a
    /// stable snapshot of "what changed last tick" through the bare lifecycle
    /// reads on [`World`] and [`Query`](crate::Query).
    ///
    /// # Panics
    /// Panics if any phase's reduce pass cannot resolve a proposal; see
    /// [`Phase::step`] for the exact condition.
    pub fn step(&self, world: &mut World) {
        world.flush_events();
        for phase in &self.phases {
            phase.step(world);
        }
    }
}

impl fmt::Debug for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Schedule")
            .field("phases", &self.phases)
            .finish()
    }
}
