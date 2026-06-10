# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Commands

- Build: `cargo build`
- Test (all): `cargo test`
- Single test: `cargo test --test it-conway-game-of-life blinker_oscillates_with_period_two`
- Lint: `cargo clippy --all-targets -- -D warnings`
- Docs: `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`
- Format: `cargo fmt`

Rust edition 2024. Production dependency: `rayon` (powers the work-stealing pool behind `Phase::parallel()` / `Phase::parallel_reduce()`; see `docs/migration/1-parallelism-regression/` for why it was adopted). Dev dependency: `criterion` (benchmark harness; see `benches/README.md`).

## Architecture

The project is an ECS variant whose distinguishing feature is **proposal-based mutation with per-component reducers**. (The crate name `esc` is a working title — a typo of "ECS" that stuck; not an acronym.) Understanding this flow is the key to working in this repo:

1. **Systems are read-only.** `System::run(&World) -> Proposals` — a system never mutates the world. It inspects it via `world.query()` and emits `Proposal`s, built via the constructors `Proposal::set` / `Proposal::remove` / `Proposal::spawn(bundle)` / `Proposal::despawn`. `Proposal`'s internals are private; users construct and the scheduler matches. `Proposals` is an unordered-bag newtype around `Vec<Proposal>`.
2. **Phase collects proposals from all systems in the phase**, then buckets `Set`/`Remove` proposals by `(TypeId, EntityId)`.
3. **Reducers resolve conflicts.** For each `(component_type, entity)` group, the registered `Reducer<C>` collapses the `Changes<C>` (an unordered-bag newtype over `ComponentChange<C>`, plus the current value) into the next value. Reducers are registered per component type on the phase via `Phase::with_reducer::<C, _>(...)`. A phase with no registered reducer for a component falls back to its `DefaultStrategy` (e.g. `LastWriteWins`) if one is set; otherwise `Phase::step` panics naming the type. Reducers must be commutative — no order is guaranteed between systems' contributions.
4. **Mutation is applied sequentially after reduction.** Spawns happen last; despawns are processed before reduction so proposals targeting despawned entities are dropped.

Phases run sequentially within a `Schedule`. Within a phase, systems run sequentially by default; opt in to concurrent system execution via `Phase::parallel()` and concurrent reducer fan-out via `Phase::parallel_reduce()`. Both flags are off by default, compose orthogonally, and dispatch through `rayon`'s work-stealing pool. `Send + Sync` bounds on `System` / `Component` / `Reducer` make this dispatch safe.

### Module layout

Modules under `src/` are private; the public surface is the `pub use`s and the `prelude` in `lib.rs`.

