# Feature - Research: Schedule & phase instrumentation hooks

## Goal

Let a consumer keep calling `Schedule::step` and *register* the telemetry it
wants, instead of abandoning `Schedule` to hand-roll a timed phase loop. Two
kinds of telemetry, through one registration surface:

1. **Framework-measured** — per-phase and per-step wall-clock time, plus the
   proposal/spawn/despawn/group counts `Phase::step` already computes internally.
   A consumer *cannot* reconstruct timing from outside without bracketing each
   `phase.step` itself — which is exactly what forces the move off `Schedule`.
2. **Consumer-derived** — a function the consumer registers, returning a value of
   a type the consumer defines (e.g. `|world| -> usize { microbe count }`), run
   by the framework at the step boundary and handed back.

Success criterion (from `description.md`): `evolution-simulation` deletes its
`Vec<(&str, Phase)>` loop, returns to `Schedule`, and re-expresses `StepStats` on
top of whatever this lands.

## What the consumer does today — the irreducible vs the incidental

`evolution-simulation/src/game/mod.rs` (`Game::step`) and `game/stats.rs`
(`StepStats`) between them do four things. Separating them is the whole design:

| What | Who can measure it | Notes |
| --- | --- | --- |
| Per-phase wall-clock (`t.elapsed()` around each `phase.step`) | **Framework only** | The reason `Schedule` was abandoned. |
| Per-step total wall-clock | Framework (or consumer wrapping `step`) | Consumer *could* time `step` itself, but the framework already brackets it. |
| `microbes = world.query().with::<Microbe>().count()`, `food = grid.populated_count()` | **Consumer** | Pure `&World` / `&Resource` reads. Doable today *after* `step`; the ask is to register them so they live in the same place as timing. |
| Windowed aggregation: sum over `REPORT_INTERVAL=10` steps, average, per-phase %, `eprintln!` | Consumer (policy) | Format, cadence, and destination are all consumer choices. No HUD — purely diagnostic to stderr. |

The split that falls out: **the framework measures what only it can see and
hands back a per-step report; the consumer registers derived metrics that ride
in that same report; aggregation/formatting stays consumer-side** (D10).

## The contract — what stays the same

- Read-only system / proposal / reducer pipeline unchanged. `Phase::step`'s
  collect → drop → reduce → apply ordering unchanged.
- `Schedule::step(&self, &mut World)` stays `&self`. Instrumentation must not
  force `&mut self` on the schedule or interior mutability over its config
  (this rules out stateful `FnMut` observers owned by the schedule — see D1).
- Instrumentation is a **read channel**: observing the step never alters what the
  step does. Registered functions get `&World`; they cannot mutate or emit
  proposals.
- A schedule with nothing registered runs *exactly* the current code path — no
  `Instant::now`, no allocation, no counting (D5).
- No new production dependency. Timing is `std::time::Instant`; counts are
  `usize`; the report is plain std containers.

## Constraints that drive the decisions

1. **Minimum public surface.** Prefer a couple of `with_*` builders + one return
   type over a new trait + callback protocol. No `on_phase_start` /
   `on_phase_end` / `on_step_start` / `on_step_end` lifecycle unless a decision
   forces it.
2. **Consumer pays for what it asks.** Zero registered ⇒ zero overhead. One
   timing flag ⇒ `n+1` `Instant::now` calls per step. One metric ⇒ one closure
   call + one boxed value per step.
3. **`&World` is `Sync`, the report is built serially.** All measurement happens
   in `Schedule::step`'s serial driver, around/after each `phase.step`. No
   interaction with `parallel()` / `parallel_reduce()` internals (D8).
4. **The data already exists.** Per-phase timing needs a bracket the schedule can
   add in two lines; the counts are local variables in `Phase::step` today
   (`batches`, `spawns`, `despawns`, `by_component`) that are simply dropped.

## Open decisions

### D1 — What you register, and how its output comes back (the crux)

The activating phrase is *"register a function whose return value is a type the
consumer defines."* Three concrete shapes:

