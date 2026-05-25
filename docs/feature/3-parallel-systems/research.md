# Feature - Research: Parallel system execution within a phase

## Goal

Within a single `Phase::step`, run the phase's systems concurrently when their effects don't conflict. The motivating case: sims with many independent systems (the evolution simulation, Conway-shaped grids) leave the per-tick wall-clock equal to the *sum* of system times when it could approach the *max*. The phase boundary stays the unit of sequencing — phases remain serial relative to each other; this feature only relaxes the in-phase serial loop.

## Where description.md is partly stale

`description.md` predates features 2 (named phases) and 4 (mutable resources). Reframings used below:

- The serial loop now lives in `src/phase.rs` (`Phase::step`), not `src/schedule.rs`. The `Schedule` is a thin wrapper that loops over phases.
- The "no shared mutable state" framing is no longer strictly true — mut systems exist and hold `&mut R`. The safety contract is now: read-only systems share `&World` (always Sync); mut systems declare their resources at registration; two mut systems on the same `R` in one phase are forbidden (feature 4 D4); reads of a `&mut`-declared `R` from another system panic (feature 4 D14). That declaration + lock framework is what makes parallelism provably safe.
- The "interior-mutable `FoodGrid` `Mutex`" workaround is **already eliminated** by feature 4 — `FoodGrid` now uses `Phase::with_mut_system` to get real `&mut FoodGrid`. The Mutex-elision concern (description question 7) is moot.
- The "system access declarations" concern (description question 8) is partially answered: mut systems declare their resources; read-only systems still take `&World` and the lock catches them at runtime if they read a `&mut`-declared `R`.

## The contract (recap)

From `description.md`, decided and not up for re-negotiation in research:

- System author API stays `Fn(&World) -> Vec<Proposal>`. No new per-system declarations beyond what feature 4 added for mut systems.
- Proposal application order, despawn-before-reduce-before-spawn, default-strategy lookup, reducer dispatch — all unchanged.
- Phase boundary remains serial: phase B starts only after phase A's reduce/apply is done.
- `Resource: Send + Sync` requirement unchanged.
- Determinism for `LastWriteWins` and per-component reducers must be preserved (`docs/feature/3-parallel-systems/description.md` open question 3).

## Constraints that drive every decision below

1. **No external dependencies.** Per `CLAUDE.md`: "Rust edition 2024, no external dependencies." Rules out `rayon`, `bevy_tasks`, `tokio`, every other obvious option. Only `std` is available.
2. **WASM target must compile.** Consumers may target `wasm32-unknown-unknown`. `std::thread::scope` on that target is not always available; the parallel code path needs to cfg-gate.
3. **Determinism by default.** Reproducibility for a fixed seed has to hold. Per-system proposal collection in registration order is sufficient (proposals from each system go into their own bucket; buckets are concatenated in a fixed order before reducing).
4. **No regression for sequential consumers.** Existing tests must pass unchanged. Parallel mode must be opt-in or transparent — never break a working schedule by upgrading.

## Guiding principles in play

- **Minimum public surface.** Match existing builder style; no new public traits unless required.
- **Closed internals.** Executor machinery stays `pub(crate)`.
- **Each step ends green.** Plan must keep `cargo test` / `clippy` / `doc` clean per commit.
- **Don't speculate.** Within-system parallelism, reducer-phase parallelism, automatic Mutex elision, async/await — all explicitly out of scope. First cut covers cross-system parallelism only.

## Open decisions

### D1 — Threading runtime

The serial loop becomes a fan-out → join. Options:

- **Option A — `std::thread::scope`.** Stable since 1.63. Spawns one OS thread per `s.spawn` call; the scope joins automatically. Pure `std`. Borrowed data (e.g. `&World`) outlives the scope, so no `'static` requirement. Cost: thread spawn (~few µs on Linux) per system per tick. Fine when systems take ≥10–100µs each, wasteful when they take ≤1µs.
- **Option B — Custom thread pool.** Pre-spawn N worker threads; dispatch system work via channels. No per-tick spawn cost. ~hundreds of lines of careful code, plus a panic-aware shutdown story. Bigger maintenance burden.
- **Option C — Hand-rolled `std::thread::spawn` + join.** Identical perf to A but without scope-based borrow safety — closures must capture `Arc<World>` instead of `&World`. Worse ergonomics, same overhead.
- **Excluded — rayon, bevy_tasks.** External dependencies, ruled out by project constraint.

