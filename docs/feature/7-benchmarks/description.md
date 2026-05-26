# Feature - Description: Performance benchmarks

## Problem

The framework has shipped four features (default reducer, parallel systems, mutable resources, lifecycle events) plus one bug fix (system predicates) whose design decisions involved performance trade-offs — opt-in parallelism cost cliffs (feature 3 D7), lifecycle-tracking per-tick overhead (feature 5 D7), serial vs parallel reduce break-even points, and so on. Every one of those decisions was reasoned about in research notes; **none of them have been measured**.

This is fine while the design is settling, but it leaves three gaps:

1. **No regression signal.** A refactor that doubles `Phase::step` cost on a 10k-entity world ships green because every test still passes. The cost only surfaces when a downstream consumer hits a wall.
2. **No data behind future design calls.** "Switch to rayon if profiling shows >5%" (feature 3 D1) is a real trigger that nobody can pull because nobody is profiling.
3. **No baseline for users.** A consumer evaluating the framework can't tell whether their workload is in or out of the regime the framework was designed for.

The framework does not need exhaustive benchmarks of every code path. It needs a small set of representative workloads, run with enough rigour that "this commit made `Phase::step` 30% slower" is visible.

## What we want

A benchmark suite under `benches/` that:

- Exercises the framework's hot paths (collect → reduce → apply, with and without parallel mode, with and without lifecycle tracking).
- Produces statistically meaningful numbers — multiple iterations per measurement, outlier rejection, run-to-run noise estimation.
- Reports results in a form a human can compare across commits ("this commit's `phase_step_1000_entities` is +12% vs. last commit").
- Stays opt-in for users — running `cargo test` does not run the benchmarks; downstream consumers see no new dependency in their resolved graph.

The shape (single file vs. many, parametric vs. fixed-size, framework-owned vs. external runner) is a research-stage decision. What matters at this stage is the contract:

- The benchmark dependency, if any, lives in `[dev-dependencies]` — production builds stay zero-dep.
- Benchmarks are runnable locally via `cargo bench` (or whatever the chosen tool's idiomatic invocation is) without extra setup.
- The result of running benchmarks is reproducible enough to be a regression check — large variance is expected, but a 2× slowdown should be visible above the noise.

## What stays the same

- Public API. Benchmarks consume the existing crate-root and prelude surface; no new public types or methods are added for benchmarking purposes.
- Production dependency tree. The crate's `[dependencies]` stays empty. Anything pulled in lives in `[dev-dependencies]`.
- Existing tests. The benchmark suite is additive; integration tests under `tests/` and doctests under `src/` continue to run as today.
- The "each step ends green" workflow rule. Adding the bench suite is itself a feature that ships in commits each passing `cargo fmt --check` / `cargo clippy` / `cargo doc` / `cargo test`.

## Open design questions (for research)

These need to be resolved before any benchmark code lands.

1. **Tooling.** Three candidates:
   - **Criterion** — de facto stable-Rust benchmarking; statistical analysis, regression detection, HTML reports. Cost: ~10 transitive dev-dep crates.
   - **Divan** — newer, smaller dep tree, simpler API. Less mature ecosystem.
   - **Hand-rolled `std::time::Instant`** — zero deps, no statistics; results drift run-to-run.
   The trade-off is dev-dep weight vs. measurement quality and regression-tracking convenience.
2. **What workloads to measure.** Candidates that map directly to recent design decisions:
   - `Phase::step` on N entities × M systems (the basic shape).
   - Parallel vs serial fan-out at varying N and M (informs feature 3 D1's "rayon trigger").
   - `parallel_reduce` vs serial reduce on heavy custom reducers vs `LastWriteWins` (informs feature 3 D7's cost cliff).
   - Lifecycle tracking on a tracked component type vs untracked (informs feature 5 D7's opt-in cost).
   - `Conditional::when` skip cost vs always-run cost (informs feature 6's wasted-spawn concern under parallel).
   - End-to-end: a Conway-shaped sim, the kind a real consumer would run.
3. **Cardinality variation.** Fixed-size benches (one cardinality per workload) are easy to read but miss scaling behavior; parametric benches (sweep N) catch scaling but produce more output. Criterion supports parametric out of the box; hand-rolled would need its own loop.
4. **Regression policy.** Three rungs:
   - Local-only: a developer runs `cargo bench` before opening a PR; the regression check is "look at the numbers."
   - Baseline file in-repo: store last-known-good numbers in `benches/baseline.json` (or similar) and diff against it.
   - CI integration: a GitHub Actions job runs benches on every PR and posts a comment with regressions.
   Each rung adds infrastructure cost and ceremony; the right level depends on how often this matters.
5. **Microbenchmarks vs end-to-end.** A microbenchmark that times the reduce step alone is easier to attribute regressions to; an end-to-end "run a sim for 1000 ticks" is more representative but harder to attribute when it moves. Both have value — what mix?
6. **Result rendering.** Criterion produces HTML reports and JSON; divan prints to stdout. For a one-developer project, what's the right format?

## Non-goals

- **Profiling instrumentation in the framework itself.** No flame-graph hooks, no built-in per-system timing, no `Phase::step` returning duration metadata. Profiling is the consumer's job (perf, samply, etc.); the framework provides the API surface, not the telemetry.
- **Comparative benchmarks vs other ECSs.** Bevy ECS / specs / hecs use different mutation models and storage layouts; an apples-to-apples comparison is misleading. If a consumer needs to choose between frameworks, they should benchmark their own workload, not consult a synthetic head-to-head.
- **Continuous performance dashboards.** No long-term performance database, no hosted result browser. The benches are a regression check, not a public performance commitment.
- **Benchmark-driven optimization commits in this feature.** Shipping the bench suite is the deliverable. Acting on what the numbers show (rayon migration, storage changes, etc.) is a follow-on feature for each specific optimization, gated on what the data says.
- **Multi-platform benchmarking.** Numbers will be reported from whatever machine the developer ran them on; platform-portable claims are out of scope.
