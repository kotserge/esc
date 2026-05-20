# Refactoring - Plan: Project Structure

Concrete steps to implement the decisions from `research.md`. Each step ends with `cargo test` and `cargo clippy --all-targets -- -D warnings` green, and is intended to be a single commit.

Decisions baked in:

- D1: keep `Send + Sync` bounds; remove misleading parallelism comments; lock with a compile-time `Send + Sync` assertion.
- D2: introduce a `Shape` trait; move `Bounds` / `BoundaryConditions` out of the framework into the Conway test as a user-defined `GridBounds2D`. Then superseded by D10.
- D3: `Proposal` variant fields become `pub(crate)`.
- D4: keep `System::run -> Vec<Proposal>` (deferred).
- D5: both `Query::into_iter` and `impl IntoIterator for Query`.
- D6: delete `System::name()`.
- D7: modules become `pub(crate)`; user-visible types are re-exported at the crate root.
- D8: extract type-erasure machinery into private `src/erased.rs` (subsumes §12). Extended with `AnyResource` alias.
- D9: close `EntityId.0`, `EntityView.id`, `Query::new` (plus already-covered `Proposal` variants and `AnyComponent`).
- D10: generalize single-slot `Shape` to multi-slot typed resources (`Resource` trait, `Resources` struct, `resource.rs` module).
- D11: tighten public re-exports — remove `EntityView` and `QueryIter` from crate root and prelude.
- D12: add a blanket `Reducer` impl so closures and `fn`s are reducers.
- D13: document every public item; `cargo doc` (warnings denied) joins the verification gate.
- D14: idiomatic-naming pass — `tick`→`step`, `with_system`/`with_reducer`, `World` accessors, `ComponentBundle`, `ErasedChange`, drop redundant `'static`, `insert` returns the displaced value.
- D15: expand abbreviated identifiers to full words.
- D16: rename the crate `esc-framework` → `esc`.

Guiding principle (from `research.md`): if a user can build, observe, or consume an item through public constructors and methods, the internals stay closed.

---

## Step 1 — Lint/style baseline (§8, §9, §11, §14, D6)

Goal: clean clippy baseline before any structural change rides on top.

Changes:

- `src/world.rs:63`: `map_or(false, |c| c.contains_key(&entity))` → `is_some_and(|c| c.contains_key(&entity))`.
- `src/query.rs:53`: same `map_or(false, …)` → `is_some_and`.
- `src/query.rs:56`: `map_or(true, |c| !c.contains_key(&e))` → `is_none_or(|c| !c.contains_key(&e))`.
- `src/schedule.rs`: merge the two `impl Schedule { … }` blocks (lines 20 and 44) into one.
- `src/schedule.rs`: add `impl Default for Schedule`. Make `Schedule::new()` delegate to `Default::default()`. (Both fields support `Default`, so a `#[derive(Default)]` works.)
- `src/schedule.rs:39-41`: inline `Schedule::reducer_for` at its single call site (`:90`); delete the helper.
- `src/system.rs:5-7`: delete `System::name()`.
- `#[must_use]` on builder methods returning `Self`: `Schedule::system`, `Schedule::reducer`, `Query::with`, `Query::without`, `EntityBuilder::with`, `SpawnBuilder::with`, `Proposal::spawn`.
- Rename `tests/it-conway-game-of-live.rs` → `tests/it-conway-game-of-life.rs` (`git mv`). Update the single-test example in `CLAUDE.md`.

Verify: `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`.

---

## Step 2 — Module visibility flip (D7)

Goal: stop exposing the file layout as API; the `prelude` plus explicit re-exports become the user surface.

Changes:

