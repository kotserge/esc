# Feature - Research: Performance benchmarks

## Goal

Land a small benchmark suite that exercises the framework's hot paths with enough statistical rigour to surface regressions across commits. The suite is for the framework's own maintainers, not for users — it's a regression check, not a public performance commitment. Per the description: shipping the measurement is the deliverable; acting on what it shows is follow-on work.

## The contract (recap)

From `description.md`, decided and not up for re-negotiation in research:

- Benchmark dependency, if any, lives in `[dev-dependencies]`. Production `[dependencies]` stays empty.
- Benchmarks are additive: `cargo test` does not run them; existing test suite runs unchanged.
- The suite consumes the existing crate-root and prelude surface — no new public API for benchmarking purposes.
- No profiling instrumentation in the framework itself (no flame-graph hooks, no `Phase::step` timing returns).
- No comparative benchmarks vs other ECSs; no continuous performance dashboards; no optimization commits in this feature.

## Constraints that drive every decision below

1. **Single developer, single machine.** Today there is no CI, no team, no nightly bench runner. The suite's first job is to give the developer running locally before a commit a "did this regress?" signal. Anything that requires shared infrastructure (CI runners, hosted dashboards, multi-machine consensus) is out of scope.
2. **Regression tracking is the killer feature.** Without auto-baselining, "running benches" produces walls of numbers that humans can't usefully compare run-to-run. The bench tool's diff-vs-previous output is the value; static print-out alone is not enough.
3. **Dev-deps are an accepted carve-out from the zero-dep stance.** Production deps would infect downstream consumers; dev-deps do not. The bar is therefore lower than for `[dependencies]`, but still real — the chosen tool should pay for its weight via the regression-tracking value above.
4. **Bench runtime should fit a coffee break.** A developer who runs `cargo bench` before committing won't run it if it takes 20 minutes. Target: full suite under ~2 minutes wall-clock on a modern laptop. This caps the total work-product (entity counts, iteration counts, parametric sweeps).

## Guiding principles in play