For a framework with at most ~10 systems per phase and "heavy" systems in the ≥100µs range (where overhead is negligible), A is the right tradeoff. If we later see real workloads where spawn cost dominates, B is an additive refactor — `Phase` could grow an optional `ThreadPool` field and keep `thread::scope` as the default. **Recommendation: A — `std::thread::scope`.**

### D2 — Granularity

- **Option A — Cross-system only.** Each system in a phase is a unit. The fan-out spawns one task per system. Trivial; biggest payoff for sims with many independent systems.
- **Option B — Within-system (entity-level).** A `Query::par_iter` adapter so a single system parallelizes over its matched entities. Useful for sims dominated by one heavy system. Larger surface — a new query API.
- **Option C — Both.** A + B.

A lands the principal win for sims with N independent systems and leaves the query API untouched. B is a follow-on the consumers can request once they have data on which path is the bottleneck.

**Recommendation: A — cross-system only this feature.** B is explicitly out of scope per the description's "Non-goals."

### D3 — Mut systems under parallel execution

Feature 4 left a subtle implementation question for this feature to resolve: can mut systems run in parallel?

The safety side is solved: D4 forbids two mut systems on the same `R` in one phase, so all mut-system write sets are disjoint within a phase. Their concurrent execution is semantically safe.

The structural side is the obstacle: `ErasedMutN::run` today takes `&mut World` (for the take/insert dance around `R`). `&mut World` cannot be shared across threads. Two paths to parallelize mut systems:

- **Path X — Pre-take all mut resources.** Before the parallel fan-out, take every mut resource out of the world into per-system owned slots. Hand each parallel task its own owned `R` bundle plus `&World`. After the fan-out, put resources back into the world. Lets mut systems run in parallel with read-only systems and with each other. Requires reshaping `ErasedMutSystem` into `take` / `run_taken` / `put_back` methods.
- **Path Y — Serialize mut systems before/after the parallel block.** Run mut systems sequentially first; then fan out read-only systems. Mut systems remain on the main thread with `&mut World`. Simpler — no `ErasedMutSystem` reshape. Loses parallelism for mut systems themselves, but mut systems are rare per phase (typically one or two) so the loss is small.

Path Y is the smaller, safer first cut. Path X is the right destination but adds an erasure-layer reshape (worth deferring until a real workload demands it).

There is one subtlety to call out: under Y, the relative order between mut systems and read-only systems becomes *deterministic implementation detail* (mut first, then reads). The user-facing contract from feature 4 D5 says "no order between systems in a phase" — so consumers should not rely on this internal ordering, and the framework reserves the right to change it (e.g. moving to Path X later). The phase-scope lock (D14) still fires if a read-only system reads a `&mut`-declared `R`, so the no-cross-talk contract holds regardless of order.

**Recommendation: Path Y — mut systems serial, read-only systems parallel.** Path X is a documented follow-on if a future workload makes it worth the erasure-layer reshape.

### D4 — Determinism / proposal ordering

After feature 4, `Phase::step` already collects per-system proposal batches into a `Vec<Vec<Proposal>>` in iteration order before reducing. Carrying that shape through to the parallel implementation gives determinism for free: each system writes to its own slot in a fixed-position vector; after the fan-out joins, the slots are read in registration order and flattened. The reducer then sees the same input it would have seen sequentially.

`LastWriteWins`, the per-type reducers, and the default-strategy resolution all see the same `Vec<ErasedChange>` in the same order they do today.

**Recommendation: per-system bucket collection in pre-allocated slots, concatenation in registration order, reduce/apply unchanged.** No non-deterministic mode in this feature.

### D5 — Default behavior

Parallel-by-default (bevy-style) or opt-in?

- **Parallel by default.** Maximum win for users who don't think about it. Cost: thread spawn overhead on every phase with ≥2 systems, even when they're each 1µs. The existing test suite (Conway, named-phases, etc.) would get measurably slower.
- **Opt-in.** Default is the current serial loop. A builder switch (e.g. `Phase::parallel()`) flips the phase to fan-out mode. Cost: requires the consumer to know they want it.

