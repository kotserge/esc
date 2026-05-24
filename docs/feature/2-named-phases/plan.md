# Feature - Plan: Named phases for the schedule

Concrete steps to implement the decisions from `research.md`. Each step ends with `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` green, and is intended to be a single commit.

Decisions baked in (from `research.md`):

- D1: within-phase order is registration order; storage is `Vec<Arc<dyn System>>`.
- D3: empty phases silently allowed; `Phase::step` short-circuits via `if systems.is_empty() { return; }`.
- D4a: `Phase::new(name: impl Into<String>)` — name required, stored as `String`.
- D4b: ad-hoc `Debug` on both `Phase` (`{ name, systems: <count>, reducers: <count>, default_strategy }`) and `Schedule` (`{ phases: [<Phase debug>, ...] }`).
- D7: Conway test migrates to a single `Phase::new("tick")` wrap.
- D8: short-circuit on no-systems only (D3); no further optimization.
- D9: `Arc<dyn System>` / `Arc<dyn ErasedReducer>` storage; `Phase: Clone` via refcount sharing. Doc-comment the shallow-clone semantics on `Phase`.
- D10: `Phase` lives in new `src/phase.rs`; `DefaultStrategy` moves there with it.
- D11: nine integration tests in new `tests/it-named-phases.rs`; Conway migration is the tenth.
- D12: panic message becomes `"phase '{name}' has no reducer registered for {type_id:?} and no default strategy set"`.

Plan-level details (from research sequencing): all builders `#[must_use]`; `# Panics` clause moves to `Phase::step`; `Schedule::step` gets a one-liner pointing at `Phase::step`; no `Default` for `Phase`; duplicate phase names silently allowed; `Phase` is `Send + Sync` without explicit bound.

API delta:
- **New:** `Phase`, `Phase::new`, `Phase::with_system`, `Phase::with_reducer`, `Phase::with_default_strategy`, `Phase::step`, `Schedule::with_phase`.
- **Removed:** `Schedule::with_system`, `Schedule::with_reducer`, `Schedule::with_default_strategy`.
- **Moved:** `DefaultStrategy` from `crate::schedule` to `crate::phase` (re-exports updated).
- **Unchanged:** `Schedule::new` / `Schedule::default`, `Schedule::step` (signature; body shrinks), `DefaultStrategy` enum and variants.

---

## Step 1 — Introduce `Phase`, slim `Schedule`, migrate Conway

Single commit: the API change is breaking, so the framework rewrite, the `lib.rs` re-exports, and the Conway migration ship together. Without the migration, Conway no longer compiles.

### Changes

#### 1.1. New file `src/phase.rs`

Module-level header:

```rust
//! A phase — one full proposal/reduce/apply cycle owned by a [`Schedule`].
//!
//! Each phase carries its own systems, reducers, and default strategy.
//! [`Phase::step`] runs the systems, collects their proposals, drops those
//! targeting despawned or missing entities, reduces the rest per
//! `(component, entity)`, then applies despawns, reductions, and spawns —
//! in that order — before returning.
//!
//! A [`Schedule`](crate::Schedule) is an ordered list of phases; phases run
//! sequentially, and phase B sees the fully-mutated world produced by phase A.
```

Imports:

```rust
use crate::{
    component::{Component, ComponentBundle},
    entity::EntityId,
    erased::{AnyComponent, Erased, ErasedChange, ErasedReducer},
    proposal::{Proposal, ProposalKind},
    reducer::Reducer,
    system::System,
    world::World,
};
use std::{
    any::TypeId,
    collections::{HashMap, HashSet},
    fmt,
    sync::Arc,
};
```