**Shape A — Stateful observer trait (the `description.md` sketch).**

```rust
trait ScheduleObserver {
    fn on_phase(&mut self, name: &str, metrics: &PhaseMetrics) {}
    fn on_step(&mut self, world: &World, metrics: &StepMetrics) {}
}
// Schedule::with_observer(Box<dyn ScheduleObserver>)
```

The observer owns its state (sample window, report interval) and does its own
output. The "return value" lives inside the observer; the consumer reads it back
through shared ownership (`Rc<RefCell<_>>` / `Arc<Mutex<_>>`) or a handle the
schedule hands out. **Cost:** `&mut self` callbacks force either
`Schedule::step(&mut self)` or interior mutability over the observer list, and
the get-the-value-back story is awkward (who owns the observer?). It does not
literally "return a value" — it hides one behind a callback. It is the heaviest
surface (new trait, four optional methods, ownership protocol).

**Shape B — Framework `StepReport` + type-keyed derived-metric producers
(recommended).**

```rust
// registration:
struct MicrobeCount(usize);
struct FoodCount(usize);

let schedule = Schedule::new()
    .instrumented()                    // turn on framework timing + counts
    .with_phase(sense).with_phase(act) // ... phases as today
    .with_metric(|w: &World| MicrobeCount(w.query().with::<Microbe>().into_iter().count()))
    .with_metric(|w: &World| FoodCount(w.resource::<FoodGrid>().map_or(0, |g| g.populated_count())));

// step hands the report back:
let report: StepReport = schedule.step(&mut world);
report.total();                      // Duration
report.phase("act");                 // Option<Duration>
report.metric::<MicrobeCount>();     // Option<&MicrobeCount>
```

`Schedule::step` returns a `StepReport`. The framework fills its timing and
counts; each registered producer `Fn(&World) -> M` runs once at step end and its
value is stored type-keyed (downcast on read, exactly like `world.resource::<R>()`).
This **literally matches the ask** (a registered function returning a
consumer-defined type), keeps `step(&self)`, needs no new trait, and the
get-the-value-back story is just the return value. Aggregation is layered on top:
the consumer feeds each `StepReport` into its own `StepStats` (D10).

- *Heterogeneous returns:* type-keyed means one metric per type. Two `usize`
  metrics need newtype wrappers (`MicrobeCount`, `FoodCount`) — the same
  discipline `Resource` already imposes, and idiomatic Rust. The alternative is
  name-keying (`with_metric("microbes", f)` + `report.metric::<usize>("microbes")`),
  which allows dup types but reintroduces stringly-typed lookup. **Recommend
  type-keyed** for consistency with resources; note name-keying as the fallback.
- *Does a producer need the timing as input?* Mostly no — derived metrics are
  `&World` reads. For the occasional "ms per microbe" the producer signature
  becomes `Fn(&World, &StepReport) -> M` reading the already-filled timing.
  **Recommend `Fn(&World) -> M`** for the first cut (simplest, covers the
  consumer); add the timing-aware overload only if asked.

**Shape C — Metrics written into a resource.** Producers write into a
`world.resource_mut::<MyMetrics>()`-style sink so the consumer reads
`world.resource::<MyMetrics>()` after `step`. Idiomatic to the resource store but
needs a mutate-resource-outside-systems path and muddies "instrumentation is a
read channel." Rejected: more machinery than B for the same outcome.

**Recommendation: Shape B.** It is the smallest surface that satisfies the literal
ask, keeps `Schedule::step(&self)`, and eliminates the callback-ordering protocol
that Shape A drags in (no `on_phase_*` / `on_step_*`; the framework brackets
phases internally and the consumer reads the finished report). Shape A is
recorded as the considered alternative; its only real advantage — framework-owned
windowed aggregation — is handled consumer-side under D10.

> Note: Option B looks good

### D2 — Registration & measurement surface: `Schedule` vs `Phase`