For a one-user framework where the tests are small and parallelism is a tool for specific workloads (the evolution sim's microbe phase, say), opt-in is the right default. The user opts in per phase, and reasoning about which phases benefit is part of the design they already do.

**Recommendation: opt-in via `Phase::parallel()`.** Defaults to serial; the existing serial code path stays the cheap default. Long-form alternative `Phase::with_parallelism(Parallelism::Threads)` is an over-engineered shape we don't need until there are multiple knobs.

### D6 — Configuration locus: `Phase` or `Schedule`

Where does the `parallel()` switch live?

- **On `Phase`.** Per-phase opt-in. Different phases in the same schedule can mix sequential and parallel. Aligns with feature 2's "each phase carries its own configuration" pattern (reducers, default strategy, mut systems all per-phase).
- **On `Schedule`.** Global switch — every phase runs the same way. Simpler API, less control.
- **Both.** Schedule sets the default; Phase can override.

Phase-level is consistent with the framework's existing pattern, and it's where you'd want the control anyway: a heavy phase parallelizes, a lightweight one doesn't pay the spawn cost. **Recommendation: on `Phase`.** No `Schedule`-level switch in this feature; if every phase wants parallelism, every phase carries `.parallel()`.

### D7 — Reducer phase parallelization

`Phase::step`'s reduce loop:

```rust
let resolved: Vec<_> = by_component
    .into_iter()
    .map(|((type_id, entity), changes)| { ... })
    .collect();
```

Each `(TypeId, EntityId)` group is independent; `par_iter` would work. Whether it's worth it depends on group count per tick and reducer cost. For a sim with 1000 entities each touched by 3 reducers, the per-group cost is single-digit nanoseconds — parallelism cost likely beats the gain. For a sim with 100K entities and a heavy custom reducer, parallelism could win.

This is a follow-on the description already calls out as separable. **Recommendation: serial reduce/apply in this feature.** Revisit if a real workload shows the reduce loop is hot.

### D8 — WASM compatibility

`std::thread::scope` requires `std::thread`, which is not available on `wasm32-unknown-unknown` by default (it requires `+atomics` and isn't on stable for that target). Consumers on wasm need the framework to compile and run, just sequentially.

- **Option A — `cfg(target_arch = "wasm32")` gate.** The parallel code path is compiled out on wasm; `Phase::parallel()` is still callable (no-op or compile-time pass-through) and `Phase::step` always runs serially on wasm.
- **Option B — `cfg(target_has_atomic = "ptr")` gate.** More precise — gates on whether atomics exist (the actual requirement for threading). Same effect for typical wasm targets.

A is simpler and matches the consumer's mental model ("wasm = no threads"). The `Phase::parallel()` setter compiles unconditionally; the *runtime* code path differs.

**Recommendation: A — `cfg(target_arch = "wasm32")` gate.** `Phase::parallel()` becomes a no-op on wasm (the setter exists, but `Phase::step`'s wasm code path ignores it and runs serially). Document the no-op in the setter's doc.

### D9 — Mutex elision (moot)

Feature 4 already eliminated the `FoodGrid` `Mutex` workaround by giving mut systems real `&mut R`. Description question 7's concern no longer exists.

**Confirmed out of scope.**

### D10 — System access declarations (mostly settled)

Description question 8 asked whether to add bevy-style per-system `Query<&A, &mut B>`-shaped access declarations to enable parallelism. Feature 4 settled the mut side: mut systems declare resources via `Phase::with_mut_system`. Read-only systems still take `&World` and the lock catches them at runtime.

For *this* feature, no new declarations are needed:
- Read-only systems share `&World` — always safe.
- Mut systems serialize against each other via Path Y (D3).
- The phase-scope lock (D14) catches any read-only system that touches a `&mut`-declared `R`.

If we later move to Path X (D3 follow-on), still no new declarations needed — the `resource_type_ids()` already on `ErasedMutSystem` is the existing access set.

**Confirmed: no new declarations.**

### D11 — Test coverage

The parallel mode must produce identical end-state to the serial mode. Coverage:

1. **Existing tests pass unchanged.** All 14 existing tests run on the serial code path (the default); none touch `Phase::parallel()`. No regression risk.
2. **Cross-mode equivalence test.** A new test file builds a schedule with several read-only systems, runs it once serially and once with `.parallel()`, and asserts the final world state matches. Same inputs → same outputs.
3. **Parallel-with-mut-system test.** A phase with one mut system and several read-only systems, `.parallel()` enabled, runs end-to-end and produces the expected state (the mut system runs first per Path Y, then read-only systems fan out).
4. **Parallel-with-locked-resource test.** A phase with a mut system on `R` and a read-only system that reads `R`, `.parallel()` enabled — the lock still fires and panics with the D14 message regardless of mode.
5. **Determinism test.** A parallel phase with multiple read-only systems all setting the same `(component, entity)` under `LastWriteWins` — assert the deterministic result holds across N runs (catches accidental order-dependent behavior).
6. **WASM smoke compile.** Not a runtime test; the CI gate is just that `cargo check --target wasm32-unknown-unknown` (manually verified, not in the normal test loop) compiles. Realistically: a `#[cfg(target_arch = "wasm32")]`-gated assertion that `Phase::parallel()` is a no-op on wasm, exercised when someone builds for wasm.
7. **`Phase::parallel()` is idempotent.** Calling twice produces the same effect as once. Small property test.

**Recommendation:** new file `tests/it-parallel-systems.rs` for 2–5 + 7. Test 1 is the existing suite continuing to pass; test 6 is a manual / CI concern, not a unit test.

## Sequencing notes / risk

Smaller change than features 2 or 4. Most of the safety story is already in place from feature 4:

- New pub(crate) parallel executor in (probably) `src/phase.rs` or a new `src/executor.rs`. The executor wraps `std::thread::scope` and runs a list of read-only `System`s in parallel, returning their `Vec<Vec<Proposal>>` in registration order.
- New `Phase` field `parallel: bool` (or an enum if we ever want more modes).
- New `Phase::parallel()` builder method.
- `Phase::step` branches on `parallel`. Serial path is the existing code; parallel path runs mut systems serially (Path Y) and then fans out read-only systems via the executor.
- `cfg(target_arch = "wasm32")` makes the parallel path call into the serial path instead.

**Public API delta:**
- **New:** `Phase::parallel()`.
- **Unchanged:** every existing type, trait, and method. System author API unchanged. Read-only system signature unchanged. Mut system signature unchanged. Existing tests pass without edits.

**Risk:** low. The parallel path is small; the determinism guarantee falls out of preserving per-system buckets in registration order; the lock from feature 4 catches any cross-talk regardless of order. The only nontrivial bit is the `thread::scope` borrow-checker dance (sharing `&World` across threads) which is well-supported by the API.

**Plan-level details (tracked here so `plan.md` doesn't miss them):**
- `Phase::parallel()` is `#[must_use]` like its siblings.
- `Phase::parallel()`'s doc covers: opt-in nature, the wasm no-op, the determinism guarantee, and the Path-Y serialization of mut systems (with a forward-compat note that the framework may parallelize mut systems in the future per D5 — "do not depend on the relative order between mut and read systems in a parallel phase").
- `Phase::step`'s `# Consistency` section gets one extra line: the lock from feature 4 still fires in parallel mode; the consistency invariant (resources restored on panic, lock released) still holds. `catch_unwind` happens around each parallel task's `s.spawn` body so a panic in one task doesn't poison the scope, and the first such panic is re-raised after the scope joins.

## What `plan.md` will contain

Assuming recommendations stand, `plan.md` lays out:

1. **Parallel executor + Phase field + setter.** Add a pub(crate) module (or inline function in `phase.rs`) that does the `thread::scope` fan-out for a slice of `Arc<dyn System>`. Add `parallel: bool` to `Phase` and the `Phase::parallel()` builder. Setter compiles on all targets; the executor body is `cfg`-gated to fall back to a serial iter on wasm.
2. **Phase::step branching.** In the entry-iteration loop, branch on `parallel`: serial path unchanged; parallel path runs the `PhaseEntry::Mut` entries first (sequentially, exactly as today), then collects the `PhaseEntry::Read` systems into a slice and dispatches to the parallel executor. Each parallel task is wrapped in `catch_unwind`; the first error is re-raised after the scope joins so the existing D16 consistency invariant continues to hold.
3. **Tests.** New `tests/it-parallel-systems.rs` covering D11's tests 2–5 + 7.
4. **Doc pass.** Documentation for `Phase::parallel()` per the plan-level details above. Extend `Phase::step`'s doc with one sentence on parallel mode.

Each step ends green under `cargo test`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo fmt --check`.