- **Minimum infrastructure.** Measurement first, optimization later. No bench-driven framework changes in this feature.
- **Consume the public API only.** Benches `use esc::prelude::*;` like real users; they do not reach into `pub(crate)` internals. If a bench needs internal state, the bench is wrong or the API is wrong — fix one of the two before the bench.
- **Each bench is self-contained.** A reader should be able to open one bench file and understand what it measures without cross-referencing others.
- **Each commit ends green.** Plan must keep `cargo fmt --check` / `cargo clippy --all-targets -- -D warnings` / `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` / `cargo test` clean per commit. `cargo bench` is not in the green-gates set (it's expensive and not all dev environments will run it), but the bench code itself must compile cleanly.

## Open decisions

### D1 — Benchmarking tool

Three candidates from `description.md` D1:

- **Option A — Criterion.** De facto stable-Rust benchmarking crate. Provides statistical analysis (mean, std-dev, outlier rejection), auto-baseline in `target/criterion/`, console output with "X% change from previous run", HTML reports, JSON for CI. Cost: ~10-20 transitive dev-dep crates including serde, plotters, anstream, rayon, walkdir. Mature; widely understood.
- **Option B — Divan.** Newer benchmarking crate. Smaller dep tree (claimed under ~10 crates). Simpler API, console output by default. Less ecosystem mindshare; auto-baseline / regression-diff story is less mature.
- **Option C — Hand-rolled `std::time::Instant`.** Zero deps. No statistical analysis, no auto-baseline, no regression diff — just timing numbers that drift run-to-run.

Per Constraint 2, regression tracking is the killer feature; C fails it immediately. Between A and B:

- **Criterion's auto-baseline** is the workhorse. Every `cargo bench` run automatically compares against the previous run and prints `[change: +3.2%]` or similar. No manual baseline file, no CI integration needed — it Just Works locally. This is the single feature that makes the suite useful instead of decorative.
- **Divan's auto-baseline story** exists but is less battle-tested. Smaller dep tree is real but not decisive given the dev-only carve-out (Constraint 3).
- **Criterion's HTML reports** are useful for the occasional deep dive but not part of the daily workflow.
- **Criterion's parametric benches** via `BenchmarkGroup` map directly to D3's "sweep N" need.

**Recommendation: A — Criterion.** The auto-baseline + console diff is the feature that makes benches worth running; parametric support directly serves D3; the dev-dep weight is the accepted cost. The dep tree is meaningfully larger than divan's, but the regression-tracking maturity gap is the deciding factor — and the deps are dev-only.

**Future swap trigger** (so this doesn't drift): if divan's auto-baseline matures *and* the criterion dep tree grows materially, a one-commit migration is feasible — both expose similar APIs at the bench-function level. Until then, criterion is the chosen tool.

### D2 — Workload coverage

The candidate list from `description.md`:

1. `Phase::step` on N entities × M systems
2. Parallel vs serial fan-out at varying N, M
3. `parallel_reduce` vs serial reduce on heavy custom reducer vs `LastWriteWins`
4. Lifecycle tracking on a tracked vs untracked component type
5. `Conditional::when` skip cost vs always-run cost
6. End-to-end Conway-shaped sim

Each candidate maps to a real design decision:

- **(1)** is the baseline shape — informs every other cost question.
- **(2)** informs feature 3 D1's "rayon trigger" (>5% wall-clock in thread spawn → time to swap executors).
- **(3)** informs feature 3 D7's cost cliff (when does `parallel_reduce` start winning?).
- **(4)** informs feature 5 D7's opt-in argument (how much does tracking cost per tick?).
- **(5)** addresses feature 6's wasted-spawn concern under `.parallel()` mentioned in `description.md`.
- **(6)** is the integration check — proves the micros don't lie when composed.

**Recommendation: ship (1), (2), (3), (4), (6) in this feature.** Skip (5) for now — the concern is small (one extra closure call per skipped system), the workload (`Conditional` wrapping under `.parallel()`) is narrow, and the data point is mostly curiosity. Add it later if anyone has a concrete reason to care.

Per Constraint 4 (~2 minute total runtime), five workloads with parametric sweeps (D3) at 2-3 N values each is the upper bound of what fits. Each criterion bench costs ~10s of wall-clock at default settings (warmup + 100 samples); 5 workloads × 3 cardinalities × 10s = 150s ≈ within budget. If we overshoot, reduce sample counts via `criterion::Criterion::sample_size`.

### D3 — Cardinality variation

Per `description.md` D3: fixed-size benches vs parametric sweeps.

- **Fixed-size** (one cardinality per workload): easy to read; one number to track per bench; misses scaling behavior.
- **Parametric** (sweep N per workload): catches scaling; per-N output; criterion supports it natively via `BenchmarkGroup` + `bench_with_input`.

The cost cliffs that motivated several of these benches (parallel break-even, lifecycle-tracking overhead) only show up under varying N. A bench at a single N could land on either side of the cliff without telling us anything about the cliff itself.

**Recommendation: parametric, 3 N values per workload.** Defaults: `N ∈ {100, 1000, 10_000}` entities (or analogous for system count). Three points is enough to see scaling direction (linear vs sub-linear vs cliff) without exploding bench runtime. Workloads that don't take an N parameter (e.g., a small composition test) stay fixed-size.

The choice of `{100, 1000, 10_000}` covers three orders of magnitude and approximately covers the "small / medium / large" world sizes a real consumer might run. Going higher (100k) is tempting but each 10× costs 10× bench runtime and is the regime where micro-benches usually start lying anyway.

### D4 — Regression policy

Per `description.md` D4: three rungs (local-only, baseline file in-repo, CI integration).

- **Local-only with criterion's auto-baseline.** Criterion writes results into `target/criterion/` on every run and diffs each subsequent run against the previous. The developer sees `[change: +12%]` in console output without any setup. Zero infrastructure cost.
- **Baseline file in-repo.** Stores last-known-good numbers in `benches/baseline.json` (or similar). PRs diff against the file. Problem: numbers are machine-specific; every benchmark-affecting PR triggers a noisy baseline-update diff; the file becomes a synchronization headache for anything beyond a single developer.
- **CI integration.** GH Actions runs benches on every PR. Problem: shared CI runners have noisy CPU (especially virtualized ones); needs a beefy/pinned runner to be reliable; integration overhead is real.

For Constraint 1 (single developer, single machine), the local-only auto-baseline rung covers the use case completely. The other rungs add infrastructure for problems we don't have.

**Recommendation: local-only with criterion's auto-baseline.** No baseline file, no CI integration. The workflow is "run `cargo bench` before a commit; eyeball the `change:` lines for regressions." Document this in a README under `benches/`.

**Future trigger** (so this doesn't drift): if/when a second developer joins or the framework gains a hosted CI presence, revisit. Until then, the per-tick output of criterion's diff is the regression signal.

### D5 — Micros vs end-to-end mix

Per `description.md` D5: microbenchmarks are easier to attribute regressions to; end-to-end benches are more representative.

Both have value, and they answer different questions:

- A regression in `phase_step_micro` tells you *exactly* what slowed down (the bare `Phase::step` overhead).
- A regression in `conway_end_to_end` tells you *that* something slowed down across the integrated path (might be `Phase::step`, might be Query iteration, might be HashMap rehashing).

If only one type lands, the wrong choice would be "only end-to-end" — micros catch the granular causes, and an end-to-end-only suite means every regression turns into a manual git-bisect to localize.

**Recommendation: ~4 micros + 1 end-to-end.** The micros from D2 (Phase::step, parallel fan-out, parallel_reduce, lifecycle tracking) are diagnostic; the end-to-end (Conway) is the integration check. If a micro regresses, you know what to look at; if Conway regresses but no micro does, the bug is in something the micros don't cover and the suite needs a new micro.

### D6 — Result rendering

Per `description.md` D6: criterion produces console + HTML + JSON.

- **Console**: the daily driver. `cargo bench` prints `phase_step_micro/100  time: [...]  change: [+2.3%]` per bench. Always-on, no extra steps.
- **HTML** (in `target/criterion/report/index.html`): rich plots, distribution graphs, useful for deep dives. Not part of the daily workflow.
- **JSON** (in `target/criterion/`): machine-readable. Only relevant if/when CI lands.

Nothing custom is needed. The chosen tool ships with all three; the developer uses whichever matches the task.

**Recommendation: default criterion output, no custom rendering.** Document the workflow in `benches/README.md`: "run `cargo bench`, read the console diff, open the HTML if a number looks weird." That's the full doc surface.

### D7 — Workload details (calibration)

Each of the chosen workloads (D2) needs a concrete shape. Naming them now so the plan can reference them:

1. **`phase_step_baseline`** — parametric over N entities. One read-only system, one tracked component, no parallelism, no events. Measures the bare cost of one `Phase::step` cycle: collect → reduce → apply.
2. **`systems_fan_out`** — parametric over M systems (4, 16, 64). N entities fixed at a representative value (~1000). Two modes per M: serial vs `.parallel()`. Shows where parallelism wins.
3. **`reduce_fan_out`** — parametric over N entities (the group count). One heavy custom reducer that does enough work per group to dominate spawn cost (~10µs per call). Two modes: serial reduce vs `.parallel_reduce()`. Shows the reduce cliff.
4. **`lifecycle_overhead`** — parametric over N entities. One system that emits one `Set` per entity. Two worlds: one with `track::<C>()`, one without. Shows the per-tick cost of tracking.
5. **`conway_end_to_end`** — fixed-size (e.g. 100×100 grid). One `Phase::step` per iteration. The full Conway shape from `tests/it-conway-game-of-life.rs`, reshaped into a bench harness. Integration sanity check.

Each bench is one file under `benches/`. Workload bodies stay short — Conway can pull from the existing test or copy the relevant pieces (the test is a worked example; the bench is a hot-loop variant of it).

### D8 — Documentation

A `benches/README.md` (~30-50 lines) covers:

- How to run (`cargo bench` to run all; `cargo bench --bench phase_step_baseline` for one).
- How to read the output (what `change:` means; when `[Performance has regressed]` is meaningful vs noise).
- When numbers are unreliable (CPU under load, laptop on battery, thermal throttling).
- That baselines live in `target/criterion/` and are local-only — don't commit them.
- That `cargo bench` is not part of the green-gates set; it's a manual pre-commit step.

Short and operational. Not a benchmark-result archive.

## Sequencing notes / risk

Small feature. Concretely, the work is:

1. Add criterion as `[dev-dependencies]`. Verify `cargo build` and `cargo test` are unaffected; check that `cargo bench` compiles even with zero bench files.
2. Land one bench at a time (one file per commit), in order: `phase_step_baseline` → `systems_fan_out` → `reduce_fan_out` → `lifecycle_overhead` → `conway_end_to_end`.
3. Add `benches/README.md` documenting the workflow.

**Risk:** very low. Benches are additive; the only way to break existing functionality is if criterion's dep tree somehow conflicts with the existing crate (it doesn't — we have zero `[dependencies]`). The only thing that could go wrong is bench code itself drifting from the public API as the framework evolves; the `each bench is self-contained` principle keeps each one independently fixable.

**Public API delta:** none. The benches consume the existing prelude.

**Dev-dependency delta:** `+criterion = "0.5"` (latest at time of writing; pin a minor-compatible version).

**Internal delta:** none.

## What `plan.md` will contain

Assuming recommendations stand, `plan.md` lays out:

1. **Dev-dep + scaffolding.** Add `[dev-dependencies] criterion = "0.5"` to `Cargo.toml`. Create empty `benches/` directory (or first bench inline). Verify `cargo test` + `cargo bench` both succeed (the latter as a no-op). One commit; ends green.
2. **`phase_step_baseline`.** Parametric over N ∈ {100, 1000, 10_000}. One read-only system, one tracked component, `LastWriteWins`. Asserts the baseline cost shape. One commit; ends green.
3. **`systems_fan_out`.** Parametric over M ∈ {4, 16, 64} systems × {serial, parallel}. Surfaces feature 3 D1's break-even point. One commit; ends green.
4. **`reduce_fan_out`.** Parametric over N ∈ {100, 1000, 10_000} groups × {serial, parallel_reduce}. Uses a deliberately heavy custom reducer to make the cliff observable. One commit; ends green.
5. **`lifecycle_overhead`.** Parametric over N ∈ {100, 1000, 10_000} × {tracked, untracked}. Surfaces feature 5 D7's opt-in argument with a number. One commit; ends green.
6. **`conway_end_to_end`.** Fixed-size 100×100 Conway grid; one `Phase::step` per iteration. Integration check. One commit; ends green.
7. **`benches/README.md`.** Workflow doc per D8. One commit.

Each step ends green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo test`. `cargo bench` is not in the gate set but each bench must compile.
