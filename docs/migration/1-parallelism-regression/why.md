# Migration - Why: Parallelism regression on `std::thread::scope`

## Observation

Feature 7's benchmark suite landed (commits `4426449` through `5eb5472`) and the very first run produced a result that contradicts the design assumption of features 3 (`Phase::parallel()` / `Phase::parallel_reduce()`): the opt-in parallel paths **regress dramatically** for the workload shapes any non-trivial sim would actually use.

## The numbers

Captured on the rayon-evaluation branch, std::thread::scope baseline (`cargo bench`, full sample size):

### `systems_fan_out` (N=1000 entities, M read-only systems)

| M  | Serial   | `.parallel()` | Slowdown |
|----|----------|---------------|----------|
| 4  | ~232 µs  | ~329 µs       | 1.4×     |
| 16 | ~235 µs  | 483 µs        | **2.1×** |
| 64 | ~240 µs  | 1.54 ms       | **6.4×** |

`.parallel()` only ties serial somewhere below M=4, and regresses worse as M grows.

### `reduce_fan_out` (N reduction groups, deliberately heavy reducer ~1000 arithmetic ops per call)

| N      | Serial   | `.parallel_reduce()` | Slowdown  |
|--------|----------|----------------------|-----------|
| 100    | 34.8 µs  | 2.16 ms              | **62×**   |
| 1000   | 369 µs   | 23.9 ms              | **65×**   |
| 10000  | 4.37 ms  | 238 ms               | **54×**   |

`.parallel_reduce()` regresses by **one and a half to two orders of magnitude** across the entire N sweep. Even with a reducer chosen specifically to make parallelism viable, the parallel path is essentially never the right choice.

## Root cause

`std::thread::scope` spawns a fresh OS thread per `s.spawn(...)` call. The framework calls `s.spawn` once per system in `run_systems_parallel` and once per `(component, entity)` group in `run_reduce_parallel`. Both helpers spawn-and-join the entire thread set on every `Phase::step` invocation.

- For `systems_fan_out` at M=64, that's 64 OS thread spawns + 64 joins per tick. Per-thread spawn cost on Linux is ~5–20 µs; 64 × ~10 µs ≈ 640 µs of pure spawn overhead per tick, before any user work runs. That matches the observed 1.54 ms (spawn overhead + reduce + apply).
- For `reduce_fan_out` at N=10000, the math is much worse: 10000 thread spawns per tick. Even with a heavy reducer body (~1000 ops per call ≈ a few µs of work), spawn overhead dwarfs the body by orders of magnitude.

The OS thread itself is a fine abstraction; the issue is per-tick-per-task allocation of OS threads against a scheduling cost that's not amortized across anything.

## Why this matters

Feature 3 introduced `Phase::parallel()` and `Phase::parallel_reduce()` as opt-in switches the user flips when they believe it will help. The benchmark data inverts the implied recommendation: across realistic micro-workloads, **users who flip these switches make their sim slower, often by an order of magnitude or more**. The opt-in is currently a footgun.

Two specific design notes are invalidated by the data:

1. Feature 3 D1's "swap to rayon if profiling shows >5% spawn overhead" trigger is met by every workload measured. The condition that was framed as edge-case is the default.
2. Feature 3 D7 anticipated the cliff for "1000 entities × 3 reducers = ~3000 groups" but expected a heavy custom reducer to push back across the break-even. The empirical reducer (~1000 arithmetic ops per call) is on the heavy side of typical, and it still loses by 50–65×.

## What this document doesn't decide

This is the problem statement. The candidate solution (rayon) and the implementation steps are in `research.md` and `plan.md`. The post-implementation measurements are in `results.md`.
