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
- Reducers are order-independent (commutative) — see Constraint 2 below. The framework does not contractually order proposals between systems; reducer output depends on the *set* of inputs, not the order they arrived.

## Constraints that drive every decision below

1. **External dependencies stay minimal.** `CLAUDE.md` documents the project as "no external dependencies" today. A mature option like `rayon` is on the table for this feature if it clearly pays for itself, but the bar is high: adding a dep (and its transitive tree) should produce a meaningfully better outcome than a `std`-only solution at the framework's scale. Reweighed in D1.
2. **No order contract between systems or proposals.** Two systems in a phase may execute in any order; proposals from different systems may arrive at a reducer in any order. The framework therefore requires **reducers to be order-independent (commutative)** — given the same set of inputs in any order, they produce the same result. Order-independence is the user's responsibility for any reducer they register; in exchange, the framework gets to fan systems out without sorting. This is what makes parallel execution within a phase correctness-free.
3. **No regression for sequential consumers.** Existing tests must pass unchanged. Parallel mode must be opt-in or transparent — never break a working schedule by upgrading.

## Guiding principles in play

- **Minimum public surface.** Match existing builder style; no new public traits unless required.
- **Closed internals.** Executor machinery stays `pub(crate)`.
- **Each step ends green.** Plan must keep `cargo test` / `clippy` / `doc` clean per commit.
- **Don't speculate.** Within-system parallelism, reducer-phase parallelism, automatic Mutex elision, async/await — all explicitly out of scope. First cut covers cross-system parallelism only.

## Open decisions

### D1 — Threading runtime

The serial loop becomes a fan-out → join. With Constraint 1 relaxed, rayon is a genuine option alongside `std`. Reweighing:

- **Option A — `std::thread::scope`.** Stable since 1.63, pure `std`. One OS thread per `s.spawn` call; the scope joins automatically. Borrowed data (e.g. `&World`) outlives the scope, so no `'static` requirement. Cost: thread spawn (~few µs on Linux) per system per tick.
- **Option B — `rayon`.** Mature work-stealing thread pool. `par_iter` over the system list collapses the fan-out to one line. No per-tick spawn cost (pre-spawned workers shared across phases). Cost: external dep — rayon + crossbeam-deque + crossbeam-utils + crossbeam-epoch + a few transitive crates. Work-stealing is a real win when system durations are uneven.
- **Option C — Custom thread pool.** Pre-spawn N worker threads; dispatch system work via channels. Same perf shape as B but in-tree. Hundreds of lines of careful code (panic-aware shutdown, channel lifecycle). Hard to justify without a workload that pushes both A and B.
- **Option D — Hand-rolled `std::thread::spawn` + join.** Identical perf to A but without scope-based borrow safety — closures must capture `Arc<World>` instead of `&World`. Worse ergonomics, same overhead.

Trade-off at the framework's scale (original framing): with ~10 systems per phase and "heavy" systems in the ≥100µs range, A's per-tick overhead is ~50µs total — under 1% of a 60Hz tick. B's win over A is on the order of tens of microseconds per tick, paid for with rayon's transitive tree (~6–8 crates joining a project that currently has zero).

**Reweighing after D3 (Path X) and D7 (parallel_reduce):**

The number of `thread::scope` invocations per tick has grown. Worst-case for a schedule of 3 phases each with both `.parallel()` and `.parallel_reduce()` set: 6 scopes per tick. At ~5µs spawn × ~4 threads × 6 scopes = ~120µs of spawn overhead per tick (~0.7% of a 60Hz frame; ~12% of a 1000Hz tick). Rayon's pool reuses workers across all scopes — that overhead drops to ~0.

The *shape* of work has also shifted: D7's reduce loop is many small tasks with potentially uneven cost (cheap LWW groups mixed with heavy custom reducers). That is exactly where work-stealing wins over naive chunking — naive `iter().zip(chunks)` leaves tail-latency on the table when groups are uneven; rayon's `par_iter` rebalances automatically. System fan-out under D3 / Path X is the opposite — N tasks where N is small and one-task-per-system is the natural chunking — so the work-stealing argument is concentrated on the reduce loop, not on systems.