Timing is inherently *per-phase plus per-step*, and the schedule is what brackets
the phases and owns the step boundary (it already calls `flush_events` then loops
`phase.step`). So measurement lives in `Schedule::step`, and registration
(`instrumented()`, `with_metric`) lives on `Schedule`. A `Phase::with_observer`
hook (per-phase consumer callbacks) is not needed for the motivating consumer —
its only per-phase interest is timing, which the schedule attributes by name.

One small enabler: the schedule must label each phase's duration. `Phase.name` is
private with **no public getter** (confirmed in `src/phase.rs`). Add
`Phase::name(&self) -> &str` (a trivial, obviously-closed read) so the report can
key timings by phase name; otherwise timings key by index, which is worse for the
`eprintln!` report.

**Recommendation: register and measure on `Schedule`; add `Phase::name()`.** No
`Phase`-level observer surface in v1.

> Note: ok

### D3 — Framework-measured metrics: timing only, or also counts?

Timing is irreducible. The counts (`proposals collected`, `spawns`, `despawns`,
`reduction groups`, and `components applied`) are already sitting in `Phase::step`
local variables and thrown away. Exposing them is nearly free *if* `Phase::step`
returns them (D4).

- **Timing only** is the minimum that unblocks the consumer (its report shows
  per-phase ms + %, which is pure timing).
- **Timing + counts** adds "is this phase doing more work than I think" without a
  second feature. The counts are the cheap half of the idea-doc's stretch list.

**Recommendation: ship timing + a minimal count set** (`proposals`, `spawns`,
`despawns`, `groups`) since the data is already computed; defer nothing that's
this cheap. If the user prefers a tighter first cut, drop counts to a follow-up
and ship timing alone — the public shape (`PhaseReport`) is forward-compatible
either way.

> Note: recommendation is fine

### D4 — How counts leave `Phase::step` (public signature question)

`Phase::step` is public (`pub fn step(&self, world: &mut World)`) and returns
`()`. To surface counts it must return them. Options:

- **A — change the return type** to `PhaseReport` (`{ proposals, spawns, despawns,
  groups }`). Source-compatible for existing statement-style callers
  (`phase.step(&mut world);` still compiles); only `#[must_use]` would warn, so
  don't mark it. Cleanest.
- **B — add `Phase::step_instrumented(&self, &mut World) -> PhaseReport`** and
  leave `step` returning `()`. Avoids touching the existing signature at the cost
  of a parallel method and a duplicated body (or `step` delegating to it and
  discarding). More surface, more drift risk.
- **C — out-parameter** (`step(&mut self, world, &mut Option<PhaseReport>)`).
  Ugly; rejected.

**Recommendation: A** — `Phase::step` returns `PhaseReport`. The schedule reads it
when instrumented and ignores it otherwise; direct callers ignore it as today. If
D3 ships timing-only, `PhaseReport` is empty/zero-cost and still returned, leaving
room for counts later without another signature change.

