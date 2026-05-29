# Feature - Plan: Schedule & phase instrumentation hooks

Four commits in order against this crate, plus a fifth that lands in the
`evolution-simulation` repo as the acceptance gate (out of this crate's commit
series). Each crate commit must end green under `cargo fmt --check`, `cargo clippy
--all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`,
and `cargo test`. Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/).

Decisions implemented: D1 (Shape B — `StepReport` + type-keyed metric producers),
D2 (register/measure on `Schedule`; add `Phase::name()`), D3 (timing + minimal
counts), D4 (Option A — `Phase::step` returns `PhaseReport`; duration stamped by
the schedule), D5 (single `instrumented` gate, `with_metric` implies it), D6
(many metrics, type-keyed, last-registration-wins), D9 (count independently in
the apply pass), D10 (aggregation stays consumer-side), D11 (naming).

**No existing test or bench changes are required.** Every in-crate `.step(...)`
call site is either a statement (return value dropped) or wrapped in
`catch_unwind(...)` followed by `.is_err()` — both source-compatible with the
return-type change from `()` to `PhaseReport` / `StepReport` (verified across
`tests/` and `benches/`).

---

## Step 1 — `Phase::step` returns `PhaseReport`; add `Phase::name()`

**Commit:** `feat: Phase::step returns PhaseReport and exposes Phase::name`

Introduces the per-phase report (counts only — the schedule stamps the duration in
step 2, per D4) and the name getter the schedule needs to label timings (D2).
`Schedule::step` still calls `phase.step(world)` as a statement and drops the
return; nothing else changes observably.

**New file: `src/report.rs`**

```rust
//! Per-phase and per-step instrumentation reports handed back by
//! [`Phase::step`](crate::Phase::step) and [`Schedule::step`](crate::Schedule::step).
//!
//! Reports are a pure read channel: producing them never alters what a step does.
//! A non-instrumented [`Schedule`](crate::Schedule) returns an empty
//! [`StepReport`] and pays no timing or allocation cost (see
//! [`Schedule::instrumented`](crate::Schedule::instrumented)).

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

    /// Wall-clock time this phase took. Zero for a report obtained by calling
    /// `Phase::step` directly — only `Schedule::step` measures and stamps it.
    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }

    /// Total proposals this phase collected from its systems (every `Set` /
    /// `Remove` / `Spawn` / `Despawn`, before despawn-driven dropping).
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

    /// `(component, entity)` reduction groups actually reduced this phase (after
    /// proposals targeting despawned or missing entities are dropped).
    pub fn groups(&self) -> usize {
        self.groups
    }
}
```

**`src/lib.rs`** — register the module and export the type (both the crate root and
the prelude, matching the existing pattern):

```rust
mod report;          // alongside the other `mod` lines
// ...
pub use crate::report::PhaseReport;          // crate-root re-exports
// ...
pub mod prelude {
    pub use crate::report::PhaseReport;      // prelude re-exports
    // ...
}
```

**`src/phase.rs`** — add the import and the getter, and change `step`:

```rust
use crate::report::PhaseReport;
```

```rust
/// The phase's name, as given to [`Phase::new`].
pub fn name(&self) -> &str {
    &self.name
}
```

Change `Phase::step`'s signature and thread the counts through:

- Signature: `pub fn step(&self, world: &mut World) -> PhaseReport`.
- Early return: `if self.entries.is_empty() { return PhaseReport::counts(0, 0, 0, 0); }`.
- Add `let mut proposals = 0usize;` before the `for batch in batches` loop and
  `proposals += 1;` inside the inner `for Proposal(kind) in batch` loop (one
  increment per collected proposal, all four kinds).
- Capture `let groups = by_component.len();` immediately after the
  `by_component.retain(...)` line and before `by_component` is consumed by the
  reduce dispatch (`run_reduce_parallel(by_component.into_iter()...)` /
  `by_component.into_iter()...`).