- `src/lib.rs`:
  - `pub mod component;` → `mod component;` (and same for `entity`, `query`, `reducer`, `schedule`, `system`, `world`).
  - Add explicit re-exports at the crate root, mirroring the `prelude` contents:
    ```rust
    pub use crate::component::Component;
    pub use crate::entity::EntityId;
    pub use crate::query::{EntityView, Query};
    pub use crate::reducer::{ComponentChange, Reducer};
    pub use crate::schedule::Schedule;
    pub use crate::system::{Proposal, System, SpawnBuilder};
    pub use crate::world::{BoundaryConditions, Bounds, World};
    ```
    (Note: `SpawnBuilder`, `Bounds`, `BoundaryConditions` will be deleted in later steps; the re-exports are removed in those steps. They're listed here to keep this step minimal.)
  - The `pub mod prelude { … }` block stays — it remains the canonical bulk import.
- Re-export `EntityView` (currently reachable only via `esc::query::EntityView`; the prelude doesn't include it). Add to both crate-root re-exports and the prelude.
- After this step, `use esc::world::World;` no longer compiles for external code, but `use esc::World;` and `use esc::prelude::*;` do.

Verify: tests + clippy + fmt green. Internal `use crate::component::…` etc. continue to work unchanged; only the *public* paths shift.

---

## Step 3 — Extract `erased.rs` (D8, subsumes §12)

Goal: collect the type-erasure machinery in one private module.

Changes:

- New file `src/erased.rs`:
  ```rust
  use std::any::Any;
  use std::marker::PhantomData;
  use crate::component::Component;
  use crate::reducer::{ComponentChange, Reducer};

  pub(crate) type AnyComponent = Box<dyn Any + Send + Sync>;

  pub(crate) enum ChangeErased {
      Set(AnyComponent),
      Remove,
  }

  pub(crate) trait ErasedReducer: Send + Sync {
      fn reduce(
          &self,
          current: Option<&(dyn Any + Send + Sync)>,
          changes: Vec<ChangeErased>,
      ) -> Option<AnyComponent>;
  }

  pub(crate) struct Erased<C, R>(pub(crate) R, pub(crate) PhantomData<C>);

  impl<C: Component, R: Reducer<C>> ErasedReducer for Erased<C, R> {
      fn reduce(
          &self,
          current: Option<&(dyn Any + Send + Sync)>,
          changes: Vec<ChangeErased>,
      ) -> Option<AnyComponent> {
          let current = current.and_then(|a| a.downcast_ref::<C>());
          let typed = changes
              .into_iter()
              .map(|c| match c {
                  ChangeErased::Set(v) => {
                      ComponentChange::Set(*v.downcast::<C>().expect("BUG: type-erased layer violated"))
                  }
                  ChangeErased::Remove => ComponentChange::Remove,
              })
              .collect();
          self.0.reduce(current, typed).map(|v| Box::new(v) as _)
      }
  }
  ```
- `src/lib.rs`: add `mod erased;` (private — never re-exported).
- `src/schedule.rs`: delete `Erased`, `ErasedReducer`, `ChangeErased` from the bottom of the file; `use crate::erased::{AnyComponent, ChangeErased, ErasedReducer, Erased};` at the top.
- Inside `Schedule::reducer`, the `Box::new(Erased::<C, R>(r, PhantomData))` line stays — `Erased`'s fields are `pub(crate)` so construction works.
- `src/world.rs`: replace inline `Box<dyn Any + Send + Sync>` with `AnyComponent`. Affected lines: the `columns` field type, `raw_get`'s return reference type (stays bare `dyn Any + Send + Sync`), `raw_insert`'s parameter, `column`'s return type.
- `src/system.rs`: replace `Box<dyn Any + Send + Sync>` in `Proposal::Set::value` and `Proposal::Spawn::components` with `AnyComponent`.

Verify: tests + clippy still green. `schedule.rs` should be visibly shorter.

---

## Step 4 — Drop `Component: Clone` (§2)

Goal: stop forcing `Clone` on user component types.

Changes:

- `src/component.rs`:
  ```rust
  use std::any::Any;
  pub trait Component: Any + Send + Sync + 'static {}
  impl<T: Any + Send + Sync + 'static> Component for T {}
  ```
- Audit: if any framework code relied on `C: Clone` via the `Component` bound, surface it in the diff rather than silently re-adding the bound. Existing review says the framework does not.

Verify: tests + clippy still green. Conway's `Pos: Copy` and `Alive: Copy` are unaffected.

---

## Step 5 — Honest `Send + Sync` story (D1)

Goal: keep the bounds, kill the misleading comments, lock the invariant with a test.

Changes:

- `src/schedule.rs`: at the top of `tick`, replace the two "parallel over …" comments (lines 46 and 86) with a single one-line comment stating that scheduling is currently sequential and the `Send + Sync` bounds are kept so future parallelism is a non-breaking change.
- New file `tests/it-thread-safety.rs`:
  ```rust
  use esc::prelude::*;

  fn assert_send_sync<T: Send + Sync>() {}

  #[test]
  fn schedule_and_world_are_send_sync() {
      assert_send_sync::<Schedule>();
      assert_send_sync::<World>();
  }
  ```

Verify: tests + clippy still green.

---

## Step 6 — Close `Proposal` variants (§5 / D3)

Goal: variants are an implementation detail; constructors are the only public path.

Changes:

- `src/system.rs`: each variant field of `Proposal::{Set, Remove, Spawn, Despawn}` becomes `pub(crate)`. Variant *names* remain public (required to keep the enum public at all); the *fields* close.
- No call-site changes required: the Conway test and the despawn regression test already use only the constructors.

Verify: tests + clippy still green. External pattern-matching on `Proposal` is now a compile error — which is the intent.

---

## Step 7 — Close `EntityId` and `EntityView` (D9)

Goal: opaque tokens for the two types users hold.

Changes:

- `src/entity.rs`:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
  pub struct EntityId(pub(crate) u64);
  ```
- `src/query.rs`:
  ```rust
  pub struct EntityView<'w> {
      id: EntityId,
      world: &'w World,
  }

  impl<'w> EntityView<'w> {
      pub fn id(&self) -> EntityId { self.id }
      // existing get/has methods unchanged
  }
  ```
  Update the construction site at `query.rs:59` accordingly.
- `src/query.rs:11`: `pub fn Query::new` becomes `pub(crate) fn Query::new`. The only caller is `World::query()`.
- Update call sites in tests:
  - `tests/it-conway-game-of-life.rs:23`, `:33`, `:65`: `c.id` → `c.id()`.
  - `tests/it-despawn-clears-entity-id.rs`: `v.id` → `v.id()`.

Verify: tests + clippy still green.

---

## Step 8 — Unify `EntityBuilder` and `SpawnBuilder` into `Components` (§1)

Goal: one builder pattern for "a bag of components destined for some entity."

Changes:

- New file `src/bundle.rs`:
  ```rust
  use std::any::TypeId;
  use crate::component::Component;
  use crate::erased::AnyComponent;

  #[derive(Default)]
  pub struct Components {
      pub(crate) parts: Vec<(TypeId, AnyComponent)>,
  }

  impl Components {
      pub fn new() -> Self { Self::default() }

      #[must_use]
      pub fn with<C: Component>(mut self, c: C) -> Self {
          self.parts.push((TypeId::of::<C>(), Box::new(c)));
          self
      }
  }
  ```
- `src/lib.rs`: `mod bundle;` (private), `pub use crate::bundle::Components;`, add to prelude.
- `src/system.rs`:
  - `Proposal::Spawn { components: Vec<…> }` → `Proposal::Spawn { bundle: Components }` (field stays `pub(crate)` from step 6).
  - Delete `SpawnBuilder`.
  - `Proposal::spawn()` returns `Components` (so the existing `Proposal::spawn().with(...).with(...).build()` call shape needs a `Components::build(self) -> Proposal { Proposal::Spawn { bundle: self } }` method). Add that method to `Components`.
  - Remove the `SpawnBuilder` re-export added in step 2.
- `src/world.rs`:
  - Delete `EntityBuilder`.
  - `World::spawn` signature changes:
    ```rust
    pub fn spawn(&mut self, bundle: Components) -> EntityId {
        let id = self.allocate_id();
        for (tid, v) in bundle.parts {
            self.raw_insert(tid, id, v);
        }
        id
    }
    ```
- `src/schedule.rs`: the spawn-apply loop consumes `bundle.parts` instead of `components`.
- Test updates:
  - `tests/it-conway-game-of-life.rs`:
    ```rust
    let id = world.spawn(Components::new().with(Pos { x, y }));
    if x == 2 && (1..=3).contains(&y) {
        world.insert(id, Alive);
    }
    ```
  - `tests/it-despawn-clears-entity-id.rs`: `world.spawn().id()` → `world.spawn(Components::new())`.

Verify: tests + clippy still green.

Risk: most invasive step in the plan. Doing it after steps 1–7 means it lands on top of a clean baseline (lints, module discipline, type-erasure module).

---

## Step 9 — `Shape` trait + hide `World::bounds` (§4 / D2 + §6)

Goal: framework owns the slot, not the contents. Intermediate step — superseded by Step 11.

Changes:

- `src/world.rs`:
  - Delete `Bounds` and `BoundaryConditions`.
  - Add `Shape` trait with blanket impl:
    ```rust
    pub trait Shape: std::any::Any + Send + Sync + 'static {}
    impl<T: std::any::Any + Send + Sync + 'static> Shape for T {}
    ```
  - `World` field: `pub bounds: Option<Bounds>` → `shape: Option<Box<dyn Any + Send + Sync>>` (private).
  - Constructors:
    ```rust
    impl World {
        pub fn new() -> Self { /* shape = None */ }
        pub fn with_shape<S: Shape>(shape: S) -> Self { /* shape = Some(Box::new(shape)) */ }
    }
    impl Default for World { fn default() -> Self { Self::new() } }
    ```
  - Typed accessor:
    ```rust
    pub fn shape<S: Shape>(&self) -> Option<&S> {
        self.shape.as_ref()?.downcast_ref::<S>()
    }
    ```
- `src/lib.rs`: remove `Bounds` and `BoundaryConditions` re-exports (from step 2); add `Shape` re-export and prelude entry.
- `tests/it-conway-game-of-life.rs`:
  - Define `struct GridBounds2D { size: (i32, i32), boundary: BoundaryConditions }` and `enum BoundaryConditions { Periodic, Reflective, Open }` locally.
  - `World::new(Some(Bounds { … }))` → `World::with_shape(GridBounds2D { … })`.
  - `world.bounds.as_ref().expect("…")` → `world.shape::<GridBounds2D>().expect("…")`.
- `tests/it-despawn-clears-entity-id.rs`: `World::new(None)` → `World::new()`.

Verify: tests + clippy still green. Conway test behaves identically; only the bounds-fetching call shape moves.

---

## Step 10 — `Query` iteration ergonomics (§10 / D5)

Goal: support both `query.into_iter()` and `for v in query`.

Changes:

- `src/query.rs`:
  - Rename `Query::iter(self)` → `Query::into_iter(self)`. Body unchanged.
  - Define a concrete `pub struct QueryIter<'w> { … }` whose internals carry the candidate-set boxed iterator and the `with` / `without` filter sets. Have `Query::into_iter` return `QueryIter<'w>`.
  - `impl<'w> Iterator for QueryIter<'w> { type Item = EntityView<'w>; … }`.
  - `impl<'w> IntoIterator for Query<'w> { type Item = EntityView<'w>; type IntoIter = QueryIter<'w>; fn into_iter(self) -> Self::IntoIter { self.into_iter() } }`.
  - Re-export `QueryIter` at the crate root + prelude.
- Test updates where for-loops read more naturally than `.into_iter().map(…)`. Specifically the `for cell in world.query().with::<Pos>()` form in `tests/it-conway-game-of-life.rs:30-55` can stay as `.into_iter().map(…).collect()` if that reads better; leave aesthetic call sites alone.

Verify: tests + clippy still green.

---

## Step 11 — Generalize `Shape` to typed resources (D10)

Goal: replace the single-slot `Shape` with a multi-slot resource system that can hold any number of world-level singletons keyed by type.

Changes:

- New file `src/resource.rs`:
  ```rust
  use crate::erased::AnyResource;
  use std::any::{Any, TypeId};
  use std::collections::HashMap;

  pub trait Resource: Any + Send + Sync + 'static {}
  impl<T: Any + Send + Sync + 'static> Resource for T {}

  #[derive(Default)]
  pub(crate) struct Resources {
      map: HashMap<TypeId, AnyResource>,
  }

  impl Resources {
      pub(crate) fn insert<R: Resource>(&mut self, r: R) { ... }
      pub(crate) fn get<R: Resource>(&self) -> Option<&R> { ... }
  }
  ```
- `src/erased.rs`: add `pub(crate) type AnyResource = Box<dyn Any + Send + Sync>;` alongside `AnyComponent`.
- `src/world.rs`:
  - Delete `Shape` trait (moves to `resource.rs` as `Resource`).
  - Replace `shape: Option<Box<dyn Any + Send + Sync>>` field with `resources: Resources`.
  - Delete `World::with_shape(s)` constructor.
  - `World::insert_resource(r)` and `world.resource::<R>()` delegate to `Resources`.
- `src/lib.rs`: add `mod resource;`, replace `Shape` re-export with `Resource`.
- `tests/it-conway-game-of-life.rs`:
  - `World::with_shape(GridBounds2D { … })` → `World::new()` + `world.insert_resource(GridBounds2D { … })`.
  - `world.shape::<GridBounds2D>()` → `world.resource::<GridBounds2D>()`.

Verify: tests + clippy still green.

---

## Step 12 — Tighten public re-exports (D11)

Goal: remove types from the public surface that users never need to name.

Changes:

- `src/lib.rs`: remove `EntityView` and `QueryIter` from both the crate-root re-exports and the `prelude`. Both types remain `pub` in `query.rs` (they must be — they appear in trait associated types and return positions) but are no longer surfaced as first-class imports.
  - `EntityView` — users receive it from query iteration but interact via methods; naming it in a type signature is rare.
  - `QueryIter` — the `IntoIterator::IntoIter` associated type. Users never construct or name it.

Verify: tests + clippy still green. Existing tests use neither type by name.

---

## Step 13 — `Reducer` from a plain function (D12)

Goal: a closure or `fn` is a reducer, mirroring the `System` blanket impl.

Changes:

- `src/reducer.rs`: add `impl<C, F> Reducer<C> for F where C: Component, F: Fn(Option<&C>, Vec<ComponentChange<C>>) -> Option<C> + Send + Sync + 'static`.
- `tests/it-conway-game-of-life.rs`: replace the `LastWriteWins` unit struct with a free `last_write_wins` function.

Verify: tests + clippy still green.

---

## Step 14 — Document the public API (D13)

Goal: every public item carries a doc comment.

Changes:

- `//!` headers on every module; `///` on every public type and method, plus short notes on the internal `erased.rs` pieces.
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` joins the verification gate from here on.

Verify: tests + clippy + doc green.

---

## Step 15 — Idiomatic naming pass (D14)

Goal: align names with the Rust API guidelines.

Changes:

- `src/schedule.rs`: `tick` → `step`; `system` / `reducer` → `with_system` / `with_reducer`.
- `src/world.rs`: keyed accessors → `get` / `insert` / `remove` / `contains`; entity-liveness → `exists`; `insert` and `insert_resource` return the displaced `Option<_>`.
- `src/component.rs`: `Components` → `ComponentBundle`; drop `'static` from `Component`; move the `Component` bound off the `ComponentChange` enum.
- `src/resource.rs`: drop `'static` from `Resource`.
- `src/erased.rs`: `ChangeErased` → `ErasedChange`.
- `src/system.rs`: blanket-impl parameter `w` → `world`.
- Update every call site (`schedule.rs`, `query.rs`, the tests).

Verify: tests + clippy + doc green.

---

## Step 16 — Descriptive identifiers (D15)

Goal: no abbreviated value bindings.

Changes:

- Expand every short binding and parameter across `src/` and `tests/` (`tid` → `type_id`, `e` → `entity`, `c` → `component` / `column`, …). Generic type parameters and lifetimes stay single-letter.
- `src/erased.rs`: `Erased` becomes a named-field struct (`reducer`, `_marker`), so the reducer is `self.reducer`, not `self.0`.
- `src/resource.rs`: rename the `Resources` field `map` → `by_type`.

Verify: tests + clippy + doc green.

---

## Step 17 — Rename the crate to `esc` (D16)

Goal: the package name matches the "ESC" the docs already use.

Changes:

- `Cargo.toml`: `name = "esc-framework"` → `name = "esc"`.
- Replace `esc_framework` with `esc` in the three integration tests, the `lib.rs` prelude doc, `CLAUDE.md`, and these refactor docs.

Verify: tests + clippy + doc green.

---

## Out-of-this-plan items

- D4 — switching `System::run` to `&mut Vec<Proposal>`: deferred. Re-evaluate when there is a measured tick-rate problem.
- §13 — storage rework: deferred.
- §3 — actual parallel scheduling via rayon: deferred. Step 5 keeps the bounds and the compile-time assertion honest until then.

## Sequencing rationale

Steps 1–3 build the clean baseline: lints green, modules private, type-erasure pulled out. Steps 4–7 are independent small wins applied to that baseline (each tightens one surface). Steps 8–10 are the API-shape changes that depend on the baseline being in place. Step 11 generalizes the shape concept that landed in step 9 into a full resource system. Step 12 is a final tightening pass on the public surface once all types are stable. Steps 13–17 are post-plan polish on the stabilized structure — closure reducers, documentation, the idiomatic-naming pass, descriptive identifiers, and the crate rename.

Each step ends green. One commit per step.
