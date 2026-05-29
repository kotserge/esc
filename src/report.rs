//! Per-phase and per-step instrumentation reports handed back by
//! [`Phase::step`](crate::Phase::step) and [`Schedule::step`](crate::Schedule::step).
//!
//! Reports are a pure read channel: producing them never alters what a step does.

use std::time::Duration;

/// Per-phase counts plus the wall-clock time the phase took.
///
/// Returned by [`Phase::step`](crate::Phase::step) with `elapsed` zero — a phase
/// does not time itself; [`Schedule::step`](crate::Schedule::step) measures and
/// stamps the real duration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PhaseReport {
    elapsed: Duration,
    proposals: usize,
    spawns: usize,
    despawns: usize,
    groups: usize,
}

impl PhaseReport {
    /// Builds a counts-only report (`elapsed` defaults to zero; the schedule
    /// stamps it). Used by `Phase::step`.
    pub(crate) fn counts(proposals: usize, spawns: usize, despawns: usize, groups: usize) -> Self {
        Self {
            elapsed: Duration::ZERO,
            proposals,
            spawns,
            despawns,
            groups,
        }
    }

    /// Wall-clock time this phase took.
    ///
    /// Zero for a report obtained by calling [`Phase::step`](crate::Phase::step)
    /// directly — only [`Schedule::step`](crate::Schedule::step) measures and
    /// stamps the duration.
    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }

    /// Total proposals this phase collected from its systems — every `Set`,
    /// `Remove`, `Spawn`, and `Despawn`, counted before any are dropped for
    /// targeting a despawned or missing entity.
    pub fn proposals(&self) -> usize {
        self.proposals
    }

    /// Entities spawned by `Spawn` proposals this phase.
    pub fn spawns(&self) -> usize {
        self.spawns
    }

    /// Distinct entities despawned by `Despawn` proposals this phase.
    pub fn despawns(&self) -> usize {
        self.despawns
    }

    /// `(component, entity)` reduction groups actually reduced this phase, after
    /// proposals targeting despawned or missing entities are dropped.
    pub fn groups(&self) -> usize {
        self.groups
    }
}