D2's DIY user-side parallelism also gets a transparent assist if the framework already pulls rayon: users can `views.par_iter()` without bringing their own dep.

So the case for rayon has genuinely strengthened. But the no-deps identity (Constraint 1) is not just an aesthetic preference — it is a value the project has maintained deliberately through four features, and rayon's tree (~6–8 crates including `crossbeam-deque`, `crossbeam-utils`, `crossbeam-epoch`, plus their transitive deps) is the largest single commitment the project would make.

**Recommendation: A — `std::thread::scope`, with rayon as an explicit upgrade trigger.**

Reasoning: the worst-case ~120µs/tick is the *upper* bound for a fully-opted-in schedule; realistic uses will mix parallel and serial phases. The reduce-loop tail-latency argument is real but conditional on heavy uneven reducers — which is a workload pattern, not a default. Users with such a workload have two outs: (1) write their reducers to be cheap-and-uniform if they care about parallel_reduce perf, or (2) opt out of `.parallel_reduce()` and process heavy reduction in their own user-side scope (rayon or otherwise).

The swap A → B remains additive: `Phase::parallel()` and `Phase::parallel_reduce()` don't expose the executor identity, so a future feature can rip out the `thread::scope` calls and substitute `par_iter` without touching the public surface or any consumer.

**Explicit upgrade trigger** (so this doesn't drift): if profiling on a real workload shows >5% wall-clock time in `std::thread::spawn`-attributed syscalls *or* if a parallel_reduce workload shows tail-latency >2x the mean group time, that is the cue to file the rayon swap as a follow-on feature. Until then, std::thread::scope is the chosen executor.

**Estimated migration cost (so future-us doesn't re-derive it):**

- `Cargo.toml`: +1 line (`rayon = "1"`).
- Executor module: net *shorter* — `par_iter` collapses the `scope` / `spawn` / `handle.join()` dance. ~30 lines deleted, ~10 added, all within the pub(crate) executor.
- Per-task `catch_unwind(AssertUnwindSafe(...))` wrapper: unchanged (it lives around the user's closure, executor-agnostic).
- Disjoint mutable slot borrow: same shape (`iter_mut().zip` → `par_iter_mut().zip`); rayon enforces the same `Send`/`Sync` disjointness.
- Public API: unchanged. `Phase::parallel()` and `Phase::parallel_reduce()` do not expose the executor identity.
- Tests: unchanged. They assert end-state, not executor identity.
- Behavioral nuances: rayon's first-panic aborts par_iter eagerly; with std we let all spawns run and re-raise the first error after join. We already catch per-task, so the D11 #6 panic-safety test passes either way. Pool sizing differs — rayon defaults to `num_cpus()` globally and reuses workers across all scopes; std::thread::scope spawns N per call. Both correct; rayon is the cheaper of the two under repeated invocation.

Effort: one commit, roughly an hour including a dep-tree audit and re-running the full test suite. The post-flip code is shorter and clearer than the pre-flip code.

This bounded migration cost is the strongest argument for starting with std::thread::scope: the cost of being wrong is small and recoverable. C/D are not pursued.

### D2 — Granularity

- **Option A — Cross-system only.** Each system in a phase is a unit. The fan-out spawns one task per system. Trivial; biggest payoff for sims with many independent systems.
- **Option B — Within-system (entity-level).** A `Query::par_iter` adapter so a single system parallelizes over its matched entities. Useful for sims dominated by one heavy system. Larger surface — a new query API.
- **Option C — Both.** A + B.

A lands the principal win for sims with N independent systems and leaves the query API untouched. B is a follow-on the consumers can request once they have data on which path is the bottleneck.

**Recommendation: A — cross-system only this feature.** B is explicitly out of scope per the description's "Non-goals."

**If a user needs entity-level parallelism today** (without waiting for B): the pieces are already in place.

1. Collect query results into an owned snapshot: `let views: Vec<_> = world.query().with::<C>().into_iter().collect();`. Each view borrows `&'world` into the world; `Component: Send + Sync` makes those references shareable across threads.
2. Chunk the snapshot and dispatch parallelism — `std::thread::scope` over `views.chunks(n)` (`std`-only), or `views.par_iter()` if the user has chosen to bring rayon as a *consumer* dep (their crate, not the framework). The world is `Sync` for the same reasons that justify D1's scope, so `&World` is shareable into the inner scope as well.
3. Each parallel task builds a *local* `Proposals` via `Proposals::new()` + `push`. The system finishes by flattening per-chunk `Proposals` with `extend` (concat order doesn't matter — `Proposals` is an unordered bag per D12).

Nothing in the framework needs to change to support this; the user's system body just returns the merged `Proposals` like any other. The `Proposals` newtype (D12) is exactly the bag shape that makes the merge step trivial. If a built-in `Query::par_iter` adapter ever lands (description's follow-on), it is strictly an ergonomic shortcut over this pattern, not a new capability.

### D3 — Mut systems under parallel execution

Feature 4 left a subtle implementation question for this feature to resolve: can mut systems run in parallel?

The safety side is solved: feature 4 D4 forbids two mut systems on the same `R` in one phase, so all mut-system write sets are disjoint within a phase. Their concurrent execution is semantically safe. `Resource: Send + Sync` is already required, so the resources themselves are thread-shareable.

The structural side is the obstacle: `ErasedMutN::run` today takes `&mut World` (for the take/insert dance around `R`). `&mut World` cannot be shared across threads. Two paths to parallelize mut systems:

- **Path X — Pre-take all mut resources, fan out everything.** Before the parallel fan-out, the executor takes every mut-declared resource out of the world into per-system owned slots. Each parallel task receives `&World` plus a disjoint `&mut`-to-its-slot. All systems — mut and read-only — run concurrently. After the fan-out joins, the executor walks the slots and puts each resource back into the world. Requires reshaping the sealed `ErasedMutSystem` trait into `take_resources` / `run_taken` / `put_back` methods.
- **Path Y — Serialize mut systems before the parallel block.** Run mut systems sequentially first; then fan out read-only systems. Mut systems remain on the main thread with `&mut World`. Simpler — no `ErasedMutSystem` reshape. Loses parallelism for mut systems themselves, *and* blocks every read-only system from running while any mut system is running.

**Decision: Path X.** Mut systems typically own the heavy state in a phase (a spatial-grid update, a tick of an owned simulation table, the evolution sim's `FoodGrid`) and are usually the longer-running systems. Serializing them under Y leaves the bigger win on the table: wall-clock under Y is `mut_sum + max(read_times)`; under X it is `max(mut_max, read_max)`. For the canonical "one heavy mut system + several lighter reads" shape, the difference is approximately `mut_time` per tick — exactly the cost this feature is trying to attack.

**Implementation shape:**

- The sealed `ErasedMutSystem` trait (`src/erased.rs`) grows three methods in place of today's single `run`:
  - `take_resources(&self, world: &mut World) -> Box<dyn Any + Send>` — pulls this system's mut resources out of the world into an opaque owned bag.
  - `run_taken(&self, world: &World, taken: &mut dyn Any, phase_name: &str) -> Proposals` — runs the user's closure with `&World` and the unpacked `&mut R` references derived from the bag.
  - `put_back(&self, world: &mut World, taken: Box<dyn Any + Send>)` — returns the resources to the world.
  
  Each `ErasedMutN<R1..Rn, F>` knows its arity and types statically, so it downcasts the bag internally. The public surface (the user's `|world: &World, counter: &mut Counter| -> Proposals` closure shape) is unchanged.
- The executor's flow:
  1. Walk all mut systems in registration order, calling `take_resources`. Collect into `Vec<Box<dyn Any + Send>>` (one slot per mut system).
  2. Enter `std::thread::scope`. For each parallel task — mut and read alike — `spawn` a closure capturing `&World` (always shareable) plus, for mut systems, a disjoint `&mut Box<dyn Any + Send>` obtained via `iter_mut().zip(...)`.
  3. After join, walk the slots and call `put_back` for each.
- Panic safety: `catch_unwind` moves from inside `ErasedMutN::run` to around each spawn body in the executor. On panic the slot still owns its (possibly partially mutated) resource — `put_back` runs unconditionally for every slot before any panic is re-raised. The D16 consistency invariant carries over unchanged: the framework's structural state (all resources present, lock released) is consistent on panic, even if the user's data is logically inconsistent.
- The phase-scope lock from feature 4 D14 still fires if a read-only system tries to read a `&mut`-declared `R`. Under Path X the resource is physically absent from the world during fan-out (not just locked), but the lock catches the access first so the panic message is unchanged.

**Cost:** the `ErasedMutSystem` reshape is bounded — it's a sealed trait, the only impls are the 4 arities of `ErasedMutN` in `src/erased.rs`, and the public closure-side API stays the same. Worth one commit on its own before the executor work lands.

### D4 — Proposal collection shape

Per Constraint 2, reducers are order-independent — the framework owes no contractual order between systems' contributions. That frees the implementation to pick the most convenient shape:

- **Option A — Per-system buckets in pre-allocated slots, concatenated after join.** Natural shape; serial mode already produces a `Vec<Vec<Proposal>>` in iteration order. Each parallel task writes its own owned slot — no synchronization needed during the fan-out. After join, slots are flattened in registration order. The registration order is incidental (a convenient way to walk the slots), not a contract.
- **Option B — Concurrent push into a shared `Mutex<Vec<Proposal>>`.** Smaller per-task allocation; introduces lock contention on every proposal emission. No correctness gain.
- **Option C — Lockless concurrent collector (e.g. per-thread thread-local accumulators).** More machinery for no correctness gain.

A is the simplest, matches the serial path exactly, and avoids any cross-thread synchronization during the hot fan-out. The reduce/apply pipeline downstream is unchanged.

**Recommendation: A — per-system buckets, flattened in registration order after join.** The flatten order is implementation convenience, not a guarantee; reducers must remain order-independent (Constraint 2).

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

Each `(TypeId, EntityId)` group is independent — different components on different entities, no shared mutable state across groups. The group call is a type-erased reducer fn pointer + the group's `Vec<ErasedChange>` + the current value in the world. `Reducer<C>: Send + Sync` is already required, so reducers are thread-shareable; `World: Sync`, so per-task current-value reads are safe.

With D3 / Path X landing the `std::thread::scope` machinery anyway, opt-in reduce parallelism is a small additive step rather than a separate effort. The follow-on framing from the previous D7 stands only if we *also* deferred the system fan-out; since we are not, deferring just reduce parallelism leaves a knob the user might reasonably want.

**Cost/benefit cliff** — and crucially, *different* from system fan-out's cliff:

- 1000 entities × 3 reducers = ~3000 groups, each call single-digit ns — parallelism cost dominates. Net regression.
- 100K entities, or a heavy custom reducer — parallelism wins meaningfully.
- A worked example: a phase with 3 systems × 100µs each + 300 light-reducer groups. Parallel systems wins ~200µs; parallel reduce loses ~20µs (scope spawn cost > 1.5µs of serial reduce work). Same phase, opposite verdicts.

That asymmetry argues against coupling the two axes into one switch. API options:

- **Option A — Unified `Phase::parallel()` covers both.** One knob. Simple. But for any phase where the two cliffs disagree, the user gets the wrong answer on one axis with no way to opt out.
- **Option B — Separate switches: `Phase::parallel()` (systems) + `Phase::parallel_reduce()` (reduce loop).** Two orthogonal `#[must_use]` builders, both default off, both compose with each other. Slightly more API surface; matches the framework's per-knob builder pattern.
- **Option C — Defer entirely.** The shape the previous D7 had. Cheap now to skip, but means a future feature with a re-touch of `Phase::step` to add the reduce switch.

**Recommendation: B — separate switches.** The two parallelization axes have different cost cliffs; coupling them creates a regression risk that no single user signal can resolve. `Phase::parallel_reduce()` is `#[must_use]`, defaults off, and lights up the same `thread::scope` executor against the `by_component` groups when set. The four valid combinations (neither / systems only / reduce only / both) all make sense for some workload.

**Implementation note:** the reduce loop becomes a `std::thread::scope` fan-out over the `by_component` groups (collected into a `Vec<((TypeId, EntityId), Vec<ErasedChange>)>` first so the scope has a slice to walk with `iter().zip(...)`). Per-group output is a `(TypeId, EntityId, Option<AnyComponent>)`, collected after join and fed to the apply step exactly as in serial mode. No order between groups; no shared mutable state; `catch_unwind` wraps each spawn body consistent with D3's executor.

### D8 — WASM compatibility (dropped)

Per the constraint update, WASM is not a supported target for this framework. The parallel code path can call `std::thread::scope` unconditionally — no cfg-gates, no wasm no-op, no special-casing in `Phase::parallel()`.

**Confirmed out of scope.**

### D9 — Mutex elision (moot)

Feature 4 already eliminated the `FoodGrid` `Mutex` workaround by giving mut systems real `&mut R`. Description question 7's concern no longer exists.

**Confirmed out of scope.**

### D10 — System access declarations (settled)

Description question 8 asked whether to add bevy-style per-system `Query<&A, &mut B>`-shaped access declarations to enable parallelism. Feature 4 settled the mut side: mut systems declare their resources via `Phase::with_mut_system`. Read-only systems still take `&World` and the lock catches them at runtime.

For *this* feature, no new declarations are needed:
- Read-only systems share `&World` — always safe.
- Mut systems are disjoint by D4 (no two mut systems share an `R` in a phase); the executor takes each system's declared resources up front (per D3 / Path X) using the existing `resource_type_ids()` on `ErasedMutSystem` as the access set.
- The phase-scope lock (feature 4 D14) catches any read-only system that touches a `&mut`-declared `R`.

**Confirmed: no new declarations.**

### D11 — Test coverage

The parallel mode must produce the same end-state as the serial mode for any order-independent reducer. Coverage:

1. **Existing tests pass unchanged.** The existing test suite runs on the serial code path (the default); none touch `Phase::parallel()`. No regression risk.
2. **Cross-mode equivalence test.** A new test file builds a schedule with several read-only systems, runs it once serially and once with `.parallel()`, and asserts the final world state matches. Same inputs → same outputs.
3. **Parallel-with-mut-system test.** A phase with one or more mut systems and several read-only systems, `.parallel()` enabled, runs end-to-end and produces the expected state (per Path X, all systems run concurrently — the executor takes mut resources before fan-out and puts them back after).
4. **Parallel-with-locked-resource test.** A phase with a mut system on `R` and a read-only system that reads `R`, `.parallel()` enabled — the lock still fires and panics with the D14 message regardless of mode.
5. **Order-independent reducer equivalence test.** A parallel phase with multiple read-only systems all proposing changes to the same `(component, entity)` under an order-independent reducer (e.g. sum or max). Assert serial-mode and parallel-mode end states match, and that the parallel result is stable across N runs.
6. **Path-X panic-safety test.** A parallel phase with two mut systems on different resources; one of them panics. Assert: the panic propagates out of `Phase::step`, *both* mut resources are present in the world after the unwind (put-back ran for all slots), the phase-scope lock is released, and subsequent `Phase::step` calls work. This is the D16 consistency invariant applied to the Path-X executor.
7. **`Phase::parallel()` is idempotent.** Calling twice produces the same effect as once. Small property test.
8. **`Phase::parallel_reduce()` equivalence test.** Same shape as test 2 but with `.parallel_reduce()` instead of `.parallel()`: serial-mode end state equals parallel-reduce-mode end state for the same schedule. Plus a combined-mode test where both `.parallel()` and `.parallel_reduce()` are set and the end state still matches serial.
9. **`Phase::parallel_reduce()` is idempotent.** Mirrors test 7.

**Recommendation:** new file `tests/it-parallel-systems.rs` for 2–9. Test 1 is the existing suite continuing to pass.

### D12 — Type-level signal for unordered collections

Constraint 2 makes "no order between proposals or changes" a binding contract. Two API sites lie about this today:

- `System::run(&World) -> Vec<Proposal>` (`src/system.rs:12`)
- `Reducer<C>::reduce(current: Option<&C>, changes: Vec<ComponentChange<C>>) -> Option<C>` (`src/reducer.rs:14`) — and the existing doc literally says *"given in system order"* (`src/reducer.rs:11`), which Constraint 2 invalidates.

The doc on the reducer must be fixed regardless. The open question is whether the *types* should also carry the signal.

- **Option A — Doc fix only.** Keep `Vec<Proposal>` / `Vec<ComponentChange<C>>`. Update the reducer doc to "in arbitrary order; reducers must be order-independent — see Constraint 2." Aligns with Rust convention — std uses `Vec<(K, V)>` to represent collected `HashMap` entries even though their iteration order is unspecified; no canonical unordered-bag type exists. Zero migration cost.
- **Option B — Newtype `Proposals` / `Changes<C>`.** Each `Vec` site gets a wrapper type. Exposes `push` / `extend` / `iter` / `into_iter` / `len` / `is_empty`; deliberately *not* `Index`, `sort()`, or `[i]`. `set[0]` becomes a compile error; the speed bump nudges authors toward iterator-based use. Naming: not `Set` (set ≠ multiset — see "Why not `HashSet`" below); `Proposals` matches the framework's existing minimal-plural naming (`Resources`, `Schedule`), `Changes<C>` mirrors on the reducer side.
- **Option C — `HashSet<Proposal>` / `HashSet<ComponentChange<C>>`.** Considered and rejected.

**Why not `HashSet`** (so future-us doesn't relitigate):
1. Items aren't `Hash + Eq`. `Proposal::set` and `Proposal::spawn` carry type-erased payloads (`Box<dyn Any>`). `Any` doesn't carry `Hash`/`Eq`. Forcing `Component: Hash + Eq` is a meaningful new tax for no payoff (see #2).
2. Set semantics drop multiplicity, but the framework needs multiplicity:
   - Two systems each emitting `Proposal::spawn(bundle)` must produce two entities.
   - Two systems each emitting `Set(e, +1)` under a `sum` reducer must add 2, not 1.
   - The framework cannot ask "is your reducer idempotent?" — Constraint 2 requires order-independence, not idempotence.

The contract is *unordered multiset (bag)*, not *set*. `Vec<T>` is the de-facto bag in Rust because std offers no canonical multiset type, and a `HashSet` would actively break the framework's semantics. So the real fork is A vs B.

**Recommendation: B — `Proposals` and `Changes<C>` newtypes.** Consistent with the framework's existing type-discipline philosophy (sealed `EntityId`, closed `Proposal` internals, `ComponentBundle` builder, sealed `ErasedMutSystem`). This feature is the moment that makes the order-independence contract binding; doing the rename now lands the type-level signal alongside the contract, rather than as a second migration later. The newtype is a speed bump rather than a wall — `into_iter().enumerate()` still hands you an order — but it removes the casual `[0]` / `sort()` foot-guns and the names communicate intent.

Cost: bounded. The trait sites + their blanket `Fn` impls in `src/system.rs` and `src/reducer.rs`, plus every system / reducer in the existing tests. No external consumers exist.

**Plan-level details for D12:**
- New `pub struct Proposals { items: Vec<Proposal> }` in `src/proposal.rs` (next to `Proposal`). API: `Proposals::new()`, `Default`, `push`, `extend<I: IntoIterator<Item = Proposal>>`, `len`, `is_empty`, `iter`, `IntoIterator for Proposals`, `IntoIterator for &Proposals`, `FromIterator<Proposal>`. No `Index`, no `sort`, no `Deref<Target = Vec<_>>`.
- New `pub struct Changes<C: Component> { items: Vec<ComponentChange<C>> }` in `src/component.rs` (next to `ComponentChange`). Same shape as `Proposals`.
- `System::run` returns `Proposals`. Blanket impl on `Fn(&World) -> Proposals`. Existing closure systems get a small touch: build a `Proposals` via `Proposals::new()` + `push` / `extend`, or use `FromIterator` via `.collect()`.
- `Reducer<C>::reduce` takes `Changes<C>`. Blanket impl on matching closures. Doc loses "given in system order" and gains a pointer to Constraint 2.
- The framework-internal `ErasedChange` / `Vec<ErasedChange>` machinery in `src/erased.rs` is unchanged — the type-erasure layer is an internal detail and the bag shape only matters at the public boundary.
- Re-export `Proposals` and `Changes` from the prelude alongside `Proposal` and `ComponentChange`.

## Sequencing notes / risk

Most of the safety story is already in place from feature 4. The new work for this feature:

- D12 lands the `Proposals` and `Changes<C>` newtypes — two separate commits landed before the parallel executor, so the executor work builds on the renamed types directly.
- The sealed `ErasedMutSystem` reshape (per D3 / Path X): split `run` into `take_resources` / `run_taken` / `put_back`, update all four arities of `ErasedMutN`. Sealed trait so no consumer impact; the user's closure signature is unchanged. One commit on its own — keeps the executor commit focused.
- New pub(crate) parallel executor in (probably) `src/phase.rs` or a new `src/executor.rs`. The executor wraps `std::thread::scope` and runs **all** systems — mut and read — concurrently, returning their per-system `Proposals` flattened in registration order (per D4 / D12). For mut systems it walks the slots calling `take_resources` before fan-out and `put_back` after join. A second helper in the same module runs the `by_component` reduce groups through `thread::scope` for `parallel_reduce`.
- Two new `Phase` fields: `parallel: bool` (systems fan-out) and `parallel_reduce: bool` (reduce loop). Independently set.
- Two new `Phase` builder methods: `parallel()` and `parallel_reduce()`. Both `#[must_use]`, both default off, both compose.
- `Phase::step` branches on each flag. The four combinations (neither / systems only / reduce only / both) all valid; the serial branch is the existing code.

**Public API delta:**
- **New:** `Phase::parallel()`, `Phase::parallel_reduce()`, `Proposals`, `Changes<C>` (per D12).
- **Changed:** `System::run` returns `Proposals` instead of `Vec<Proposal>`; `Reducer<C>::reduce` takes `Changes<C>` instead of `Vec<ComponentChange<C>>`. Both with blanket `Fn` impls preserved, so closure-style authoring stays the same shape — only the inner builder calls change (`Vec::new` → `Proposals::new`).
- **Unchanged:** every other existing type, trait, and method. Read-only system signature *shape* unchanged (`Fn(&World) -> Proposals` instead of `Fn(&World) -> Vec<Proposal>`). Mut system signature unchanged at the user level. Phase / Schedule public API unchanged apart from the two new builders. The sealed `ErasedMutSystem` reshape is an internal-only change.

**Risk:** moderate. Bigger than Y because of the `ErasedMutSystem` reshape, but bounded: the trait is sealed, four impls, and the public closure surface is unchanged. Correctness rests on (a) the order-independence contract for reducers (Constraint 2), (b) D4's disjoint-mut-resources guarantee, (c) the take/put-back consistency invariant. The `thread::scope` borrow-checker dance is well-supported. `parallel_reduce` reuses the same machinery — adds a small parallel loop in the reduce step, no new safety story. The D12 rename is bounded — limited test-file touches, no external consumers.

**Plan-level details (tracked here so `plan.md` doesn't miss them):**
- `Phase::parallel()` and `Phase::parallel_reduce()` are both `#[must_use]` like their siblings.
- `Phase::parallel()`'s doc covers: opt-in nature, the order-independence requirement on reducers (Constraint 2, with a pointer to it), and the fact that *all* systems — mut and read alike — run concurrently under Path X. No order between systems is guaranteed.
- `Phase::parallel_reduce()`'s doc covers: opt-in nature, the cost cliff (small reducers/few groups will regress; large reducer counts win), the orthogonality to `parallel()` (use either, both, or neither), and the no-shared-state guarantee that makes it safe.
- `Phase::step`'s `# Consistency` section gets one extra paragraph for parallel mode: take/put-back happens around the `thread::scope` block for systems; `catch_unwind` wraps each spawn body in both the systems scope and the reduce scope so a panic in one task doesn't poison the scope; put-back runs unconditionally for every slot before any panic is re-raised; the phase-scope lock (D14) is released on unwind exactly as in feature 4. The D16 consistency invariant holds end-to-end.
- The `ErasedMutSystem` reshape preserves the existing panic-safety story: the slot's `Option<R>` (or its Path-X equivalent — a `Box<dyn Any + Send>` wrapping the resources) retains whatever value the user's closure had at the panic point, and `put_back` returns it to the world.

## What `plan.md` will contain

Assuming recommendations stand, `plan.md` lays out:

1. **D12 — `Proposals` newtype + `System` migration.** Add `pub struct Proposals` in `src/proposal.rs` per the D12 plan-level details. Update `System::run`'s return type and its blanket `Fn` impl to use `Proposals`. Migrate every system in the existing test suite to construct `Proposals` instead of `Vec<Proposal>`. Re-export from prelude. One commit; ends green.
2. **D12 — `Changes<C>` newtype + `Reducer` migration.** Add `pub struct Changes<C>` in `src/component.rs`. Update `Reducer::reduce`'s parameter and its blanket impl to take `Changes<C>`. Update the doc to drop "given in system order" and point at the order-independence requirement. Migrate every reducer in the existing test suite. Re-export from prelude. One commit; ends green.
3. **D3 — `ErasedMutSystem` reshape for Path X.** Split the sealed `ErasedMutSystem::run` into `take_resources` / `run_taken` / `put_back`. Update all four `ErasedMutN` arities to implement the new methods over a `Box<dyn Any + Send>` slot. `Phase::step` still calls a single helper sequentially per mut system (take + run_taken + put_back) so behavior is unchanged in serial mode — the new methods are wired in but no parallelism yet. One commit; ends green.
4. **Parallel executor + Phase fields + setters.** Add a pub(crate) module (or inline function in `phase.rs`) that exposes two helpers: a systems-fan-out (`thread::scope` over `Arc<dyn System>` + take/put-back for mut systems) and a reduce-fan-out (`thread::scope` over the collected `by_component` groups). Add `parallel: bool` and `parallel_reduce: bool` to `Phase` and the `Phase::parallel()` / `Phase::parallel_reduce()` builders. Helpers not yet wired into `Phase::step`. One commit.
5. **Phase::step branching.** In the entry-iteration loop and the reduce step, branch on each flag. Systems branch (per `parallel`): serial path unchanged; parallel path takes all mut resources, dispatches mut + read concurrently, puts mut resources back after join. Reduce branch (per `parallel_reduce`): serial path unchanged; parallel path collects `by_component` into a slice and dispatches into the reduce-fan-out helper. Each parallel task is wrapped in `catch_unwind`; put-back runs for every slot before any panic is re-raised so the D16 consistency invariant continues to hold. One commit.
6. **Tests.** New `tests/it-parallel-systems.rs` covering D11's tests 2–9. One commit.
7. **Doc pass.** Documentation for `Phase::parallel()` and `Phase::parallel_reduce()` per the plan-level details above. Extend `Phase::step`'s doc with the new parallel-mode consistency paragraph. One commit.

Each step ends green under `cargo test`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo fmt --check`.