`DefaultStrategy` (verbatim from today's `src/schedule.rs:19-39`, moved here with no semantic change):

```rust
/// A built-in fallback strategy for proposals targeting a component type with no
/// per-type [`Reducer`] registered on the phase. See [`Phase::with_default_strategy`].
#[derive(Debug, Clone, Copy)]
pub enum DefaultStrategy {
    /// Keep the value from the last `Set` change in system order; a final
    /// `Remove` leaves the component absent.
    LastWriteWins,
}

impl DefaultStrategy {
    fn reduce(
        self,
        _current: Option<&AnyComponent>,
        mut changes: Vec<ErasedChange>,
    ) -> Option<AnyComponent> {
        match self {
            DefaultStrategy::LastWriteWins => match changes.pop()? {
                ErasedChange::Set(value) => Some(value),
                ErasedChange::Remove => None,
            },
        }
    }
}
```

`Phase` type:

```rust
/// A single full step cycle within a [`Schedule`].
///
/// Built via [`Phase::new`] and the `with_*` builders. Cloning a phase shares
/// its systems and reducers via [`Arc`] (no deep copy); invisible for the
/// read-only `fn(&World) -> Vec<Proposal>` systems esc supports today.
#[derive(Clone)]
pub struct Phase {
    name: String,
    systems: Vec<Arc<dyn System>>,
    reducers: HashMap<TypeId, Arc<dyn ErasedReducer>>,
    default_strategy: Option<DefaultStrategy>,
}

impl Phase {
    /// Creates an empty phase named `name`.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            systems: Vec::new(),
            reducers: HashMap::new(),
            default_strategy: None,
        }
    }

    /// Registers a system. Systems within a phase run in registration order.
    #[must_use]
    pub fn with_system<S: System + 'static>(mut self, system: S) -> Self {
        self.systems.push(Arc::new(system));
        self
    }

    /// Registers the [`Reducer`] for component type `C` on this phase,
    /// replacing any previous one.
    #[must_use]
    pub fn with_reducer<C: Component, R: Reducer<C>>(mut self, reducer: R) -> Self {
        self.reducers
            .insert(TypeId::of::<C>(), Arc::new(Erased::<C, R>::new(reducer)));
        self
    }

    /// Registers the [`DefaultStrategy`] used when a proposal targets a component
    /// type with no per-type [`Reducer`] registered on this phase. Per-type
    /// registrations always take precedence.
    #[must_use]
    pub fn with_default_strategy(mut self, strategy: DefaultStrategy) -> Self {
        self.default_strategy = Some(strategy);
        self
    }

    /// Runs one full step cycle of this phase against `world`.
    ///
    /// Collects proposals from every system, drops those targeting despawned or
    /// missing entities, reduces the rest per `(component, entity)`, then applies
    /// despawns, reductions, and spawns — in that order. Returns immediately if
    /// the phase has no systems.
    ///
    /// # Panics
    /// Panics if a `Set` or `Remove` proposal targets a component type with no
    /// registered reducer on this phase and the phase has no default strategy set.
    pub fn step(&self, world: &mut World) {
        if self.systems.is_empty() {
            return;
        }

        let batches: Vec<Vec<Proposal>> = self
            .systems
            .iter()
            .map(|system| system.run(world))
            .collect();

        let mut by_component: HashMap<(TypeId, EntityId), Vec<ErasedChange>> = HashMap::new();
        let mut spawns: Vec<ComponentBundle> = Vec::new();
        let mut despawns: HashSet<EntityId> = HashSet::new();

        for batch in batches {
            for Proposal(kind) in batch {
                match kind {
                    ProposalKind::Set { entity, type_id, value } => {
                        by_component
                            .entry((type_id, entity))
                            .or_default()
                            .push(ErasedChange::Set(value));
                    }
                    ProposalKind::Remove { entity, type_id } => {
                        by_component
                            .entry((type_id, entity))
                            .or_default()
                            .push(ErasedChange::Remove);
                    }
                    ProposalKind::Spawn { bundle } => spawns.push(bundle),
                    ProposalKind::Despawn { entity } => {
                        despawns.insert(entity);
                    }
                }
            }
        }

        by_component.retain(|(_, entity), _| !despawns.contains(entity) && world.exists(*entity));
        for entity in &despawns {
            world.despawn(*entity);
        }

        let resolved: Vec<_> = by_component
            .into_iter()
            .map(|((type_id, entity), changes)| {
                let current = world.raw_get_component(&type_id, entity);
                let next = match self.reducers.get(&type_id) {
                    Some(reducer) => reducer.reduce(current, changes),
                    None => match self.default_strategy {
                        Some(strategy) => strategy.reduce(current, changes),
                        None => panic!(
                            "phase '{}' has no reducer registered for {:?} and no default strategy set",
                            self.name, type_id
                        ),
                    },
                };
                (type_id, entity, next)
            })
            .collect();

        for (type_id, entity, next) in resolved {
            match next {
                Some(value) => world.raw_insert_component(type_id, entity, value),
                None => {
                    world.raw_remove_component(type_id, entity);
                }
            }
        }
        for bundle in spawns {
            world.spawn(bundle);
        }
    }
}

impl fmt::Debug for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Phase")
            .field("name", &self.name)
            .field("systems", &self.systems.len())
            .field("reducers", &self.reducers.len())
            .field("default_strategy", &self.default_strategy)
            .finish()
    }
}
```

The body of `Phase::step` (after the new short-circuit and panic-message lines) is byte-for-byte today's `Schedule::step` body. The diff against `src/schedule.rs:88-160` is: (a) prepend the `is_empty` guard, (b) change `self.reducers` access pattern (now uses `Arc::get` deref instead of `Box::get` deref — same syntax), (c) change the panic message per D12.

#### 1.2. Rewrite `src/schedule.rs`

Replace the entire file with:

```rust
//! The schedule — an ordered list of [`Phase`]s, each a full step cycle.

use crate::{phase::Phase, world::World};
use std::fmt;

/// An ordered list of [`Phase`]s. Calling [`Schedule::step`] runs each phase's
/// full proposal/reduce/apply cycle in turn against `world`; phase B sees the
/// fully-mutated world produced by phase A.
#[derive(Default)]
pub struct Schedule {
    phases: Vec<Phase>,
}

impl Schedule {
    /// Creates an empty schedule.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a phase. Phases run in registration order; the framework will not
    /// reorder them.
    #[must_use]
    pub fn with_phase(mut self, phase: Phase) -> Self {
        self.phases.push(phase);
        self
    }

    /// Runs every phase in turn against `world`.
    ///
    /// Each phase is a full step cycle: its systems run, their proposals are
    /// collected, then despawn-before-reduce-before-spawn is applied — before
    /// the next phase begins.
    ///
    /// # Panics
    /// Panics if any phase's reduce pass cannot resolve a proposal; see
    /// [`Phase::step`] for the exact condition.
    pub fn step(&self, world: &mut World) {
        for phase in &self.phases {
            phase.step(world);
        }
    }
}

impl fmt::Debug for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Schedule")
            .field("phases", &self.phases)
            .finish()
    }
}
```

That's the entire file. No more `DefaultStrategy`, no more reducer registry, no more proposal-collection logic — all of it lives in `Phase` now.

#### 1.3. Update `src/lib.rs`

- Declare the new module:
  ```rust
  mod phase;
  ```
  (alphabetical position: between `mod erased;` and `mod proposal;`).

- Update the crate-root re-export for `DefaultStrategy` — it moves from `schedule` to `phase`, and `Phase` joins the export list:
  ```rust
  pub use crate::phase::{DefaultStrategy, Phase};
  pub use crate::schedule::Schedule;
  ```
  (replacing the current `pub use crate::schedule::{DefaultStrategy, Schedule};`).

- Same swap inside the `prelude` module.

#### 1.4. Migrate `tests/it-conway-game-of-life.rs`

Replace the schedule construction at `tests/it-conway-game-of-life.rs:53-55`:

```rust
let schedule = Schedule::new()
    .with_default_strategy(DefaultStrategy::LastWriteWins)
    .with_system(life);
```

with:

```rust
let schedule = Schedule::new()
    .with_phase(
        Phase::new("tick")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(life),
    );
```

The `use esc::prelude::*;` line at the top picks up `Phase` automatically once `lib.rs` re-exports it. No other test changes; the assertions and helpers are unaffected.

### Verify

`cargo test`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo fmt --check`.

### Risk

Medium. The restructure touches the heart of the framework but is mechanical — `Phase::step` is verbatim today's `Schedule::step` save for the no-systems guard and the D12 panic message. The Conway integration test is the immediate regression net; the broader test suite from step 2 follows.

---

## Step 2 — Add the contract test suite

Goal: lock down every load-bearing claim in the contract with a focused test file. Pure addition; no production code changes.

### Changes

New file `tests/it-named-phases.rs` with nine integration tests, one per D11 case (Conway migration was verified by step 1):

```rust
use esc::prelude::*;
use std::sync::Mutex;

// Components used across tests.
#[derive(Debug, PartialEq)]
struct Value(i32);

struct Marker;
```

#### Test 1 — Within-phase registration order

Two systems in one phase, both setting `Value` on the same entity. Under `LastWriteWins`, the second registered system wins.

```rust
#[test]
fn within_phase_systems_run_in_registration_order() {
    let mut world = World::new();
    let entity = world.spawn(ComponentBundle::new());

    let set_to_one = move |_w: &World| vec![Proposal::set(entity, Value(1))];
    let set_to_two = move |_w: &World| vec![Proposal::set(entity, Value(2))];

    Schedule::new()
        .with_phase(
            Phase::new("write")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(set_to_one)
                .with_system(set_to_two),
        )
        .step(&mut world);

    assert_eq!(world.get::<Value>(entity), Some(&Value(2)));
}
```

#### Test 2 — Cross-phase ordering

Phase A writes; phase B reads what A wrote and writes its own derived value.

```rust
#[test]
fn phase_b_sees_phase_a_writes() {
    let mut world = World::new();
    let entity = world.spawn(ComponentBundle::new());

    let write_in_a = move |_w: &World| vec![Proposal::set(entity, Value(10))];
    let read_in_b = move |w: &World| {
        let v = w.get::<Value>(entity).unwrap().0;
        vec![Proposal::set(entity, Value(v * 2))]
    };

    Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(write_in_a),
        )
        .with_phase(
            Phase::new("b")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(read_in_b),
        )
        .step(&mut world);

    assert_eq!(world.get::<Value>(entity), Some(&Value(20)));
}
```

#### Test 3 — Cross-phase spawn

Phase A spawns; phase B's query yields the new entity.

```rust
#[test]
fn phase_b_sees_phase_a_spawn() {
    let mut world = World::new();
    let count = Mutex::new(0);

    let spawn_in_a = |_w: &World| {
        vec![Proposal::spawn(ComponentBundle::new().with(Marker))]
    };
    let count_in_b = |w: &World| {
        let n = w.query().with::<Marker>().into_iter().count();
        *count.lock().unwrap() = n;
        Vec::new()
    };

    Schedule::new()
        .with_phase(Phase::new("a").with_system(spawn_in_a))
        .with_phase(Phase::new("b").with_system(count_in_b))
        .step(&mut world);

    assert_eq!(*count.lock().unwrap(), 1);
}
```

(Closure-captured `Mutex` is the simplest way to observe a count from a read-only system without a custom resource type. The Conway test uses a similar pattern only on inspection helpers, so this is local-to-test scaffolding.)

#### Test 4 — Cross-phase despawn

Phase A despawns; phase B's query yields nothing.

```rust
#[test]
fn phase_b_sees_phase_a_despawn() {
    let mut world = World::new();
    let entity = world.spawn(ComponentBundle::new().with(Marker));
    let observed = Mutex::new(usize::MAX);

    let despawn_in_a = move |_w: &World| vec![Proposal::despawn(entity)];
    let count_in_b = |w: &World| {
        *observed.lock().unwrap() = w.query().with::<Marker>().into_iter().count();
        Vec::new()
    };

    Schedule::new()
        .with_phase(Phase::new("a").with_system(despawn_in_a))
        .with_phase(Phase::new("b").with_system(count_in_b))
        .step(&mut world);

    assert_eq!(*observed.lock().unwrap(), 0);
}
```

#### Test 5 — Per-phase reducer scope

Two phases, same component, different reducers. Phase A uses `LastWriteWins`; phase B uses a custom "sum all sets" reducer. Each phase resolves on its own.

```rust
fn sum_sets(current: Option<&Value>, changes: Vec<ComponentChange<Value>>) -> Option<Value> {
    let mut total = current.map(|v| v.0).unwrap_or(0);
    for change in changes {
        match change {
            ComponentChange::Set(v) => total += v.0,
            ComponentChange::Remove => return None,
        }
    }
    Some(Value(total))
}