- `world.rs` — `World` stores components in **dense per-type columns** held in a `Vec<Box<dyn ErasedColumn>>` indexed by a per-world `ComponentId` (a small dense int), with a registry (a `Vec<(TypeId, ComponentId)>` sorted by `TypeId`, binary-searched) mapping types to ids. **Component types must be registered up front** via `World::register::<C>()` / `with_component::<C>()` (idempotent — the column is created there). The set of component types is fixed at build time: reading, writing, querying, or `track`ing an unregistered type **panics** (it is assumed not to exist in the simulation). A world holds at most **64** component types — the width of the `u64` signature; `register` panics on the 65th. Each entity carries a `u64` **signature** bitmask (bit `id` set iff it has that component), maintained on every insert/remove/despawn and indexed by entity index, which backs O(1) multi-filter query matching. Entity liveness is an alive-bitvec + generation table (no entity `HashSet`): `exists` is two array reads and `world.entities()` iterates in deterministic ascending-index order. `World::new()` creates an empty world. Arbitrary user-defined data can be attached via `world.insert_resource(resource)` and retrieved with `world.resource::<R>()` — resources are type-erased singletons keyed by `TypeId`. Inside a phase running mutable systems, declared `&mut R` resources are temporarily taken out of the world and any reader of those `R` panics with a phase-scoped lock message. `World::track::<C>()` opts a (registered) component type into lifecycle tracking — a bit in the world's `tracked_mask`; the bare lifecycle reads (`removed::<C>`, `despawned`, `spawned`) and the namespaced `world.pending().*` reads then expose the previous and in-progress event windows respectively. `World::flush_events()` is the explicit tick boundary; `Schedule::step` calls it automatically.
- `query.rs` — `Query` filters by `with::<C>()` / `without::<C>()`, plus the lifecycle filters `added::<C>()` / `changed::<C>()` (previous-tick) and their `query().pending().*` siblings (in-progress this tick). `with`/`without` fold into a `with_mask`/`without_mask` over `ComponentId`s; a candidate matches by `sig & with_mask == with_mask && sig & without_mask == 0` — a flat mask test rather than a per-filter column probe. Picks the smallest of {matching `with` columns, event-filter sets} as the candidate set (event-sourced candidates get a liveness check; column candidates keep the dense-slot fast path for the candidate type's `get`). Iteration via `IntoIterator` (named `QueryIter`), so both `for view in query` and `query.into_iter().map(...)` work.
- `system.rs` — `System` trait + blanket impl for `Fn(&World) -> Proposals` so plain functions work as systems. `SystemExt::when(predicate)` wraps a system in a `Fn(&World) -> bool` gate; the wrapped `Conditional<S, P>` is itself a `System`, so predicates compose via nested `.when()` calls.
- `proposal.rs` — `Proposal` is a public newtype around a private `ProposalKind` enum; the only construction path is the `Proposal::set` / `remove` / `spawn` / `despawn` constructors. `Proposals` is the unordered-bag newtype systems return (exposes `push` / `extend` / `iter` / `IntoIterator` / `FromIterator`; deliberately no `Index` / `sort` / `Deref`).
- `reducer.rs` — `Reducer<C>` trait taking `Option<&C>` + `Changes<C>` and returning `Option<C>`. Blanket impl for matching closures and `fn`s, so a plain function is a valid reducer. There are no built-in reducers; tests use a `last_write_wins` function.
- `phase.rs` — `Phase` is the unit of registration: systems (read-only and mut), reducers, default strategy, and the `.parallel()` / `.parallel_reduce()` opt-in switches all attach to a phase via `with_*` builders. `Phase::name()` exposes the registered name. `Phase::step` runs one full collect → reduce → apply cycle and returns a `PhaseReport` of this step's apply-pass counts (proposals, spawns, despawns, reduction groups); its `elapsed` is zero (a phase does not time itself — the schedule stamps it). Two `pub(crate)` helpers (`run_systems_parallel`, `run_reduce_parallel`) dispatch through rayon when the corresponding flag is set.
- `schedule.rs` — `Schedule` is an ordered list of phases. `Schedule::step` calls `world.flush_events()` first, then runs each phase's `Phase::step` in registration order, returning a `StepReport`. Opt into telemetry with `Schedule::instrumented()` (per-phase + per-step wall-clock plus the apply-pass counts) and `Schedule::with_metric(producer)` (consumer-defined values computed from `&World` at the step boundary, read back type-keyed via `report.metric::<M>()`); `with_metric` implies `instrumented`. A schedule with neither runs the bare step path and returns an empty report.
- `report.rs` — `PhaseReport` and `StepReport` (both public, fields closed) plus the `pub(crate)` metric type-erasure (`ErasedMetric`, `MetricFn`) backing `Schedule::with_metric`. Reports are a pure read channel; the cold (non-instrumented) path allocates nothing.
- `resource.rs` — `Resource` trait (blanket impl for `Any + Send + Sync`) and `Resources` storage struct. Resources are world-level singletons keyed by `TypeId`.
- `erased.rs` — type-erasure machinery: `AnyComponent`, `AnyResource`, `Erased<C, R>`, `ErasedReducer`, `ErasedChange`, plus the sealed `ErasedMutSystem` trait (with `take_resources` / `run_taken` / `put_back` split for Path-X parallel mut execution) and the `IntoErasedMutSystem` adapter that lets closures of arity 1–4 register as mut systems.
- `change_log.rs` — `pub(crate)` `ChangeLog` (double-buffered: `published` for previous-tick reads, `pending` for in-progress writes), `ChangeLogBuffer`, and `ComponentEvents` (the `added` / `changed` / `removed` sets, with `added` and `changed` maintained disjoint). `ChangeLogBuffer.per_component` is a `Vec<ComponentEvents>` indexed by `ComponentId`, grown a slot in both buffers at `register`. A despawn derives which tracked components an entity had from `signature & tracked_mask` (no separate per-entity index). Also exports the public `PendingEvents<'w>` wrapper returned by `World::pending()`.
- `entity.rs`, `component.rs` — `EntityId` (opaque token, inner `u64` is `pub(crate)`, packing a recyclable index + generation); a blanket `Component` impl for any `Any + Send + Sync` (the trait is blanket, but a type still must be `register`ed on a world before use); the `pub(crate)` `ComponentId` (the dense per-world type id assigned by `World::register`, ≤ 64 per world) and `MAX_COMPONENTS`; the `ComponentChange<C>` enum; `Changes<C>` (the unordered-bag newtype for reducers, same shape as `Proposals`); and `ComponentBundle`, the builder (`ComponentBundle::new().with(component)`) consumed by `World::spawn` and `Proposal::spawn`.

### Usage pattern

The Conway's Game of Life integration test (`tests/it-conway-game-of-life.rs`) is the canonical example. Read it before designing changes to systems, proposals, or scheduling — it exercises spawn at construction time, read-only system functions, and a `last_write_wins` reducer. The grid + periodic wrap is implemented by the user's `life` system reading `world.resource::<GridBounds2D>()` (a type defined in the test file and inserted as a resource); it is not behavior the framework provides.

Public API is re-exported from `esc::prelude::*`. Module paths (`esc::world::World`) are not part of the public API — import from the crate root or the prelude.

### API surface discipline

When adding or changing user-facing types, follow the principle established in `docs/refactor/1-structure/`: if a user can build, observe, or consume an item through public constructors and methods, the internals stay closed. Variant fields, internal IDs, helper module names, and the type-erasure boxes are all closed today.

## Workflow

Non-trivial work is planned in the open under `docs/`, one folder per task:

```
docs/<category>/<N>-<slug>/
```

`<category>` is one of `bug`, `feature`, `refactor`, `test`, `migration`, or `idea`; `<N>` numbers the task within its category (for example `docs/refactor/1-structure/`, `docs/migration/1-parallelism-regression/`, `docs/idea/1-world-snapshot/`).

For the `bug` / `feature` / `refactor` / `test` categories, each task folder holds three Markdown files, written and reviewed in order:

1. **`description.md`** — the task: the problem to solve or the items to address.
2. **`research.md`** — analysis and open decisions, each with a recommendation. The user reviews and replies inline with `Note:` annotations before planning starts.
3. **`plan.md`** — concrete, ordered implementation steps derived from the reviewed research. Each step is one commit and ends green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo doc` (warnings denied), and `cargo test`.

The `migration` category uses a four-file shape because migrations close out with empirical measurement:

1. **`why.md`** — the observation that motivates the change (typically bench data, a recurring user complaint, or a discovered correctness gap).
2. **`research.md`** — candidate solutions and the chosen direction.
3. **`plan.md`** — implementation steps, same convention as above.
4. **`results.md`** — post-implementation measurements that close the loop on `why.md`.

The `idea` category holds shelved-but-captured directions: a single `description.md` per folder records the use case, the open design questions, and the reason it's shelved. Promote to `feature/N-<slug>/` (with full research + plan) when a concrete consumer motivates the work; otherwise it just sits in `idea/` as a known-known.

Implementation follows the approved `plan.md`. When a decision changes after planning, append it to `research.md` and `plan.md` rather than rewriting them — see how `D10`–`D16` and steps 11–17 were added in `docs/refactor/1-structure/`.
