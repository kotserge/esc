# ECS Framework

> Working title: the crate ships as `esc` (use `esc = ...` in `Cargo.toml`, `use esc::prelude::*;` in code). The name is provisional.
> -- misspelled & won't fix, as I am used to it now

![Example - Traffic Simulation](assets/traffic-simulation.gif)

## Overview

In a traditional ECS, a system both reads and writes the world directly; later systems observe the mutations of earlier ones, and the framework's job is to arbitrate that ordering. Here, the core is different: **a tick is a discrete transformation, and systems describe state changes against the current state rather than performing them**. Every system in a phase observes the same starting world; nothing mutates until every system has finished proposing. The schedule's job is to:

1. Run every system against the current world.
2. Bucket all proposed `Set` / `Remove` changes by `(component type, entity)`.
3. Hand each bucket to its registered reducer; the reducer decides the next value for that pair.
4. Apply the resulting mutations — despawn first, then component reductions, then spawn — in a single serial pass.

![World Transition](assets/world-transition.png)

This framework is heavily inspired by [bevy](https://github.com/bevyengine/bevy) and [entt](https://github.com/skypjack/entt) and I recommend using them instead if time-stepped simulations is not what you need.

## Examples

- [Conway's Game of Life](https://github.com/kotserge/conways-game-of-life)
- [Traffic Simulation](https://github.com/kotserge/traffic-simulation)
- [Evolution Simulation](https://github.com/kotserge/evolution-simulation)

## Setup

Requirements: Rust (edition 2024), [just](https://github.com/casey/just).
The crate is not on crates.io; depend on it through git:

```toml
[dependencies]
esc = { git = "https://github.com/kotserge/ecs-framework" }
```

## Usage

```bash
just check          # rustfmt, clippy and rustdoc, warnings denied
just test           # unit, integration and doc tests
cargo doc --open    # the guide: concepts, a worked example and every feature, with the API
```

`tests/it-conway-game-of-life.rs` is a complete example: Conway's Game of Life on a periodic grid.

## Structure

```md
├── src/          # the library; modules are private, the API is the crate root (the same set as esc::prelude)
├── tests/        # integration tests through the public API
├── assets/       # README images
├── AGENTS.md     # the conventions and the gates, for people and coding agents
├── Cargo.toml
└── justfile
```