- Capture `let spawn_count = spawns.len();` immediately before the final
  `for bundle in spawns` apply loop (which moves `spawns`).
- `despawns` is never moved (only borrowed), so `despawns.len()` is available at
  the end.
- After the spawn-apply loop, return:
  `PhaseReport::counts(proposals, spawn_count, despawns.len(), groups)`.

Update the `Phase::step` doc comment: add a `# Reports` section noting it returns
a `PhaseReport` whose `elapsed()` is zero (the phase does not time itself; the
schedule stamps it) and whose counts reflect this step's apply pass.

**Zero-cost note (D5).** The count assembly is O(1) reads of existing locals
(`spawns.len()`, `despawns.len()`, `by_component.len()`) plus one increment per
proposal the loop already iterates — no allocation, no clock read. It runs
unconditionally so direct `Phase::step` callers get counts; the gated cost
(timing, the phases `Vec`, the metrics map, producer calls) is added only by the
schedule in step 2.

**Verification:**
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo test` — all clean.
- Existing suite passes unchanged: `Schedule::step`'s `phase.step(world);` drops
  the new return (not `#[must_use]`, so no warning); the two `catch_unwind`
  panic-propagation tests only check `.is_err()`.

---

## Step 2 — `Schedule::step` returns `StepReport`; `instrumented()` + `with_metric()`

**Commit:** `feat: Schedule::step returns StepReport with per-phase timing and registered metrics`

Lands the consumer-facing surface: the schedule measures per-phase + per-step
wall-clock, stamps the phase durations, runs registered metric producers against
the post-step world, and hands all of it back as a `StepReport`. Gated so a
non-instrumented schedule keeps today's code path and returns an empty report.

**`src/report.rs`** — add `StepReport`, the metric erasure, and `PhaseReport::set_elapsed`:

```rust
use crate::world::World;
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;
```

```rust
impl PhaseReport {
    /// Stamps the schedule-measured wall-clock onto a counts-only report.
    pub(crate) fn set_elapsed(&mut self, elapsed: Duration) {
        self.elapsed = elapsed;
    }
}
```

```rust
/// Telemetry handed back by [`Schedule::step`](crate::Schedule::step): per-step
/// wall-clock, per-phase [`PhaseReport`]s, and the values of every registered
/// metric. Empty when the schedule is not instrumented.
#[derive(Default)]
pub struct StepReport {
    total: Duration,
    phases: Vec<(String, PhaseReport)>,
    metrics: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl StepReport {
    pub(crate) fn new(
        total: Duration,
        phases: Vec<(String, PhaseReport)>,
        metrics: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
    ) -> Self {
        Self { total, phases, metrics }
    }

    /// Wall-clock time the whole step took (all phases plus the per-phase
    /// bracketing overhead). Zero for a non-instrumented schedule.
    pub fn total(&self) -> Duration {
        self.total
    }

    /// The report for the phase named `name`, or `None` if no such phase ran.
    pub fn phase(&self, name: &str) -> Option<&PhaseReport> {
        self.phases.iter().find(|(n, _)| n == name).map(|(_, r)| r)
    }

    /// Every phase report in registration order, paired with its phase name.
    pub fn phases(&self) -> impl Iterator<Item = (&str, &PhaseReport)> {
        self.phases.iter().map(|(n, r)| (n.as_str(), r))
    }

    /// The value produced this step by the metric of type `M`, or `None` if no
    /// such metric is registered. One metric per type (see
    /// [`Schedule::with_metric`](crate::Schedule::with_metric)).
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
        Self { producer, _marker: PhantomData }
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
```

**`src/lib.rs`** — add `StepReport` to the crate-root and prelude re-exports next
to `PhaseReport`.

**`src/schedule.rs`** — new imports, fields, builders, and the rewritten `step`:

```rust
use crate::report::{ErasedMetric, MetricFn, StepReport};
use crate::{phase::Phase, world::World};
use std::any::TypeId;
use std::sync::Arc;
use std::time::Instant;
use std::fmt;
```

