# Feature - Description: Mutable resource access from designated systems

## What resources represent

Resources are unique-per-type, world-level singletons: there's exactly one `Time`, one `AssetServer`, one `FoodGrid`. The `Resource` trait already encodes this — `World::insert_resource` keys by `TypeId`, so a second insert of the same type replaces the first. Two roles fall out of the model:

- **Engine plumbing** — asset collections, renderer handles, the audio server, the clock, RNG seeds. Things the simulation talks to, not things the simulation is made of.
- **Helper structures** — indices and lookups that wrap the ECS but aren't ECS data: position→entity maps for spatial queries, faction counts, sorted views. They exist so consumer systems don't rebuild the same index from scratch every tick.

The second role is what this feature is for. Helper structures naturally update as entities move, spawn, and despawn — so they need a designated system that mutates them. Without `&mut R`, the consumer's two options are both bad: take the data out of the ECS entirely (the evolution simulation's path — food stopped being entities and became a `Mutex<HashMap<...>>` resource), or rebuild the helper from scratch every tick. The rest of this document is about closing that gap.

## Problem

Systems take `&World` and return `Vec<Proposal>`. The read-only signature is a load-bearing invariant: the schedule runs systems against an immutable snapshot, collects their proposals, and applies all mutation in a single reduce-then-apply pass. It's why parallelism is even on the table (`docs/feature/3-parallel-systems`) — two read-only systems sharing `&World` can't collide.

The friction shows up the moment a consumer needs *real* per-tick mutation of a non-entity data structure. The two places where this currently bites:

1. **Position-keyed indices** (the evolution simulation's `FoodGrid`). A `Mutex<HashMap<(u32, u32), f32>>` lives inside the resource because `Resource: Send + Sync` is required and `&World` doesn't expose a mutable borrow. The lock is always uncontended (single-threaded scheduler), so it's pure overhead — but every call site has `.lock().unwrap()` boilerplate, and the system's signature *lies*: it says read-only and does the opposite.
2. **Accumulators / per-tick scratch** that don't fit the component-reducer model — e.g., the spillover cascade in `food_growth`, which mutates the grid iteratively in ways no per-`(TypeId, EntityId)` reducer can express.

The current workaround (interior mutability via `Mutex`) is the wrong tool for the job. It costs:

- Boilerplate at every call site.
- An invariant violation that the type system doesn't catch — any system can grab `world.resource::<FoodGrid>()` and mutate the inside.
- The framework cannot prove non-conflicting access; a future parallel scheduler would have to assume worst-case and serialize.
- Helper functions thread `bounds`, `cap`, and other state through every signature because the grid type doesn't own a self-aware `&mut` method surface — see `src/game/resources/food_grid.rs::deposit` in the evolution simulation, which takes the bare `HashMap` plus four extra args.

## What we want

A way for a system to declare write access to a specific resource type, and have the framework hand it a real `&mut R`. The minimal sketch:

```rust
fn food_growth(world: &World, food: &mut FoodGrid) -> Vec<Proposal> {
    // food.deposit(...) -- methods on the resource, no lock, no parameter threading
}

let schedule = Schedule::new()
    .with_mut_system::<FoodGrid, _>(food_growth);
```

The contract:

- A designated system gets `&mut R` for one (or more) named resource type(s).
- The schedule guarantees no other system mutates that resource concurrently. Single-threaded today, that's trivial; with parallelism, the scheduler proves it from declared access sets and serializes the mutators or runs them on the same thread.
- Read-only systems still read the resource via `world.resource::<R>()` and continue to take `&World` only.
- The resource type loses its `Mutex` wrapper. Helpers become `impl R` methods.

For the evolution simulation specifically, post-feature `FoodGrid` looks like:

```rust
pub struct FoodGrid {
    pub cells: HashMap<(u32, u32), f32>,
    pub cap: f32,
    pub growth_rate: f32,
}

impl FoodGrid {
    pub fn deposit(&mut self, key: (u32, u32), amount: f32, bounds: (u32, u32)) { ... }
    pub fn spill(&mut self, origin: (u32, u32), surplus: f32, bounds: (u32, u32)) { ... }
}
```

— no `Mutex`, methods carry `&mut self`, no parameter threading for `cap`. Call sites in `microbe_eat`, `food_growth`, `spawn_food` go from `let mut cells = grid.cells.lock().unwrap();` plus four-arg calls to `food.deposit(key, amount, bounds)`.

This is also the prerequisite that makes the parallelism story (`docs/feature/3-parallel-systems`) honest. Today, the scheduler cannot tell which systems write to which resources; it has to assume any system might mutate any resource via interior mutability, so it can't prove disjoint access. With declared write sets, the scheduler can run non-conflicting systems concurrently safely.

## What stays the same

- The existing read-only system signature (`fn(world: &World) -> Vec<Proposal>`) — unchanged, fully supported, the common case.
- The proposal / reducer machinery for components — orthogonal. Components still mutate exclusively via proposals.
- The `Resource: Send + Sync` requirement — unchanged. The scheduler is what gates concurrent access, not the resource bounds.
- The default-strategy lookup (`docs/feature/1-default-reducer`).
- Despawn-before-reduce-before-spawn ordering inside `Schedule::step`.

## Open design questions (for research)

These need to be resolved before any code moves.

1. **Signature shape.** Several candidates:
   - **Extra positional parameter**: `fn(world: &World, food: &mut FoodGrid) -> Vec<Proposal>`. Cleanest at the call site, but means the `System` trait has to accommodate multiple signatures (or the user wraps every system in a closure).
   - **Typed parameter trait**: bevy-style `SystemParam` machinery — a trait that lets the framework extract `&mut R` from the world automatically based on the function signature. Powerful and idiomatic, but a large API surface.
   - **Explicit builder registration**: `Schedule::with_mut_system::<FoodGrid, _>(system)` with the system signature `fn(world: &World) -> Vec<Proposal>` and the resource grabbed inside via `world.resource_mut::<FoodGrid>()`. Smallest surface change, less ergonomic.
2. **Multiple mutable resources per system.** Does `food_growth` ever need `&mut FoodGrid` *and* `&mut SomeOther`? The evolution sim doesn't, but other consumers might. Decides whether the API supports a tuple or a single resource type.
3. **Read-only resource access from mutable systems.** Within a mutable system, do other resources still go through `world.resource::<R>()`, or does the mutable signature subsume both?
4. **Conflict detection.** Two systems both registered with `&mut FoodGrid` — detect at registration time (compile / build-time error) or at fire-time (runtime panic / serialize)? Bevy detects at runtime when the schedule is finalized.
5. **Order of execution.** With named phases (`docs/feature/2-named-phases`) now landed, a mutable system lives in a specific phase, and phase order serializes it relative to read-only systems in other phases — phase B reads the post-mutation state from phase A's `&mut R`. The open question narrows to *within a single phase*: can a mutable system coexist with read-only systems of the same resource, and if so, what does each one see? Easiest answer: yes, run the mutable system first within its phase, read-only systems in that phase see post-mutation state. Confirm in research.
6. **Spawn / despawn from a mutable system.** The mutable system has `&mut FoodGrid` — does it also get `&mut World`-like spawn/despawn capability, or are those still proposal-only? If only proposal-only, the asymmetry is fine; if mutable systems also need spawn power, the design grows.
7. **Interaction with the proposal pipeline.** A mutable system emits both `&mut FoodGrid` writes (applied directly during `system.run`) and `Vec<Proposal>` (applied at reduce phase). The proposals see the post-mutation grid, which is the natural order — confirm this is the intended semantics.
8. **Test coverage.** Minimum cases: (a) mutable system actually mutates and reads back; (b) read-only system in the same tick sees the mutated state at the right point; (c) two mutable systems on the same resource — runtime error vs. serialized execution; (d) backward compatibility — existing schedules with only read-only systems unchanged.
9. **Wasm.** No specific concerns — wasm is single-threaded, and serial mutable systems are trivial there.

## Non-goals

- **Mutation of components via `&mut`.** Components stay proposal-only; that's the core invariant of the reducer model and not what this feature relaxes.
- **Resource proposals / multi-system write coordination via reducers.** If two systems both want to write the same resource and have their writes reduced, that's a separate generalization of the proposal model. Out of scope here; this feature gives *one* system exclusive mutable access to a resource per tick.
- **Built-in spatial index primitives.** Still domain-specific; consumers build their own using this feature's `&mut R` capability.
- **Parallel system execution.** Separate feature (`docs/feature/3-parallel-systems`). This feature is the prerequisite that makes parallel scheduling provably safe; the actual parallelism lands separately.
- **Lifecycle / change events.** Separate feature (`docs/feature/5-lifecycle-events`). Composes cleanly but lands independently.
