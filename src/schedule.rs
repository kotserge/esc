//! The schedule - an ordered list of [`Phase`]s, each a full step cycle.
//!
//! `Schedule::step` calls `World::flush_events` (the tick boundary), then runs the phases
//! in registration order. `instrumented` and `with_metric` opt into the timing and
//! metrics of `StepReport` (`report.rs`); otherwise the report is empty.

use crate::report::{ErasedMetric, MetricFn, StepReport};
use crate::{phase::Phase, world::World};
use std::any::TypeId;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

/// An ordered list of [`Phase`]s. Calling [`Schedule::step`] runs each phase's
/// full proposal/reduce/apply cycle in turn against `world`; phase B sees the
/// fully-mutated world produced by phase A.
///
/// Opt into telemetry with [`instrumented`](Schedule::instrumented) (per-phase
/// and per-step wall-clock plus apply-pass counts) and
/// [`with_metric`](Schedule::with_metric) (consumer-defined values computed from
/// the world); both surface through the [`StepReport`] that [`step`](Schedule::step)
/// returns. A schedule with neither runs the bare step path and returns an empty
/// report.
#[derive(Default)]
pub struct Schedule {
    phases: Vec<Phase>,
    instrumented: bool,
    metrics: Vec<Arc<dyn ErasedMetric>>,
}

impl Schedule {
    /// Creates an empty schedule.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a phase. Phases run in registration order; the framework will not
    /// reorder them.
    ///
    /// Phase names are not required to be unique - two phases may share one. Name
    /// lookups on the resulting report ([`StepReport::phase`](crate::StepReport::phase))
    /// return the **first** phase with the given name; give phases distinct names if
    /// per-phase telemetry must be distinguishable.
    #[must_use]
    pub fn with_phase(mut self, phase: Phase) -> Self {
        self.phases.push(phase);
        self
    }

    /// Turns on framework instrumentation. With it set, [`step`](Self::step)
    /// measures per-phase and per-step wall-clock and assembles the apply-pass
    /// counts each phase reports into the returned [`StepReport`].
    ///
    /// Off by default: a non-instrumented schedule runs the exact bare step path
    /// (no clock reads, no allocation) and returns an empty report. Registering a
    /// metric via [`with_metric`](Self::with_metric) implies this. Idempotent.
    #[must_use]
    pub fn instrumented(mut self) -> Self {
        self.instrumented = true;
        self
    }

    /// Registers a metric producer. Each [`step`](Self::step), `producer` runs
    /// once against the fully-applied world at the step boundary and its return
    /// value is stored in the [`StepReport`], read back with
    /// [`StepReport::metric::<M>()`](StepReport::metric).
    ///
    /// Metrics are keyed by their return type `M`: registering a second producer
    /// for the same `M` replaces the first (last registration wins). Two metrics
    /// that would share a type need distinct newtypes - the same discipline
    /// [`Resource`](crate::Resource) imposes. Producers receive `&World` only and
    /// must not depend on one another (they see the world, not each other's
    /// output). Registering any metric implies [`instrumented`](Self::instrumented).
    #[must_use]
    pub fn with_metric<M, F>(mut self, producer: F) -> Self
    where
        M: Send + Sync + 'static,
        F: Fn(&World) -> M + Send + Sync + 'static,
    {
        self.instrumented = true;
        let type_id = TypeId::of::<M>();
        self.metrics.retain(|m| m.metric_type() != type_id);
        self.metrics.push(Arc::new(MetricFn::<M, F>::new(producer)));
        self
    }

    /// Runs every phase in turn against `world`, returning a [`StepReport`].
    ///
    /// Each phase is a full step cycle: its systems run, their proposals are
    /// collected, then despawn-before-reduce-before-spawn is applied - before
    /// the next phase begins.
    ///
    /// Each call begins by publishing the lifecycle events accumulated during
    /// the previous tick (via [`World::flush_events`]) so that systems read a
    /// stable snapshot of "what changed last tick" through the bare lifecycle
    /// reads on [`World`] and [`Query`](crate::Query).
    ///
    /// # Instrumentation
    /// When the schedule is [`instrumented`](Self::instrumented) (set directly or
    /// implied by [`with_metric`](Self::with_metric)), this brackets each phase
    /// with [`Instant`] to stamp its [`PhaseReport::elapsed`](crate::PhaseReport::elapsed),
    /// times the whole step, then runs every registered metric producer once
    /// against the now fully-applied, unlocked world and stores its value in the
    /// returned report. Otherwise it takes the bare path - no clock reads, no
    /// allocation - and returns [`StepReport::default`] (empty).
    ///
    /// # Panics
    /// Panics if any phase's reduce pass cannot resolve a proposal; see
    /// [`Phase::step`] for the exact condition.
    pub fn step(&self, world: &mut World) -> StepReport {
        world.flush_events();

        if !self.instrumented {
            for phase in &self.phases {
                phase.step(world);
            }
            return StepReport::default();
        }

        let step_start = Instant::now();
        let mut phases = Vec::with_capacity(self.phases.len());
        for phase in &self.phases {
            let phase_start = Instant::now();
            let mut report = phase.step(world);
            report.set_elapsed(phase_start.elapsed());
            phases.push((phase.name().to_string(), report));
        }
        let total = step_start.elapsed();

        let mut metrics = HashMap::with_capacity(self.metrics.len());
        for metric in &self.metrics {
            metrics.insert(metric.metric_type(), metric.compute(world));
        }

        StepReport::new(total, phases, metrics)
    }
}

impl fmt::Debug for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Schedule")
            .field("phases", &self.phases)
            .field("instrumented", &self.instrumented)
            .field("metrics", &self.metrics.len())
            .finish()
    }
}