```rust
#[derive(Default)]
pub struct Schedule {
    phases: Vec<Phase>,
    instrumented: bool,
    metrics: Vec<Arc<dyn ErasedMetric>>,
}
```

```rust
/// Turns on framework instrumentation: [`Schedule::step`] then measures per-phase
/// and per-step wall-clock and assembles per-phase counts into its [`StepReport`].
/// Off by default; a non-instrumented schedule returns an empty report and runs
/// the exact uninstrumented step path. Registering a metric via
/// [`with_metric`](Self::with_metric) implies this. Idempotent.
#[must_use]
pub fn instrumented(mut self) -> Self {
    self.instrumented = true;
    self
}

/// Registers a metric producer. Each step, `producer` runs once against the
/// fully-applied world at the step boundary and its return value is stored in the
/// [`StepReport`], read back with [`StepReport::metric::<M>()`](StepReport::metric).
///
/// Metrics are keyed by their return type `M`: registering a second producer for
/// the same `M` replaces the first (last registration wins). Two metrics that
/// would share a type need distinct newtypes (the same discipline `Resource`
/// imposes). Producers receive `&World` only and must not depend on one another.
/// Registering any metric implies [`instrumented`](Self::instrumented).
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
```

Rewrite `step` (replacing the current body) — gated fast path first:

```rust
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
```

Extend the existing `Debug for Schedule` to surface the new state:

```rust
f.debug_struct("Schedule")
    .field("phases", &self.phases)
    .field("instrumented", &self.instrumented)
    .field("metrics", &self.metrics.len())
    .finish()
```

Update the `Schedule::step` doc comment: it now returns a `StepReport`; document
the gated fast path (empty report, no clock reads / allocation when not
instrumented), that metric producers run once at the step boundary on the
fully-applied, unlocked world (D7), and the type-keying discipline.

**Verification:**
- All four gates clean.
- Existing suite passes: statement-style `.step(...)` calls drop the report; the
  three `catch_unwind(|| ...step...)` tests only inspect `.is_err()`. Benches
  (`b.iter(|| schedule.step(&mut world))`) accept any return type.

---

## Step 3 — Tests

**Commit:** `test: cover schedule instrumentation timing, counts, and metrics`

**New file: `tests/it-schedule-instrumentation.rs`** covering D12 (2–10). Sketch of
the load-bearing cases; fixtures use a local `Position`/`Tag` component and the
public `Proposal` constructors.

