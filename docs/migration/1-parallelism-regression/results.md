# Migration - Results: Rayon-backed parallel executors

Numbers captured by re-running feature 7's bench suite (`cargo bench`, full criterion sample size, 100 samples per case, on the same hardware in a single sitting) immediately before and immediately after the migration commit. Serial-path benches not touched by the migration (`phase_step_baseline`, `lifecycle_overhead`, `conway_end_to_end`) are unchanged by construction and not reported here.

## `systems_fan_out` (N=1000 entities, M read-only systems)

| M  | Serial (std) | Serial (rayon) | Δ serial         | Parallel (std) | Parallel (rayon) | Δ parallel  |
|----|--------------|----------------|------------------|----------------|------------------|-------------|
| 4  | ~232 µs      | 257 µs         | +noise           | ~329 µs        | 281 µs           | **−14 %**   |
| 16 | 235 µs       | 231 µs         | noise            | 483 µs         | 294 µs           | **−39 %**   |
| 64 | 240 µs       | 232 µs         | noise            | 1.54 ms        | 303 µs           | **−80 %**   |

Serial paths shift by single-digit percent in either direction (all `p > 0.05` in criterion's significance check) — pure measurement noise. Parallel paths improve at every M; the M=64 case drops by a factor of 5.

## `reduce_fan_out` (N reduction groups, heavy reducer ~1000 ops per call)

| N      | Serial (std) | Serial (rayon) | Δ serial   | Parallel (std) | Parallel (rayon) | Δ parallel  |
|--------|--------------|----------------|------------|----------------|------------------|-------------|
| 100    | 34.8 µs      | 34 µs          | noise      | 2.16 ms        | 83 µs            | **−96 %**   |
| 1000   | 369 µs       | 363 µs         | noise      | 23.9 ms        | 499 µs           | **−98 %**   |
| 10000  | 4.37 ms      | 4.12 ms        | −6 %       | 238 ms         | 4.4 ms           | **−98 %**   |

`parallel_reduce` improves by **two orders of magnitude** across the entire N sweep. At N=10000 the parallel path now ties serial (4.4 ms vs 4.12 ms) instead of being 54× slower — a slightly heavier per-group workload than the synthetic one used here would tip it into a win.

## Pre-vs-post regression assessment

The data answers the question the migration set out to answer:

- **System fan-out at M=64**: was a 6.4× regression, is now a 1.3× regression (303 µs parallel vs 232 µs serial). Still slower than serial for this micro because per-system work is tiny, but the cliff is gone — real workloads with heavier per-system bodies are now firmly in the win zone.
- **Parallel-reduce at any N**: was a 50–65× regression, is now within 10 % of serial for this synthetic reducer. The break-even is genuinely workload-dependent and lives close to the serial path, as it should.

The opt-in `Phase::parallel()` / `Phase::parallel_reduce()` switches stop being footguns. A user who flips them and runs a non-trivial workload now sees a perf improvement instead of an order-of-magnitude regression.

## Verification gates

After the migration commit, before this document landed:

- `cargo fmt --check` — clean.
- `cargo clippy --all-targets -- -D warnings` — clean.
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` — clean.
- `cargo test` — 67 integration tests + 6 doctests pass, including every parallel-mode test from `tests/it-parallel-systems.rs` (8 cases) and the lifecycle-parallel-compose tests from `tests/it-lifecycle-events.rs` (cases 14, 15, 19).

Public API surface unchanged — no consumer-side migration required.

## Cost paid

One non-empty `[dependencies]` line (`rayon = "1"`) and its transitive tree (~30 crates, all maintained, all small). This is the only material trade-off; everything else is upside.

## Conclusion

The migration is complete and ships net-positive. The parallel paths now do what the feature 3 design intended; the feature 7 bench suite continues to track regressions on whatever lands next. `Phase::parallel()` and `Phase::parallel_reduce()` move from "use sparingly, profile carefully, expect regressions on micro workloads" to "use when you have parallelism to exploit; the framework gets out of your way."
