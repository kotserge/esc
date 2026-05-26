# Migration - Research: Replace `std::thread::scope` with rayon

## Goal

Eliminate the parallelism regression documented in `why.md` by replacing the per-tick OS-thread spawn with a pre-spawned work-stealing pool. Keep the public API (`Phase::parallel()`, `Phase::parallel_reduce()`) and the read-only / mut / reduce execution contract unchanged.

## The constraint we are relaxing

Feature 3 D1 (`docs/feature/3-parallel-systems/research.md`) committed to `std::thread::scope` as the executor with rayon as a documented future option, predicated on a future trigger: *"if profiling on a real workload shows >5% wall-clock time in `std::thread::spawn`-attributed syscalls or if a parallel_reduce workload shows tail-latency >2x the mean group time, that is the cue to file the rayon swap as a follow-on feature."*

Feature 7's benchmarks show the trigger is met across **every** workload measured, not just edge cases — `systems_fan_out` loses 6× at M=64; `reduce_fan_out` loses 54–65× at all N. The original D1 framing was "the cost of being wrong is small and recoverable"; the wrongness has been measured, and now we recover.

This migration is the formal exercise of that trigger.

## Constraints that drive the design

1. **Production dependency tree was empty.** This is the only material constraint relaxed by the migration. The "zero-dependencies" identity carried real value (small attack surface, fast builds, no transitive supply-chain risk); we trade it for a measured **>50× perf win** on the parallel paths. Documented as a deliberate exchange, not a drift.
2. **Public API stays unchanged.** No new types, no removed methods, no signature changes on `Phase::parallel` / `Phase::parallel_reduce`. The executor is internal (the `run_systems_parallel` / `run_reduce_parallel` helpers are `pub(crate)`). Existing consumers should see only a perf improvement on their `.parallel()` / `.parallel_reduce()` calls.
3. **Existing tests pass unchanged.** All 67 integration tests + 6 doctests rely on the parallel-mode contracts (end-state equivalence with serial, panic safety, lock release on unwind). The migration is a strict re-implementation of those contracts on a different executor.
4. **No new semantic guarantees.** Reducers must still be commutative; phase order is still registration order; first-panic-wins semantics still hold. The migration changes *how* the work is dispatched, not *what* it computes.

## Candidate solutions

### Option A — Rayon

Mature work-stealing thread pool. `par_iter` exposes the natural shape: iterate over a slice of items (systems or reduction groups), spawn each into the pool, collect results into a `Vec`.

Pros:
- **Pre-spawned threads.** Pool initialization happens once on first use; subsequent `par_iter().map().collect()` calls dispatch through a lock-free queue. No OS thread spawn per task.
- **Work-stealing.** Threads with empty queues pull tasks from busy threads' queues. Uneven workloads (heavy/light system mix; uneven reducer cost per group) are auto-balanced without user-side chunking.
- **Same panic semantics.** Rayon catches panics per-task and surfaces them at collect; we already do per-task `catch_unwind` in the executor, so the wrapping logic carries over unchanged.
- **API match.** `par_iter().map(|x| { ... }).collect()` replaces `std::thread::scope(|s| { let handles: Vec<_> = ...iter().map(|x| s.spawn(...)).collect(); for h in handles { results.push(h.join()...) } })` line-for-line; net code is shorter.
- **Industry-standard.** Used by serde, polars, image, every ECS, every numerics library. Maintained, audited, predictable.

Cons:
- **~30 transitive deps.** rayon itself + crossbeam-deque + crossbeam-epoch + crossbeam-utils + several supporting crates. All maintained, no obscure deps. Largest single commitment the project would make.
- **Global thread pool.** Rayon defaults to one pool sized to `num_cpus()`, shared across the process. Users who want a pinned pool (e.g. for real-time guarantees) need to call `ThreadPoolBuilder::new().build_global()` once at startup; we don't manage this for them.

### Option B — Custom pool

Pre-spawn N worker threads in `lazy_static`/`OnceLock`; dispatch via channels.

Pros:
- Zero deps.
- Full control over pool sizing, thread naming, panic policy.

Cons:
- Hundreds of lines of careful concurrent code: panic-aware shutdown, channel lifecycle, work distribution, scope/lifetime gymnastics to avoid `'static` requirements. Every concurrency bug we'd introduce is one rayon already fixed years ago.
- No work-stealing (or we'd need to implement it). Naive round-robin loses on uneven workloads.
- Effort meaningfully exceeds rayon for a worse result.

### Option C — Keep `std::thread::scope`

The status quo. Honest about its cost (measured in `why.md`).

Pros:
- No new deps.
- No migration risk.

Cons:
- The parallel paths are net-negative for ~every measured workload. We'd have to either rip `Phase::parallel()` / `Phase::parallel_reduce()` out (regretting the feature) or document that they're "for special cases only" (which is the kind of documentation users skip).

## Recommendation

**Option A — Rayon.** The cost (one external dep, ~30 transitive crates) is paid once; the win (>50× on the worst case, -39% to -80% on system fan-out, removing a documented footgun) is permanent and applies to every user. Option B is strictly worse on cost/benefit; Option C means accepting a feature that doesn't deliver.

The migration is small (about 20 lines in `src/phase.rs` — see plan.md), the change to user-facing API is zero, and the empirical case has been made.

## What we are explicitly not doing

- **Removing `Phase::parallel()` / `Phase::parallel_reduce()`.** The opt-in stays opt-in; just the dispatch underneath changes.
- **Adding a "use the global rayon pool or build your own" knob.** Users who want a custom pool can already call `rayon::ThreadPoolBuilder::new().build_global()` at startup; the framework's internal call will then use it. If we ever need finer control we can add it later.
- **Touching the apply pass, the reducer dispatch, the lifecycle event writes.** Those are serial and unaffected.
- **Touching the test suite.** The migration preserves all observable contracts; tests pass unchanged. The benchmark suite re-runs are the verification.
- **Re-introducing serial / std-based fallback as a feature flag.** Two backends doubles the maintenance surface for no clear gain — the rayon path is faster and correct. A future maintainer who needs a no-deps build for a specific platform can reach for std::thread::scope at that point as a one-shot revert.