```rust
use esc::prelude::*;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Debug)]
struct Position(i32, i32);
#[derive(Clone, Copy)]
struct Tag;

// `Position` resolves via the phase's default strategy below — no custom reducer
// needed for these tests.

// D12.2 — cold path is inert: no instrumentation ⇒ empty report.
#[test]
fn uninstrumented_schedule_returns_empty_report() {
    let mut world = World::new();
    let report = Schedule::new()
        .with_phase(Phase::new("p").with_default_strategy(DefaultStrategy::LastWriteWins))
        .step(&mut world);
    assert_eq!(report.total(), Duration::ZERO);
    assert_eq!(report.phases().count(), 0);
    assert!(report.metric::<Position>().is_none());
}

// D12.3 — per-phase timing attributed by name, in registration order.
#[test]
fn instrumented_schedule_reports_phases_by_name() {
    let mut world = World::new();
    let report = Schedule::new()
        .instrumented()
        .with_phase(Phase::new("a").with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(|_w: &World| Proposals::new()))
        .with_phase(Phase::new("b").with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(|_w: &World| Proposals::new()))
        .step(&mut world);
    assert!(report.phase("a").is_some());
    assert!(report.phase("b").is_some());
    assert!(report.phase("missing").is_none());
    let names: Vec<&str> = report.phases().map(|(n, _)| n).collect();
    assert_eq!(names, ["a", "b"]);
}

// D12.4 — counts reflect the apply pass, including despawn-driven group drop.
#[test]
fn phase_report_counts_match_apply_pass() {
    let mut world = World::new();
    let e1 = world.spawn(ComponentBundle::new().with(Tag));
    let e2 = world.spawn(ComponentBundle::new().with(Tag));

    let set_both = move |_w: &World| {
        Proposals::from_iter([
            Proposal::set(e1, Position(1, 1)),
            Proposal::set(e2, Position(2, 2)),
        ])
    };
    let spawn_and_despawn = move |_w: &World| {
        Proposals::from_iter([
            Proposal::spawn(ComponentBundle::new().with(Tag)),
            Proposal::despawn(e2),
        ])
    };

    let report = Schedule::new()
        .instrumented()
        .with_phase(
            Phase::new("counts")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(set_both)
                .with_system(spawn_and_despawn),
        )
        .step(&mut world);

    let p = report.phase("counts").expect("phase ran");
    assert_eq!(p.proposals(), 4); // 2 sets + 1 spawn + 1 despawn
    assert_eq!(p.spawns(), 1);
    assert_eq!(p.despawns(), 1);
    assert_eq!(p.groups(), 1); // e2's Position group dropped (despawned); e1 remains
}

// D12.5 — derived metric round-trips by type; two newtypes coexist.
#[test]
fn metrics_round_trip_by_type() {
    struct TagCount(usize);
    struct Doubled(usize);
    let mut world = World::new();
    world.spawn(ComponentBundle::new().with(Tag));
    world.spawn(ComponentBundle::new().with(Tag));

    let report = Schedule::new()
        .with_metric(|w: &World| TagCount(w.query().with::<Tag>().into_iter().count()))
        .with_metric(|w: &World| Doubled(w.query().with::<Tag>().into_iter().count() * 2))
        .step(&mut world);

    assert_eq!(report.metric::<TagCount>().map(|m| m.0), Some(2));
    assert_eq!(report.metric::<Doubled>().map(|m| m.0), Some(4));
}

// D12.6 — duplicate-type metric: last registration wins (D6).
#[test]
fn duplicate_metric_type_last_wins() {
    struct Count(usize);
    let mut world = World::new();
    let report = Schedule::new()
        .with_metric(|_w: &World| Count(1))
        .with_metric(|_w: &World| Count(2))
        .step(&mut world);
    assert_eq!(report.metric::<Count>().map(|m| m.0), Some(2));
}

// D12.7 — with_metric implies instrumentation: timing populated without instrumented().
#[test]
fn with_metric_implies_instrumented() {
    struct Count(usize);
    let mut world = World::new();
    let report = Schedule::new()
        .with_phase(Phase::new("only").with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(|_w: &World| Proposals::new()))
        .with_metric(|_w: &World| Count(0))
        .step(&mut world);
    assert!(report.phase("only").is_some(), "timing must be populated");
}
```

Remaining cases described in-file as additional `#[test]`s:

- **D12.8** — a mut-system in the last phase writes a resource; a metric reads
  that resource and observes the post-step value (proves D7: producer sees the
  applied, unlocked world; no lock panic).
- **D12.9** — build the same schedule twice, once with a `.parallel()` /
  `.parallel_reduce()` phase; assert the `PhaseReport` counts and every
  `metric::<M>()` value are identical across modes (timing values are not
  compared).
- **D12.10** — call `Phase::new("p").with_system(...).step(&mut world)` directly;
  assert the returned `PhaseReport.elapsed()` is `Duration::ZERO` (the documented
  direct-call quirk) and its counts match the proposals emitted.

**Verification:** all four gates clean; new file passes; existing suite unchanged.

---

## Step 4 — Doc pass

**Commit:** `docs: document the schedule instrumentation surface`

Tighten and cross-link the docs added inline in steps 1–2 so the feature reads as
one surface under `RUSTDOCFLAGS="-D warnings"`:

