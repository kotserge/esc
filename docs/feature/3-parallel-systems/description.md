# Feature - Description: Parallel system execution

## Problem

Every system in a `Schedule` runs sequentially today (`src/schedule.rs:88-93`):

```rust
let batches: Vec<Vec<Proposal>> = self
    .systems
    .iter()
    .map(|system| system.run(world))
    .collect();
```

This is the only obvious serial bottleneck in a pipeline that was otherwise designed for parallelism. Every system already takes `&World` and returns `Vec<Proposal>` — the read-only-collect-then-reduce shape means systems share an immutable snapshot of the world and produce isolated output. There is no shared mutable state to synchronize. Two systems running concurrently on the same `&World` cannot collide on writes (they don't write) and cannot collide on reads (reads are shareable).

The evolution simulation and the Conway test both have 5–8 systems per tick. On a multi-core machine, today's serial execution leaves the wall-clock time of a tick equal to the *sum* of system times, when it could approach the *max*. For sims that get system-bound (the evolution sim already does once microbe count grows), that's a 3–6× headroom left on the table.

A secondary friction: interior-mutable resources (e.g. the evolution simulation's `FoodGrid { cells: Mutex<HashMap<...>> }`) carry a `Mutex` not because contention is expected but because `Resource: Send + Sync` requires it and systems can't otherwise mutate shared state from `&World`. With a scheduler that proves systems don't conflict at registration time, the lock could be elided for resources accessed by a single system per tick — a small win on top of the bigger one.

## What we want

Within a single `Schedule::step`, run systems concurrently when their effects don't conflict. The proposal/reducer model already gives us most of the proof: every system writes only to its returned `Vec<Proposal>`, which the schedule owns. Reads are over `&World`, which is shareable across threads (`World: Sync` already holds — every `Resource` is `Send + Sync`).

Sketch of the contract:

- The author of a system writes the same `fn(world: &World) -> Vec<Proposal>` they write today.
- The schedule decides — once, at registration — which systems can run concurrently. The runtime execution shape is hidden from the author.
- Reducer phase stays serial (or parallelizes per `(TypeId, EntityId)` group as a separate concern).
- Single-threaded fallback exists for environments that can't or don't want to thread (wasm, debugging).

The win lands automatically for any existing schedule — no system author edits, no per-call-site changes. Just faster `Schedule::step`.

## What stays the same

- The system author API: `fn(world: &World) -> Vec<Proposal>`. No `&mut`-style signatures, no per-system access declarations.
- Proposal application order, despawn-before-reduce-before-spawn, default strategy lookup — all of `Schedule::step`'s post-collect logic is unchanged.
- Per-tick determinism for a fixed seed (see open question on ordering below).
- The `Resource: Send + Sync` requirement.

## Open design questions (for research)

These need to be resolved before any code moves.

1. **Threading runtime.** Three reasonable choices, in increasing complexity:
   - **`rayon`**: small dep, mature, work-stealing. `par_iter` over the system list is one line. Standard answer for CPU-bound Rust.
   - **`bevy_tasks`**: lighter and more configurable than rayon, but pulls in a non-trivial subset of bevy. Probably overkill for esc.
   - **Custom thread pool**: zero extra dep, full control, real work to build and maintain. Hard to justify unless we have specific requirements rayon can't meet.

   No-opinion option: the schedule takes a `ThreadPool` (or similar trait object) at registration, callers plug one in. Defers the choice without committing.

2. **Granularity.** Two levels of parallelism are available:
   - **Across systems** (`par_iter().map(|system| system.run(world))`): trivial, biggest payoff for sims with many independent systems.
   - **Within a system** (a `par_iter` adapter on `Query` so a single system parallelizes over its matched entities): useful for sims dominated by one heavy system (e.g. food growth touching every cell). Bigger API change.

   First-cut should land cross-system; within-system can come later.

3. **Determinism.** With cross-system parallelism, the *order* in which proposals from different systems arrive at `by_component` is non-deterministic. For `LastWriteWins` (the default strategy), order matters — the last `Set` wins. We need either:
   - **Deterministic ordering**: collect proposals into a fixed per-system bucket, then concatenate in registration order before reducing. Adds a small overhead but preserves determinism. Recommended default.
   - **Non-deterministic**: faster, breaks reproducibility. Probably opt-in.

4. **Default behavior.** Parallel-by-default, or opt-in via `Schedule::with_parallelism(...)` / `Schedule::parallel()`? Bevy parallelizes by default; opting out is a global flag. Esc could go either way.

5. **Reducer phase.** Currently serial:
   ```rust
   let resolved: Vec<_> = by_component.into_iter().map(|((type_id, entity), changes)| { ... }).collect();
   ```
   Each `(TypeId, EntityId)` group is independent — could be `par_iter()`'d as well. Whether it's worth it depends on how many groups exist per tick. Treat as a follow-on optimization, not part of the first cut.

6. **Wasm compatibility.** The wasm target (the evolution simulation, the Conway test, traffic-simulation) is single-threaded today. A parallel scheduler must compile on wasm even if it doesn't parallelize there. Likely shape: cfg-gated `par_iter` that falls back to serial `iter` on wasm.

7. **Resource `Mutex` elision.** The evolution simulation's `FoodGrid` carries a `Mutex` only because `Resource: Send + Sync` requires it and the system mutates via interior mutability. If the scheduler can prove a resource is accessed by only one system per tick, the lock is dead weight. Is automatic elision in scope, or a follow-on (perhaps tied to lifecycle events / change detection — see `docs/feature/2-lifecycle-events`)?

8. **System access declarations.** Bevy parallelizes by declaring per-system component-access sets (`Query<&A, &mut B>` → reads A, writes B) and proving disjointness. Esc systems are uniformly "reads everything, writes nothing" today, so the proof is trivial — but it also means there's nothing to parallelize *against* (no two systems are ever in conflict). Future systems that mutate resources via interior mutability change that. Do we want per-system access declarations now (forward-compatible), or wait until they're needed?

9. **Test coverage.** How do you prove "no regression in result" when parallel execution is intentionally non-deterministic in some configurations? Likely: run each integration test twice (serial + parallel) and assert the same end state; for `LastWriteWins`-determinism tests, run only in the deterministic configuration.

## Non-goals

- **Async / `await`.** Pure CPU parallelism only. No futures, no executor.
- **Distributed execution.** Single process.
- **Per-system thread affinity / priorities.** Out of scope; rayon (or whatever) decides.
- **Lifecycle events / change detection.** Separate feature (`docs/feature/2-lifecycle-events`); composes cleanly with this one but lands independently.
- **A built-in `SpatialGrid<T>` resource.** Out of scope for parallelism, and out of scope for esc in general — domain-specific structures live in consumer crates.
- **Within-system entity-level parallelism.** Cross-system first; entity-level is a follow-on once cross-system is proven.
