//! Per-phase and per-step instrumentation reports handed back by
//! [`Phase::step`](crate::Phase::step) and [`Schedule::step`](crate::Schedule::step).
//!
//! Two kinds of telemetry flow through one surface: **framework-measured** —
//! per-phase and per-step wall-clock plus the apply-pass counts each phase
//! computes — and **consumer-derived** — values a registered producer computes
//! from the world (see [`Schedule::with_metric`](crate::Schedule::with_metric)).
//!
//! Reports are a pure read channel: producing them never alters what a step does.
//! A non-instrumented [`Schedule`](crate::Schedule) returns an empty
//! [`StepReport`] and pays no timing or allocation cost (see
//! [`Schedule::instrumented`](crate::Schedule::instrumented)).

use crate::world::World;
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;
use std::time::Duration;

/// Per-phase counts plus the wall-clock time the phase took.
///
/// Returned by [`Phase::step`](crate::Phase::step) (with `elapsed` zero — a phase
/// does not time itself) and nested inside [`StepReport`] by
/// [`Schedule::step`](crate::Schedule::step), which stamps the real `elapsed`.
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

    /// Stamps the schedule-measured wall-clock onto a counts-only report.
    pub(crate) fn set_elapsed(&mut self, elapsed: Duration) {
        self.elapsed = elapsed;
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

/// Telemetry handed back by [`Schedule::step`](crate::Schedule::step): per-step
/// wall-clock, per-phase [`PhaseReport`]s, and the values of every registered
/// metric. Empty when the schedule is not
/// [instrumented](crate::Schedule::instrumented).
///
/// # Example
///
/// ```
/// use esc::prelude::*;
///
/// struct Alive(usize);
/// #[derive(Clone, Copy)]
/// struct Cell;
///
/// let mut world = World::new();
/// world.register::<Cell>();
/// world.spawn(ComponentBundle::new().with(Cell));
/// world.spawn(ComponentBundle::new().with(Cell));
///
/// let schedule = Schedule::new()
///     .instrumented()
///     .with_phase(
///         Phase::new("tick")
///             .with_default_strategy(DefaultStrategy::LastWriteWins)
///             .with_system(|_w: &World| Proposals::new()),
///     )
///     .with_metric(|w: &World| Alive(w.query().with::<Cell>().into_iter().count()));
///
/// let report = schedule.step(&mut world);
/// assert!(report.phase("tick").is_some());
/// assert_eq!(report.metric::<Alive>().map(|a| a.0), Some(2));
/// ```
#[derive(Default)]
pub struct StepReport {
    total: Duration,
    phases: Vec<(String, PhaseReport)>,
    metrics: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl StepReport {
    /// Assembles a populated report. Used by `Schedule::step` on the instrumented
    /// path; the cold path returns [`StepReport::default`] instead.
    pub(crate) fn new(
        total: Duration,
        phases: Vec<(String, PhaseReport)>,
        metrics: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
    ) -> Self {
        Self {
            total,
            phases,
            metrics,
        }
    }

    /// Wall-clock time the whole step took — every phase plus the per-phase
    /// bracketing overhead. Zero for a non-instrumented schedule.
    pub fn total(&self) -> Duration {
        self.total
    }

    /// The report for the phase named `name`, or `None` if no such phase ran this
    /// step. If several phases share the name, the first match (in registration
    /// order) wins — iterate [`phases`](Self::phases) to see every report.
    pub fn phase(&self, name: &str) -> Option<&PhaseReport> {
        self.phases.iter().find(|(n, _)| n == name).map(|(_, r)| r)
    }

    /// Every phase report in registration order, each paired with its phase name.
    pub fn phases(&self) -> impl Iterator<Item = (&str, &PhaseReport)> {
        self.phases.iter().map(|(n, r)| (n.as_str(), r))
    }

    /// The value produced this step by the metric of type `M`, or `None` if no
    /// such metric is registered. One metric per type — see
    /// [`Schedule::with_metric`](crate::Schedule::with_metric).
    pub fn metric<M: Any>(&self) -> Option<&M> {
        self.metrics
            .get(&TypeId::of::<M>())
            .and_then(|boxed| boxed.downcast_ref::<M>())
    }
}

impl fmt::Debug for StepReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StepReport")
            .field("total", &self.total)
            .field("phases", &self.phases)
            .field("metrics", &self.metrics.len())
            .finish()
    }
}

/// A registered metric producer with its concrete return type erased, mirroring
/// the `Erased*` pattern in `erased.rs`.
pub(crate) trait ErasedMetric: Send + Sync {
    /// The `TypeId` of the producer's return type — the key it occupies in a
    /// [`StepReport`].
    fn metric_type(&self) -> TypeId;
    /// Runs the producer against `world`, boxing its return value.
    fn compute(&self, world: &World) -> Box<dyn Any + Send + Sync>;
}

/// Wraps a typed `Fn(&World) -> M` producer as an [`ErasedMetric`].
pub(crate) struct MetricFn<M, F> {
    producer: F,
    _marker: PhantomData<fn() -> M>,
}

impl<M, F> MetricFn<M, F> {
    pub(crate) fn new(producer: F) -> Self {
        Self {
            producer,
            _marker: PhantomData,
        }
    }
}

impl<M, F> ErasedMetric for MetricFn<M, F>
where
    M: Send + Sync + 'static,
    F: Fn(&World) -> M + Send + Sync + 'static,
{
    fn metric_type(&self) -> TypeId {
        TypeId::of::<M>()
    }

    fn compute(&self, world: &World) -> Box<dyn Any + Send + Sync> {
        Box::new((self.producer)(world))
    }
}