**Duration is stamped by the schedule, not measured inside `Phase::step`.**
`Phase::step` returns *counts only*; it does not call `Instant::now` (so a direct
`phase.step` caller pays nothing and there's no flag to thread into `Phase`). The
schedule brackets the call (`let t = Instant::now(); let counts = phase.step(...);
let elapsed = t.elapsed();`) and folds `(name, elapsed, counts)` into the
`StepReport`. The public per-phase view (`report.phase(name)`) therefore exposes
both the duration (schedule-stamped) and the counts (phase-returned), even though
the two are produced in different places.

> Note: ok

### D5 — Zero-cost when absent

The current path must be byte-for-byte preserved when nothing is registered.
Gate on an `instrumented` flag (set by `.instrumented()`, and implied by the
first `.with_metric` — see below):

- Not instrumented: `Schedule::step` runs today's loop, no `Instant::now`, no
  per-phase timing vec, no count assembly, returns an **empty** `StepReport`
  (no allocation beyond a zero-capacity vec / empty map — or make the empty case
  allocation-free). Producers, if any, still run? **No** — if not instrumented,
  no producers exist (registering one flips the flag). So the empty report is
  truly empty.
- Instrumented: `n+1` `Instant::now` calls per step (one per phase + total), a
  `Vec<(name, Duration)>` of length `n`, the per-phase counts from D4, and one
  boxed value per registered metric.

Does `.with_metric(...)` imply `.instrumented()`? **Recommend yes** — a consumer
registering a metric wants it computed and returned, and metrics may read timing
off the report, so timing should be populated. A consumer wanting metrics but not
timing is an unlikely combination; if it materializes, `instrumented()` can grow a
parameter later. (Open to the inverse default if the user prefers metrics and
timing fully independent.)

**Recommendation: single `instrumented` gate; `with_metric` implies it; empty
report on the cold path.**

> Note: ok

### D6 — Multiple metrics, identity, ordering

- **Multiple metrics:** yes. Each is a producer keyed by its return type.
- **Duplicate type:** registering two producers for the same `M` either replaces
  (last-wins, like `with_reducer`) or panics. **Recommend replace** to match the
  established `with_reducer` precedent, documented; panic is the louder
  alternative if the user prefers it.
- **Ordering:** producers are independent `Fn(&World) -> M` reads with no
  cross-talk (a producer cannot see another's output — it gets `&World`, not the
  partial report). So order is unobservable. Run in registration order for
  determinism; document that metrics must not depend on each other.

**Recommendation: many metrics, type-keyed, last-registration-wins, run in
registration order, no inter-metric dependencies.**

> Note: ok

### D7 — `&World` access and the phase-scoped resource lock

Metric producers and the timing brackets run in `Schedule::step` *between/around*
`phase.step` calls — i.e. when no phase is executing. The phase-scoped resource
lock (`world.lock_resources` / `unlock_resources`) is taken and released *inside*
`Phase::step`, so by the time a producer runs at step end the lock is released and
`world.resource::<R>()` works normally. Producers never run mid-phase, so they
never trip the mut-resource lock panic.

**Confirmed: no interaction with the resource lock.** Producers get an unlocked,
fully-applied `&World` at the step boundary.

> Note:

### D8 — Composition with `parallel()` / `parallel_reduce()`

Per-phase timing brackets the whole `phase.step` call, which internally fans out
through rayon and joins before returning. So the measured duration is the phase's
real wall-clock regardless of mode — the right number. The counts come from
`Phase::step`'s post-join serial assembly (D4), also mode-independent. Per-*system*
timing under `.parallel()` is meaningless (systems overlap) and explicitly out of
scope. Metric producers run after the step completes, on a quiesced `&World`.

**Confirmed: no interaction.** One test per mode proving identical reports under
serial vs `.parallel()` (timing values differ, but counts and metric values must
match).

> Note:

### D9 — Relationship to lifecycle events (feature 5) counts

`spawned` / `despawned` counts overlap conceptually with the change-log
(`world.spawned()` / `world.despawned()`). But the change-log only populates for
**tracked** types (`World::track::<C>()`), and entity-level spawn/despawn sets are
the previous tick's window after `flush_events`. Instrumentation counts want
*this* step's apply-pass totals, unconditionally, with no `track` opt-in.

**Recommendation: count independently in `Phase::step`'s apply pass** (the
`spawns.len()` / `despawns.len()` / `by_component.len()` locals), not from the
change-log. They answer different questions — "how many this step" (instrumentation)
vs "which entities, last tick, for tracked types" (lifecycle). Wall-clock timing
has no overlap with anything.

> Note: ok

### D10 — Does the framework own windowed aggregation (`StepStats`)?

The idea doc speculated `StepStats` (sample window, `REPORT_INTERVAL`, per-phase
%, `eprintln!`) is "generic enough that several sims will want it" and floated
moving it into the framework.

Against: the window size, the percentage formatting, the cadence, and the
destination (stderr vs HUD vs CSV) are all *policy*. `traffic-simulation` may want
a different window or a different sink. Baking one policy into the framework
violates "minimum surface / don't speculate," and the consumer can express it in
~30 lines on top of `StepReport` (today's `StepStats` is exactly that, minus the
manual phase loop).

