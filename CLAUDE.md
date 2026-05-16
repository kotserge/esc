# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Commands

- Build: `cargo build`
- Test (all): `cargo test`
- Single test: `cargo test --test it-conway-game-of-live blinker_oscillates_with_period_two`
- Lint: `cargo clippy --all-targets -- -D warnings`
- Format: `cargo fmt`

Rust edition 2024, no external dependencies.

## Architecture

ESC is an ECS variant whose distinguishing feature is **proposal-based mutation with per-component reducers**. Understanding this flow is the key to working in this repo:

1. **Systems are read-only.** `System::run(&World) -> Vec<Proposal>` — a system never mutates the world. It inspects it via `world.query()` and emits `Proposal`s (`Set`, `Remove`, `Spawn`, `Despawn`).
2. **Schedule collects proposals from all systems**, then buckets `Set`/`Remove` proposals by `(TypeId, EntityId)`.
3. **Reducers resolve conflicts.** For each `(component_type, entity)` group, the registered `Reducer<C>` collapses the list of `ComponentChange<C>` (plus the current value) into the next value. Reducers must be registered per component type via `Schedule::reducer::<C, _>(...)` — `tick` panics if a proposal targets a component with no registered reducer.
4. **Mutation is applied sequentially after reduction.** Spawns happen last; despawns are processed before reduction so proposals targeting despawned entities are dropped.

This design means systems can run in any order (and conceptually in parallel — the schedule comment says "parallel over systems / parallel over groups" though current impl is sequential) because the reducer is the single point that decides what the final value is when multiple systems touch the same component on the same entity in one tick.

### Module layout

- `world.rs` — `World` stores components in a `HashMap<TypeId, HashMap<EntityId, Box<dyn Any>>>` (column-per-component-type). `World::new` takes `Option<Bounds>`: `None` for an unconstrained space, `Some(Bounds { size, boundary })` for a confined one. `Bounds` is an **optional restriction on the space** — the world itself does not branch on it; systems read `world.bounds` and decide what `size` and `BoundaryConditions` mean for them (cell count + coordinate wrap for a discrete grid, bounding box + wall-bounce for a continuous region with a ball under gravity, etc.).
- `query.rs` — `Query` filters by `with::<C>()` / `without::<C>()`. Picks the smallest matching column as the candidate set for iteration.
- `system.rs` — `System` trait + blanket impl for `Fn(&World) -> Vec<Proposal>` so plain functions work as systems. `Proposal::spawn()` returns a `SpawnBuilder`.
- `reducer.rs` — `Reducer<C>` trait. Tests define a `LastWriteWins` reducer; there are no built-in reducers.
- `schedule.rs` — orchestrates the tick. The `ErasedReducer` / `Erased<C, R>` machinery is how typed reducers get stored behind a single `HashMap<TypeId, _>`.
- `entity.rs`, `component.rs` — `EntityId(u64)` and a blanket `Component` impl for any `Any + Send + Sync + Clone + 'static`.

### Usage pattern

The Conway's Game of Life integration test (`tests/it-conway-game-of-live.rs`) is the canonical example. Read it before designing changes to systems, proposals, or scheduling — it exercises spawn at construction time, read-only system functions, and a `LastWriteWins` reducer. Note that the grid + periodic wrap in that test is implemented by the user's `life` system reading `world.metadata`; it is not behavior the framework provides.

Public API is re-exported from `esc_framework::prelude::*`.

### Known TODOs in code

`SpawnBuilder` (in `system.rs`) and `EntityBuilder` (in `world.rs`) both build a list of `(TypeId, component)` and are flagged as collapsible. If you touch either, consider unifying them.