#[test]
fn per_phase_reducers_are_independent() {
    let mut world = World::new();
    let entity = world.spawn(ComponentBundle::new());

    let set_in_a = move |_w: &World| {
        vec![
            Proposal::set(entity, Value(1)),
            Proposal::set(entity, Value(2)),
        ]
    };
    let set_in_b = move |_w: &World| {
        vec![
            Proposal::set(entity, Value(10)),
            Proposal::set(entity, Value(20)),
        ]
    };

    Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(set_in_a),
        )
        .with_phase(
            Phase::new("b")
                .with_reducer::<Value, _>(sum_sets)
                .with_system(set_in_b),
        )
        .step(&mut world);

    // Phase A leaves Value(2) (last-write-wins).
    // Phase B then sums: 2 (current) + 10 + 20 = 32.
    assert_eq!(world.get::<Value>(entity), Some(&Value(32)));
}
```

#### Test 6 — Missing reducer panics per-phase (with phase name)

Phase A emits a proposal for `Value`; phase A has no reducer or default; phase B *does* have a reducer for `Value`. The panic message includes phase A's name.

```rust
#[test]
#[should_panic(expected = "phase 'a'")]
fn missing_reducer_on_phase_a_panics_even_if_phase_b_has_one() {
    let mut world = World::new();
    let entity = world.spawn(ComponentBundle::new());

    let set_in_a = move |_w: &World| vec![Proposal::set(entity, Value(1))];

    Schedule::new()
        .with_phase(Phase::new("a").with_system(set_in_a))
        .with_phase(
            Phase::new("b")
                .with_default_strategy(DefaultStrategy::LastWriteWins),
        )
        .step(&mut world);
}
```

#### Test 7 — Empty phase is a no-op

A phase with no systems sits between A and B and does nothing.

```rust
#[test]
fn empty_phase_is_a_noop() {
    let mut world = World::new();
    let entity = world.spawn(ComponentBundle::new());

    let write_in_a = move |_w: &World| vec![Proposal::set(entity, Value(7))];
    let double_in_b = move |w: &World| {
        let v = w.get::<Value>(entity).unwrap().0;
        vec![Proposal::set(entity, Value(v * 2))]
    };

    Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(write_in_a),
        )
        .with_phase(Phase::new("empty"))
        .with_phase(
            Phase::new("b")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(double_in_b),
        )
        .step(&mut world);

    assert_eq!(world.get::<Value>(entity), Some(&Value(14)));
}
```

#### Test 8 — Phase clone runs twice

Same `Phase` cloned and registered twice. A counter resource confirms both runs executed.

```rust
#[test]
fn cloned_phase_executes_each_registration() {
    let mut world = World::new();
    let entity = world.spawn(ComponentBundle::new().with(Value(0)));

    let increment = move |w: &World| {
        let v = w.get::<Value>(entity).unwrap().0;
        vec![Proposal::set(entity, Value(v + 1))]
    };

    let inc_phase = Phase::new("inc")
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_system(increment);

    Schedule::new()
        .with_phase(inc_phase.clone())
        .with_phase(inc_phase)
        .step(&mut world);

    assert_eq!(world.get::<Value>(entity), Some(&Value(2)));
}
```

#### Test 9 — `Phase::step` in isolation

Construct a phase, call `step` directly without a schedule.

```rust
#[test]
fn phase_step_can_be_called_without_a_schedule() {
    let mut world = World::new();
    let entity = world.spawn(ComponentBundle::new());

    let write = move |_w: &World| vec![Proposal::set(entity, Value(42))];

    let phase = Phase::new("solo")
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_system(write);

    phase.step(&mut world);

    assert_eq!(world.get::<Value>(entity), Some(&Value(42)));
}
```

### Verify

`cargo test --test it-named-phases` (the new file in isolation), then the full gate: `cargo test`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo fmt --check`.

### Risk

Low. Pure test addition; production code from step 1 is unchanged. If a test fails, it indicates a real contract violation in step 1 — exactly what the test set is for.

---

## Sequencing rationale

Step 1 is structural and indivisible: removing `Schedule::with_system` / `with_reducer` / `with_default_strategy` breaks Conway, so the framework rewrite, `lib.rs` re-exports, and Conway migration must ship together. Conway is the immediate regression net.

Step 2 is purely additive. It exists as a separate commit so reviewers see the framework change uncluttered, and the contract proofs land as a focused, reviewable suite. If a test from step 2 fails, the failure points back to a specific contract bullet in `description.md` / `research.md`.

No deferred items beyond what the research already deferred: intra-phase per-system `.before/.after`, the richer debug-dump, and any phase-level optimizations for the per-tick cost. Future work composes additively on top of this restructure.
