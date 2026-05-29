# Feature 9 — Schedule & phase instrumentation hooks

## Use case

Time-stepped simulations built on this framework want telemetry about the work
the scheduler is doing: wall-clock time per phase and per step, and counts such
as proposals collected/applied, spawns, despawns, and reduction groups. This is
how you find the hot phase, watch a sim approach steady state, or alert when a
step blows past its time budget.

Today the framework offers no place to hang this, so consumers reimplement it
*outside* the framework — and in doing so abandon the idiomatic API. The
motivating example is `evolution-simulation`: to get per-phase timing it stopped
using `Schedule` entirely and hand-rolls the loop itself —

```rust
// evolution-simulation/src/game/mod.rs (paraphrased)
pub struct Game {
    world: World,
    phases: Vec<(&'static str, Phase)>, // instead of a Schedule
    stats: StepStats,                   // hand-rolled telemetry
}

fn step(&mut self) {
    let t0 = Instant::now();
    self.world.flush_events();
    for (_, phase) in &self.phases {
        let t = Instant::now();
        phase.step(&mut self.world);
        per_phase.push(t.elapsed());
    }
    // ...record into StepStats, periodically eprintln! a report
}
```

That's the smell: **needing instrumentation forced a user off `Schedule`**.
`StepStats` (running sample window, per-phase percentages, a `REPORT_INTERVAL`)
is generic enough that several sims will want the same thing. `traffic-simulation`
is staying on `Schedule` and will eventually want the same telemetry, at which
point we'd have two divergent hand-rolled copies.

## Goal

Let the framework own the measurement boundary so consumers keep calling
`Schedule::step` and *register* analytics, rather than reimplementing the step
loop to wedge timers in. Ideally `evolution-simulation` can then delete its
manual `Vec<(&str, Phase)>` loop and go back to a `Schedule`.

The activating request sharpens the goal beyond framework-owned timing: a
consumer must be able to **register a function whose return value is a type the
consumer defines** — e.g. `|world| -> usize { microbe count }` or a richer
struct — and have the framework run it at the step boundary and hand the value
back. So the feature spans two things: telemetry the framework alone can measure
(timing, and counts it computes internally), and *derived metrics the consumer
computes from `&World`* but currently has to splice in by hand outside
`Schedule`. Both should flow through the same idiomatic registration surface.

## Sketch / open design questions

- **Hook surface.** Register observers on `Schedule` (and maybe `Phase`), e.g.
  `Schedule::with_observer(obs)` / `Phase::with_observer(obs)`. The schedule
  already brackets each `phase.step` and the per-step `flush_events`, so it is the
  natural place to emit `on_phase_start/on_phase_end` and `on_step_start/on_step_end`.
- **Observer shape.** A trait —
  ```rust
  trait ScheduleObserver {
      fn on_phase(&mut self, name: &str, metrics: &PhaseMetrics) {}
      fn on_step(&mut self, metrics: &StepMetrics) {}
  }
  ```
  vs. closures. Stateful aggregation (running averages, a sample window like
  evolution's `REPORT_INTERVAL`, emit-every-N) implies `&mut self`, so a trait
  object (`Box<dyn ScheduleObserver>`) is the likelier fit. Multiple observers?
  If so, fixed registration order.
- **What metrics.** Minimum: wall-clock per phase + total per step. Stretch:
  proposal count collected/applied, spawn/despawn counts, reduction-group count —
  the schedule/phase already compute most of these internally during apply, so
  exposing them is cheap; timing is the only thing a consumer genuinely cannot
  reconstruct from outside.
- **Zero-cost when absent.** With no observer registered the path must not pay
  for `Instant::now()` calls or metric bookkeeping — gate behind `Option<observer>`
  / a fast path, not an always-on counter.
- **Relationship to existing facilities.** Some counts overlap with the
  change-log / lifecycle events (`spawned`/`despawned`/`removed`); decide whether
  metrics derive from those or are counted independently in the apply pass.
  Wall-clock timing has no overlap. See also `docs/idea/1-world-snapshot`.
- **Naming.** observer / instrumentation / metrics / analytics / probe.

## Promotion

Promoted from `idea/2-schedule-instrumentation/` because `evolution-simulation`
is now the concrete consumer that needs it: it has already abandoned `Schedule`
for a hand-rolled `Vec<(&str, Phase)>` loop purely to wedge in per-phase timers
and per-step metrics, and the activating request is to give it (and the
forthcoming `traffic-simulation`) an idiomatic registration surface instead. The
open design questions in *Sketch* above are resolved in `research.md`; the
implementation steps follow in `plan.md`. The success criterion is unchanged:
`evolution-simulation` deletes its manual loop, returns to `Schedule`, and
re-expresses `StepStats` on top of whatever this feature lands.