For: a turnkey aggregator would mean `evolution-simulation` deletes `StepStats`
entirely rather than reworking it.

**Recommendation: keep aggregation consumer-side for v1.** The framework returns a
per-step `StepReport`; `StepStats` stays in `evolution-simulation`, reworked to
fold reports instead of hand-timing phases (D13). If a *second* consumer wants the
identical window+format, promote a small `ReportWindow` helper in a follow-up —
the same "promote on the second concrete consumer" rule that promoted this
feature. (Open to building the helper now if the user wants `evolution-simulation`
to shed `StepStats` outright.)

> Note: ok

### D11 — Naming

- **Toggle:** `Schedule::instrumented()` (verb-adjective builder, reads
  `Schedule::new().instrumented()`). Alternatives: `with_timing()`,
  `measured()`, `profiled()`.
- **Metric registration:** `Schedule::with_metric(producer)`. Alternatives:
  `with_probe`, `with_analytic`, `observe`.
- **Return types:** `StepReport` (per step) and `PhaseReport` (per phase, nested
  in `StepReport`). Alternatives: `StepMetrics` / `PhaseMetrics` (idea-doc
  spelling), `StepStats` (collides with the consumer type), `Telemetry`.
- **Report reads:** `report.total() -> Duration`, `report.phase(name) ->
  Option<Duration>` (or `Option<&PhaseReport>` if counts ship — then
  `report.phase("act").map(|p| p.elapsed)`), `report.metric::<M>() -> Option<&M>`,
  `report.phases() -> impl Iterator<Item = (&str, &PhaseReport)>` for the
  `eprintln!` loop.

**Recommendation:** `instrumented()` / `with_metric()` / `StepReport` /
`PhaseReport`, reads as above. `metric` over `probe`/`analytic` because the
consumer-facing noun in this domain is "metric"; `Report` over `Metrics` to avoid
the `StepStats` collision and to signal "a snapshot handed back," not "the
registration."

> Note: ok

### D12 — Test coverage

New `tests/it-schedule-instrumentation.rs`:

1. **Existing tests pass unchanged.** No signature break observable to current
   callers (the Conway test calls `schedule.step` as a statement).
2. **Cold path is inert.** An un-instrumented schedule returns an empty
   `StepReport` — `total()` is zero/`None` per chosen shape, `phases()` empty,
   `metric::<M>()` `None`. (Cost-zero is structural; assert the empty shape.)
3. **Per-phase timing attributed by name.** Instrumented schedule with phases
   "a","b"; `report.phase("a")` and `report.phase("b")` are `Some`,
   `report.phase("missing")` is `None`; `total() >= sum of phase times` is not
   asserted (overhead), but each phase time is `> 0` for a phase that does real
   work (use a phase whose system spins briefly, or just assert `Some`).
4. **Counts reflect the apply pass.** A phase that emits N sets over K entities,
   S spawns, D despawns yields `PhaseReport { proposals, spawns, despawns, groups }`
   matching N/S/D and the group count.
5. **Derived metric runs and round-trips by type.** `with_metric(|w| Count(...))`;
   after `step`, `report.metric::<Count>()` equals the world's count. Two metrics
   of different newtypes both present.
6. **Duplicate-type metric: last registration wins** (or panics, per D6).
7. **`with_metric` implies instrumentation** (per D5): a schedule with only a
   metric (no explicit `instrumented()`) still returns populated timing.
8. **Producer sees the fully-applied, unlocked world** (D7): a metric reading a
   resource that a mut-system in the last phase wrote returns the post-step value;
   no lock panic.
9. **Composes with `parallel()` / `parallel_reduce()`** (D8): same schedule run
   serial vs parallel yields identical counts and identical metric values.
10. **Direct `Phase::step` still works** and returns a `PhaseReport` callers may
    ignore (covers the D4 signature change).

> Note:

### D13 — `evolution-simulation` migration (the acceptance test)

After this lands, `evolution-simulation/src/game/mod.rs` should:

