# Refactoring - Description: Project Structure

The project has grown from a proof of concept and needs some cleanup. The items below were collected from a review of `src/` and the Conway integration test against three lenses: Rust idioms, clean code, and module structure. They are listed roughly in order of leverage — the first few are cheap and unlock the later ones.

## 1. Unify `EntityBuilder` and `SpawnBuilder` (the standing TODOs)

`EntityBuilder` (`src/world.rs:104`) and `SpawnBuilder` (`src/system.rs:62`) both accumulate the same payload: `Vec<(TypeId, Box<dyn Any + Send + Sync>)>`. The TODO comments on both already flag this. Extract a single `ComponentBundle` type and reuse it in:

- `Proposal::Spawn { bundle: ComponentBundle }`
- `World::spawn` returning an `EntityBuilder` that wraps the same bundle (or fills the world directly through the bundle)
- the spawn-apply loop at `src/schedule.rs:107-112`

This collapses three near-identical insertion paths into one and gives the codebase a single name for "an unborn entity's components."

## 2. Drop the `Component: Clone` bound

`src/component.rs:3` requires `Clone` on every component. The framework never clones: `Erased::reduce` moves out of the box (`src/schedule.rs:141`), and `Reducer<C>` takes `Option<&C>` plus an owned `Vec<ComponentChange<C>>`. Removing `Clone` lets users store handles, channels, `Arc<Mutex<…>>` wrappers, etc., without wrapping them.

## 3. Decide what `Send + Sync` means

The bounds on `System`, `Component`, and `Reducer`, plus the comments in `tick` ("parallel over systems", "parallel over groups"), all promise concurrency the implementation does not deliver — `tick` is straight-line `.iter().map().collect()`. Two acceptable resolutions:

- **Actually parallelize.** Pull in rayon, parallelize the systems phase and the per-group reduce phase. Keep the bounds.
- **Stay sequential.** Drop `Send + Sync` from `Component`/`System`/`Reducer`, delete the misleading comments, and revisit when concurrency is on the roadmap.

Either way, code and prose should agree.

## 4. Generalize or narrow `Bounds`

`Bounds.size: (usize, usize)` (`src/world.rs:131`) is 2D-specific in a framework that — per the project scope memo — is meant to be a general ECS. Two paths:

- **Narrow scope:** rename to `GridBounds` and acknowledge in the README that built-in bounds are 2D.
- **Generalize:** make the shape variable (`Vec<usize>`, a const-generic `[usize; N]`, or a `Shape` trait), so 1D simulations, 3D worlds, or continuous regions can all live under the same word.

The current shape silently forces every user of `world.bounds` into a 2D mental model.

## 5. Pick one Proposal-construction surface

`Proposal`'s variants are `pub` (`src/system.rs:20`) **and** there are constructor helpers `Proposal::set/remove/despawn/spawn()` (`src/system.rs:38-58`). Two parallel ways to build the same value. Either:

- Make the variant fields `pub(crate)` and force users through the constructors (lets us change the internal representation later), or
- Document both and lean in.

Pick one and apply it consistently.

## 6. Hide the `World` internal accessors

Several methods are `pub(crate)` solely so `Schedule` can poke at type-erased state (`raw_get`, `raw_insert`, `raw_remove`, `allocate_id`, `column`, `entities`). That's fine, but: `world.bounds` is a fully `pub` field (`src/world.rs:6`), which means once any user reads it directly (the Conway test already does, at `tests/it-conway-game-of-live.rs:26`), we lose the ability to validate, lazy-init, or evolve it. Swap to `pub fn bounds(&self) -> Option<&Bounds>`.

## 7. Avoid per-tick allocation in systems

`System::run` returns `Vec<Proposal>` (`src/system.rs:8`). That is one allocation per system per tick — and `Proposal::Spawn` carries another nested `Vec`. Change the signature to take a `&mut Vec<Proposal>` out-param so the scheduler can reuse buffers across ticks. Worth doing before downstream users build assumptions on the current signature.

## 8. Modernize Option boolean idioms

Three sites use `map_or(false, …)` or `map_or(true, …)` where `is_some_and` / `is_none_or` (stable on edition 2024) read more clearly:

- `src/world.rs:63` — `World::has`
- `src/query.rs:53` — the `with` check
- `src/query.rs:56` — the `without` check

## 9. Schedule cleanups

- Two separate `impl Schedule { … }` blocks in `src/schedule.rs:20` and `:44` — merge.
- `Schedule::new()` exists without `impl Default for Schedule` — clippy's `new_without_default` lint. Derive `Default` (both fields support it) and have `new` delegate.
- `Schedule::reducer_for` (`src/schedule.rs:39-41`) is a one-liner used at exactly one call site (`:90`). Inline it.
- `System::name()` (`src/system.rs:5-7`) is defined and unused. Either wire it into the missing-reducer panic and future logging, or delete it.

## 10. Iterator ergonomics

`Query::iter(self)` consumes `self`, which is unusual for an `iter` named method. Either rename to `into_iter`, or implement `IntoIterator for Query<'w>` so `for entity in query` works directly.

## 11. Mark builder methods `#[must_use]`

Every builder method that returns `Self` should carry `#[must_use]` so a forgotten `.with(...)` is a warning, not silent data loss: `Schedule::system`, `Schedule::reducer`, `Query::with`, `Query::without`, `EntityBuilder::with`, `SpawnBuilder::with`, `Proposal::spawn`.

## 12. Type alias for the erased box

`Box<dyn Any + Send + Sync>` appears ~10 times across `world.rs`, `schedule.rs`, and `system.rs`. A `type AnyComponent = Box<dyn Any + Send + Sync>;` (re-exported from `component.rs`) shortens signatures and gives the type a name we can grep for later.

## 13. Storage layer — flag for the future

The world stores components as `HashMap<TypeId, HashMap<EntityId, Box<dyn Any>>>`. Every component access is two hash lookups plus a downcast, and every insertion allocates. This is fine for a teaching framework, but worth flagging: if performance ever becomes a requirement, an archetype layout or sparse-set storage is the standard ECS answer. Not an action item now — just acknowledged.

## 14. Test cleanup

- Filename typo: `tests/it-conway-game-of-live.rs` → `…life.rs`. The test name and the `cargo test --test …` example in `CLAUDE.md` both carry the typo.
- The pattern `c.get::<Pos>().unwrap()` appears four times in the test. Not worth abstracting today, but if the test suite grows, a small `expect_component::<C>(&view)` helper would tighten things.

## Suggested ordering

1. The bug fix from `docs/bug/1-entitiy-id-leak/` (separate work item, but blocks anything that relies on `World::contains` being correct).
2. §1 (unify the builders) and §2 (drop `Clone`) — small, mechanical, and they sharpen the type signatures touched by everything else.
3. §3 (`Send + Sync` decision) and §4 (`Bounds` decision) — both are *decisions* before they are diffs; resolve direction first.
4. §5–§12 in any order; each is independent.
5. §13 stays as a note in this document until a real performance constraint shows up.
