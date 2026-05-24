# Feature - Plan: Default reducer fallback

Concrete steps to implement the decisions from `research.md`. Each step ends with `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` green, and is intended to be a single commit.

Decisions baked in (from `research.md`):

- D1: closed-enum API — `DefaultStrategy` enum, the framework owns the erased implementations.
- D2: `Schedule::with_default_strategy(DefaultStrategy::LastWriteWins)`.
- D3: ship exactly one variant — `LastWriteWins`.
- D4: panic message updated to mention the missing default ("no reducer registered for `{type_id:?}` and no default strategy set").
- D5: two unit-style tests — default-applies-on-miss and per-type-wins-when-both-present — in a new `tests/it-default-reducer.rs`.
- D6: migrate `tests/it-conway-game-of-life.rs` to the new default; delete the local `last_write_wins` helper.
- D7: doc the new public items inline with the implementation.

The three-arm lookup that lands in `Schedule::step`:

1. If a `Reducer<C>` is registered for the proposal's component type, use it.
2. Otherwise, if a `DefaultStrategy` is set on the schedule, use it.
3. Otherwise, panic.

---

## Step 1 — Implement `DefaultStrategy`, the three-arm lookup, and the unit tests

Goal: feature lands behind one new public type and one new builder method; per-type registration is unchanged.

Changes:

- `src/schedule.rs`:
  - Add the public enum near the top of the file (kept here, not extracted, because it has exactly one user — `Schedule`):
    ```rust
    /// A built-in fallback strategy for proposals targeting a component type with no
    /// per-type [`Reducer`] registered. See [`Schedule::with_default_strategy`].
    #[derive(Debug, Clone, Copy)]
    pub enum DefaultStrategy {
        /// Keep the value from the last `Set` change in system order; a final
        /// `Remove` leaves the component absent.
        LastWriteWins,
    }

    impl DefaultStrategy {
        pub(crate) fn reduce(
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
    (`AnyComponent` and `ErasedChange` are already in scope via the existing `use crate::erased::{…}` line.)
  - Add the field on `Schedule`:
    ```rust
    pub struct Schedule {
        systems: Vec<Box<dyn System>>,
        reducers: HashMap<TypeId, Box<dyn ErasedReducer>>,
        default_strategy: Option<DefaultStrategy>,
    }
    ```
    The `#[derive(Default)]` continues to work — `Option` defaults to `None`.
  - Add the builder method on `Schedule`:
    ```rust
    /// Registers the [`DefaultStrategy`] used when a proposal targets a component
    /// type with no per-type [`Reducer`] registered. Per-type registrations always
    /// take precedence.
    #[must_use]
    pub fn with_default_strategy(mut self, strategy: DefaultStrategy) -> Self {
        self.default_strategy = Some(strategy);
        self
    }
    ```
  - In `Schedule::step`, rewrite the resolution block (currently `src/schedule.rs:97-106`) to consult the default on miss:
    ```rust
    let resolved: Vec<_> = by_component
        .into_iter()
        .map(|((type_id, entity), changes)| {
            let current = world.raw_get_component(&type_id, entity);
            let next = match self.reducers.get(&type_id) {
                Some(reducer) => reducer.reduce(current, changes),
                None => match self.default_strategy {
                    Some(strategy) => strategy.reduce(current, changes),
                    None => panic!(
                        "schedule has no reducer registered for {:?} and no default strategy set",
                        type_id
                    ),
                },
            };
            (type_id, entity, next)
        })
        .collect();
    ```
  - Update the `# Panics` clause on `Schedule::step`'s doc comment to read: "Panics if a `Set` or `Remove` proposal targets a component type with no registered reducer and the schedule has no default strategy set."

- `src/lib.rs`:
  - Add `DefaultStrategy` to the crate-root re-exports:
    ```rust
    pub use crate::schedule::{DefaultStrategy, Schedule};
    ```
  - Add `DefaultStrategy` to the `prelude` module alongside `Schedule`.

- New file `tests/it-default-reducer.rs`:
  ```rust
  use esc::prelude::*;

  struct Health(i32);
  struct Score(i32);

  fn set_health_to_five(_world: &World) -> Vec<Proposal> {
      // produced unconditionally on the one spawned entity; the test seeds the
      // entity in `World::new` before constructing the schedule.
      // (Pattern intentionally mirrors the Conway test's read-only-system shape.)
      todo!("filled in below")
  }

  // Test 1: default applies on miss.
  #[test]
  fn default_strategy_resolves_proposals_with_no_per_type_reducer() {
      // Build a world with one entity that has no Health component.
      // Build a schedule with only `with_default_strategy(LastWriteWins)`.
      // Run a system that emits `Proposal::set(entity, Health(5))`.
      // Step the schedule. Assert `world.get::<Health>(entity) == Some(&Health(5))`.
  }

  // Test 2: per-type reducer wins when both are present.
  #[test]
  fn per_type_reducer_takes_precedence_over_default_strategy() {
      // Build a world with one entity holding `Score(0)`.
      // Build a schedule with `with_default_strategy(LastWriteWins)` AND
      // `with_reducer::<Score, _>(sum_changes)` where `sum_changes` adds every
      // `Set`'s i32 to the current value.
      // Run a system that emits two `Proposal::set(entity, Score(3))` and
      // `Proposal::set(entity, Score(4))` (one or two systems, doesn't matter).
      // Step the schedule. Assert `world.get::<Score>(entity).unwrap().0 == 7`
      // (or whatever the accumulator yields) — distinct from what
      // `LastWriteWins` would have produced (`4`).
  }
  ```
  Flesh out the bodies per the comments. Keep the components and helpers local to the test file — no production-code additions for test scaffolding.

Verify: `cargo test`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo fmt --check`.

Risk: low. The change is additive — no existing call site touches the new field or method. The only behavioral change for code that doesn't call `with_default_strategy` is the panic message wording, which is acceptable (panic messages are not API).

---

## Step 2 — Migrate the Conway integration test to the new default

Goal: the canonical worked example shows the idiomatic registration when one strategy covers every component.

Changes:

- `tests/it-conway-game-of-life.rs`:
  - Delete the local `last_write_wins` function (currently at `tests/it-conway-game-of-life.rs:41-49`).
  - In `blinker_oscillates_with_period_two` (and any sibling test in the file), replace the per-type registrations:
    ```rust
    let schedule = Schedule::new()
        .with_reducer::<Position, _>(last_write_wins)
        .with_reducer::<Alive, _>(last_write_wins)
        .with_system(life);
    ```
    with the single default registration:
    ```rust
    let schedule = Schedule::new()
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_system(life);
    ```
  - Remove `Reducer` and `ComponentChange` from any `use` lines that no longer need them (the test currently imports them via `esc::prelude::*`, so probably no `use` cleanup is required — verify via clippy).

Verify: `cargo test --test it-conway-game-of-life` passes (the blinker still oscillates), plus the full gate (`cargo test`, clippy, doc).

Risk: low. Pure test-side refactor; production behavior is unchanged from step 1.

---

## Sequencing rationale

Step 1 lands the feature, its panic-message change, its public re-exports, and the contract tests in a single coherent commit — the new code and its proofs travel together. Step 2 is a separate commit because it edits an existing passing test rather than adding new behavior; reviewers can see the production change (step 1) without the migration noise, and the migration commit reads as "use the new feature where it applies."

No deferred items. The feature has no follow-on work beyond what's listed; future strategies (`FirstWriteWins`, `RemovePriority`, …) are additive and can land as separate task folders if and when a user asks.