- Replace `phases: Vec<(&'static str, Phase)>` with `schedule: Schedule` built via
  `Schedule::new().instrumented().with_phase(...)....with_metric(...)`.
- Register the two derived metrics (`MicrobeCount`, `FoodCount`) as `with_metric`
  producers — deleting the post-step ad-hoc `world.query()...count()` and
  `FoodGrid::populated_count()` calls from `step`.
- Replace `Game::step`'s hand-rolled timing loop with
  `let report = self.schedule.step(&mut self.world);` and feed `report` to a
  reworked `StepStats` that folds `StepReport`s (D10) and still `eprintln!`s every
  `REPORT_INTERVAL`.
- `StepStats::record` takes a `&StepReport` instead of `(Duration, &[Duration])`;
  `report_and_reset` reads phase names + metric values straight off the report.

This is the real proof the feature closed the smell. It is a change to the
*consumer* repo, so it lands as a follow-up commit there (outside this crate's
plan), but the plan's final step should note it as the validation gate.

> Note:

## Sequencing / risk

Low risk. No new trait, no parallelism story to ratify, no safety question. The
moving parts:

1. `Phase::name()` getter + `Phase::step` returns `PhaseReport` (D2, D4).
2. `StepReport` / `PhaseReport` types (`src/` new module, public; `pub use` +
   prelude).
3. `Schedule` gains `instrumented: bool` + `metrics: Vec<ErasedMetric>` fields and
   the `instrumented()` / `with_metric()` builders; `Schedule::step` returns
   `StepReport`, gated on the flag (D1, D5).
4. Metric type-erasure: a tiny `ErasedMetric` (closure boxed as
   `Fn(&World) -> Box<dyn Any + Send + Sync>` keyed by `TypeId`), mirroring the
   `Erased*` pattern in `erased.rs`.

**Risk notes:**

- `Schedule::step` and `Phase::step` return-type changes are source-compatible for
  statement callers but are *public* signature changes — call out in the changelog
  / doc. The crate's own tests and `evolution-simulation` are the only consumers.
- `StepReport` allocates a small `Vec` + (when metrics exist) a `HashMap` per step.
  Negligible against per-step simulation cost, and the cold path avoids both.
- Type-keyed metrics impose the newtype discipline (one metric per type) — a
  documented ergonomic cost, identical to `Resource`.

## Public API delta (assuming recommendations stand)

- **New on `Schedule`:** `.instrumented()`, `.with_metric(producer)`; `step`
  returns `StepReport` (was `()`).
- **New on `Phase`:** `.name() -> &str`; `step` returns `PhaseReport` (was `()`).
- **New public types:** `StepReport` (`total()`, `phase(name)`, `phases()`,
  `metric::<M>()`), `PhaseReport` (`elapsed()` + counts). Both re-exported from
  the crate root and `prelude`.
- **Unchanged:** every `System` / `Reducer` / `Proposal` / `Query` / resource /
  lifecycle-event type and trait. Purely additive at the consumer boundary; the
  only behavioral change to existing paths is the gated timing/count assembly,
  invisible to a non-instrumented schedule.

## What `plan.md` will contain (sketch)

1. `Phase::name()` getter + `PhaseReport` counts type; `Phase::step` returns it
   (counts only — no `Instant::now` in `Phase`; the schedule stamps the duration
   later). One commit, green.
2. `StepReport` type + `ErasedMetric` erasure. One commit.
3. `Schedule` builders (`instrumented`, `with_metric`) + `Schedule::step` returns
   `StepReport`, with the gated fast path. One commit.
4. Tests (`tests/it-schedule-instrumentation.rs`, D12). One commit.
5. Doc pass: the two report types, the registration builders, the
   zero-cost-when-absent contract, the `metric::<M>` type-keying discipline. One
   commit.
6. (In `evolution-simulation`, separate repo) migrate per D13 — the acceptance
   gate.

Each step ends green under `cargo fmt --check`, `cargo clippy --all-targets -- -D
warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo test`.