- **`src/report.rs` module doc** — the two-kinds-of-telemetry framing
  (framework-measured vs consumer-derived), the read-channel contract, and the
  zero-cost-when-absent guarantee.
- **`StepReport` / `PhaseReport`** — a short runnable doc example showing
  `Schedule::new().instrumented().with_metric(...)`, `let report = schedule.step(...)`,
  and reading `report.phase("...")` + `report.metric::<M>()`. The example doubles
  as a doctest (keeps the gate honest).
- **`Schedule::instrumented` / `with_metric`** — cross-reference each other and
  `StepReport`; state the type-keying / one-metric-per-type discipline and the
  "producers must not depend on each other / run in registration order" contract.
- **`Phase::step` / `Phase::name`** — the `elapsed()`-is-zero-on-direct-call note
  and the count definitions.
- **CLAUDE.md `schedule.rs` / `phase.rs` bullets** — extend the module-layout
  descriptions to mention the report return types and the `instrumented()` /
  `with_metric` registration, so the architecture notes stay current.

**Verification:** all four gates clean; the doctest in the report types compiles
and runs under `cargo test`.

---

## Step 5 — `evolution-simulation` migration (acceptance gate, separate repo)

**Not a commit in this crate.** Lands in `../evolution-simulation` once steps 1–4
are published. This is the proof the feature closed the smell (D13).

- Replace `phases: Vec<(&'static str, Phase)>` on `Game` with `schedule: Schedule`,
  built `Schedule::new().instrumented().with_phase(sense)....with_phase(spawn)`
  with the existing reducers/strategies unchanged.
- Register the two derived metrics, deleting the post-step ad-hoc reads in
  `Game::step`:
  ```rust
  struct MicrobeCount(usize);
  struct FoodCount(usize);
  // ...
  .with_metric(|w: &World| MicrobeCount(w.query().with::<Microbe>().into_iter().count()))
  .with_metric(|w: &World| FoodCount(w.resource::<FoodGrid>().map_or(0, |g| g.populated_count())))
  ```
- `Game::step` becomes `let report = self.schedule.step(&mut self.world);` feeding
  `report` to a reworked `StepStats`.
- `StepStats::record(&mut self, report: &StepReport) -> bool` folds `report.total()`
  and `report.phases()` durations; `report_and_reset` reads phase names + the
  `MicrobeCount` / `FoodCount` metrics straight off the most recent report (or the
  windowed accumulation), then `eprintln!`s as today.
- Delete the hand-rolled `Instant::now()` phase loop and the `flush_events` call
  (the schedule owns it again).

**Acceptance:** `evolution-simulation` builds and runs with no `Vec<(&str, Phase)>`,
no manual phase-timing loop, and the same per-`REPORT_INTERVAL` stderr report.

---

## Cross-cutting verification (every crate step)

After each commit:

```bash
cargo fmt --check && \
cargo clippy --all-targets -- -D warnings && \
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps && \
cargo test
```

Step ordering matters: `PhaseReport` and `Phase::name()` (step 1) must exist
before the schedule stamps durations and assembles the `StepReport` (step 2);
tests (step 3) exercise the full surface; the doc pass (step 4) closes the gate
set. Fix any failing gate in place before committing.

## Out of scope (reaffirmed)

- **Stateful observer trait / `on_phase_*` / `on_step_*` callbacks** (Shape A,
  rejected in D1).
- **Framework-owned windowed aggregation** (`REPORT_INTERVAL`, percentages,
  sinks) — stays consumer-side (D10); revisit as a `ReportWindow` helper only on a
  second concrete consumer.
- **Per-phase metric producers / `Phase`-level observers** — step-boundary
  producers only (D2).
- **Per-system timing under `parallel()`** — meaningless when systems overlap (D8).
- **Timing-aware producer signature** (`Fn(&World, &StepReport) -> M`) — add only
  if a consumer needs framework timing as a metric input (D1).
