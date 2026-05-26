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

ESC is an ECS variant whose distinguishing feature is **proposal-based mutation with per-component reducers**. Understanding this flow is the key to working in this repo:

1. **Systems are read-only.** `System::run(&World) -> Vec<Proposal>` — a system never mutates the world. It inspects it via `world.query()` and emits `Proposal`s, built via the constructors `Proposal::set` / `Proposal::remove` / `Proposal::spawn(bundle)` / `Proposal::despawn`. `Proposal`'s internals are private; users construct and the scheduler matches.
2. **Schedule collects proposals from all systems**, then buckets `Set`/`Remove` proposals by `(TypeId, EntityId)`.
3. **Reducers resolve conflicts.** For each `(component_type, entity)` group, the registered `Reducer<C>` collapses the list of `ComponentChange<C>` (plus the current value) into the next value. Reducers must be registered per component type via `Schedule::with_reducer::<C, _>(...)` — `step` panics if a proposal targets a component with no registered reducer.
4. **Mutation is applied sequentially after reduction.** Spawns happen last; despawns are processed before reduction so proposals targeting despawned entities are dropped.

Scheduling is sequential today. `Send + Sync` bounds are kept on `System` / `Component` / `Reducer` so introducing parallelism later is a non-breaking change.

### Module layout

Modules under `src/` are private; the public surface is the `pub use`s and the `prelude` in `lib.rs`.

- `world.rs` — `World` stores components in a `HashMap<TypeId, HashMap<EntityId, AnyComponent>>` (column-per-component-type). `World::new()` creates an empty world. Arbitrary user-defined data can be attached via `world.insert_resource(resource)` and retrieved with `world.resource::<R>()` — resources are type-erased singletons keyed by `TypeId`, read-only during system execution. The framework itself does not interpret resources; systems do.
- `query.rs` — `Query` filters by `with::<C>()` / `without::<C>()`. Picks the smallest matching column as the candidate set. Iteration via `IntoIterator` (named `QueryIter`), so both `for view in query` and `query.into_iter().map(...)` work.
- `system.rs` — `System` trait + blanket impl for `Fn(&World) -> Vec<Proposal>` so plain functions work as systems.
- `proposal.rs` — `Proposal` is a public newtype around a private `ProposalKind` enum; the only construction path is the `Proposal::set` / `remove` / `spawn` / `despawn` constructors.
- `reducer.rs` — `Reducer<C>` trait, with a blanket impl for matching closures and `fn`s, so a plain function is a valid reducer. There are no built-in reducers; tests use a `last_write_wins` function.
- `schedule.rs` — orchestrates the step (`Schedule::step`); systems and reducers are registered with `Schedule::with_system` / `Schedule::with_reducer`.
- `resource.rs` — `Resource` trait (blanket impl for `Any + Send + Sync`) and `Resources` storage struct. Resources are world-level singletons keyed by `TypeId`.
- `erased.rs` — private module owning the type-erasure machinery: `AnyComponent`, `AnyResource`, `Erased<C, R>`, `ErasedReducer`, `ErasedChange`.
- `entity.rs`, `component.rs` — `EntityId` (opaque token, inner `u64` is `pub(crate)`); a blanket `Component` impl for any `Any + Send + Sync`; the `ComponentChange<C>` enum; and `ComponentBundle`, the builder (`ComponentBundle::new().with(component)`) consumed by `World::spawn` and `Proposal::spawn`.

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

`<category>` is one of `bug`, `feature`, `refactor`, or `test`; `<N>` numbers the task within its category (for example `docs/refactor/1-structure/`).

Each task folder holds three Markdown files, written and reviewed in order:

1. **`description.md`** — the task: the problem to solve or the items to address.
2. **`research.md`** — analysis and open decisions, each with a recommendation. The user reviews and replies inline with `Note:` annotations before planning starts.
3. **`plan.md`** — concrete, ordered implementation steps derived from the reviewed research. Each step is one commit and ends green under `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `cargo doc` (warnings denied).

Implementation follows the approved `plan.md`. When a decision changes after planning, append it to `research.md` and `plan.md` rather than rewriting them — see how `D10`–`D16` and steps 11–17 were added in `docs/refactor/1-structure/`.
