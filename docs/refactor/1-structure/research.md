# Refactoring - Research: Project Structure

## Goal of this pass

Bring the codebase to a state where new features can be added without each new contributor first having to repair foundations. Concretely, after this pass:

- There is **one** way to build a bundle of components for a new entity (today there are two parallel paths).
- The user-facing trait surface (`Component`, `System`, `Proposal`) demands only what the framework actually relies on.
- The `Send + Sync` story matches what the scheduler actually does.
- The framework no longer hard-codes 2D-grid assumptions into the only piece of "world shape" it exposes.
- Public API has accessor discipline (no raw public fields on `World`) so we can evolve internals.
- Lint/style baseline is clean (`cargo clippy --all-targets -- -D warnings` passes).

Non-goals: performance work (archetypes, sparse sets), parallel scheduling implementation beyond making the bounds honest, and any new feature work.

## Guiding principle: minimize the public surface

Every `pub` item is a maintenance contract. After this pass, the rule is:

> If a user can build, observe, or consume an item through the framework's public constructors and methods, the item's *internals* (fields, variants, helper modules) stay closed.

Concretely, that means:

- Module paths are not API — only re-exports at the crate root are. Users import from `esc::prelude` or `esc::{World, Schedule, …}`, never `esc::world::World`.
- User-facing types expose accessor methods, not fields. `EntityId`'s inner `u64`, `EntityView`'s `id` field, and `Proposal`'s variant fields all close up.
- Constructors that exist only so the framework itself can build the type (e.g. `Query::new`) become `pub(crate)`.
- Internal helper types (`AnyComponent`, `Erased<C, R>`, `ErasedReducer`, the boxed-bundle storage) are not re-exported.

The principle drives D7, D8, and D9 below, and it tightens the items already decided in D3, §5, and §6.

## In scope

The items below are mechanical or near-mechanical and unblock later work. They will land in this pass:

| # in description.md | Item | Why in scope |
|---|---|---|
| §1 | Unify `EntityBuilder` and `SpawnBuilder` into a single `Components` | Touches every "construct an entity" path; doing it later means redoing every site twice. |
| §2 | Drop `Component: Clone` bound | One-line type signature change; widens the set of usable user types. |
| §5 | Pick one `Proposal`-construction surface | Required before we can change `Proposal::Spawn`'s field to a `Components` without breaking callers. |
| §6 | Hide `World::bounds` behind a method | Pairs naturally with §4 since `Bounds` is changing shape anyway. |
| §8 | `map_or` → `is_some_and` / `is_none_or` | Required for `cargo clippy -D warnings` baseline. |
| §9 | Schedule cleanups (merge `impl` blocks, derive `Default`, inline `reducer_for`, decide on `System::name`) | Cosmetic but unblocks the clippy gate and removes dead code. |
| §10 | Either rename `Query::iter` or implement `IntoIterator` | Needed before more query call sites accumulate. |
| §11 | `#[must_use]` on builder methods | One-line annotations; same family as §1 and §5. |
| §12 | `type AnyComponent = Box<dyn Any + Send + Sync>` | Falls out of §1 — the bundle type itself will use it. |
| §14 | Rename `tests/it-conway-game-of-live.rs` → `…-life.rs`; update `CLAUDE.md` | Trivial. |

## Out of scope (deferred)

- **§13 — Storage rework (archetypes / sparse sets).** Big design change with measurable performance prerequisites. Defer until a real workload demands it.
- **§3 — Actually implementing parallel scheduling with rayon.** Even if we keep the `Send + Sync` bounds, wiring rayon in is its own feature work with its own correctness story (proposal ordering across threads, reducer determinism). What this pass *will* do: make the bounds honest in one direction or the other (see decision D1).

## Open decisions

These need a call before `plan.md` can be concrete. A recommendation is offered for each; push back inline.

### D1 — `Send + Sync`: keep the bounds or drop them?

Today every `System`, `Component`, and `Reducer` is `Send + Sync`, but `Schedule::tick` is single-threaded.

- **Option A — Keep bounds, delete the misleading comments.** Pay the (small) tax of `Send + Sync` on user types now so adding rayon later is a non-breaking change.
- **Option B — Drop bounds.** Honest about today's behavior; adding parallelism later becomes a breaking API change.

**Recommendation: A.** The bounds are cheap, almost every realistic component type satisfies them by default, and ECS frameworks empirically grow into parallel schedulers — taking the breakage hit later is worse than holding the line.

Note: lets keep the bounds, as we will be adding parallelism later

### D2 — `Bounds`: narrow to 2D or generalize?

Today `Bounds.size: (usize, usize)` and the framework presents itself as general ECS.

- **Option A — Narrow.** Rename `Bounds` → `GridBounds2D`, keep the field, document it as a 2D-grid helper. The world's "shape" knob becomes explicitly `Option<GridBounds2D>`.
- **Option B — Generalize to `Vec<usize>`.** Variable-dim grids supported; users pattern-match on length.
- **Option C — Generalize to a `Shape` trait** with user-defined implementors (continuous regions, hex grids, etc.).
- **Option D — Generalize beyond shape: typed resources.** The single-slot `Shape` concept is really a special case of world-level singletons keyed by type. Replace `Shape` with a `Resource` trait (same blanket impl: `Any + Send + Sync + 'static`), store resources in a `HashMap<TypeId, AnyResource>`, and expose `world.insert_resource(r)` / `world.resource::<R>()`. Grid bounds, configuration, timers, RNG seeds — anything a system needs to read — becomes a resource. The framework does not interpret resources; systems do.

**Recommendation: A.** B and C are speculative — no caller exists today besides the Conway test. The honest move is to admit the current `Bounds` is grid-specific, give it a name that says so, and let a future "I need continuous regions" PR introduce a real abstraction with a real second user. (Hidden assumption: the framework is willing to ship more named helpers like this over time, rather than insisting `World` know about all of them.)

Note: Use Option D; `Shape` was implemented first (Option C) and then generalized to typed resources. The single-slot shape was too narrow — any simulation-global data (grid bounds, physics constants, RNG seeds) has the same access pattern. Resources subsume shape as a concept.

### D3 — `Proposal` construction surface

Today the enum variants are `pub` *and* there are `Proposal::set/remove/despawn/spawn()` constructors.

- **Option A — Make variant fields `pub(crate)`; constructors are the only public path.** Lets us evolve the internal representation (e.g., adopt §12's `AnyComponent` alias or store proposals as a packed buffer later) without breaking users.
- **Option B — Variants stay public.** Two parallel surfaces, but maximum flexibility for users to pattern-match.

**Recommendation: A.** Users don't need to pattern-match on `Proposal` — only the scheduler does, and it lives in the same crate. Closing the variants now is the only chance before external code starts pattern-matching. Note: ok

### D4 — `System::run` signature: return `Vec<Proposal>` or write into `&mut Vec<Proposal>`?

Today `fn run(&self, world: &World) -> Vec<Proposal>`. Every system allocates per tick.

- **Option A — Keep returning `Vec<Proposal>`.** Simple, ergonomic. Allocation cost is real but not catastrophic.
- **Option B — Change to `fn run(&self, world: &World, out: &mut Vec<Proposal>)`.** Scheduler can reuse buffers across ticks. Slightly less ergonomic for callers (`out.push(...)` instead of `vec![...]`).

**Recommendation: B**, *but only if* we make the change while the API surface is small (it is: one test calls it). The change is invasive enough that doing it later is much more expensive. The ergonomic cost is small — `vec![...]` becomes `out.extend([...])` or a few `out.push(...)` calls. Note: keep A for now, B is a future if this proves to be too costly on performance

### D5 — `Query::iter` consuming vs `IntoIterator`

Today `Query::iter(self)` consumes. The fix is either `into_iter` (rename) or `impl IntoIterator for Query<'w>` (let `for entity in query` work).

- **Option A — Rename to `into_iter`.** Most explicit, follows std conventions.
- **Option B — `impl IntoIterator`.** Lets `for v in world.query().with::<Pos>()` work directly.
- **Option C — Both.** `into_iter` method + `IntoIterator` impl.

**Recommendation: C.** They cost essentially the same and the for-loop ergonomic is genuinely nicer in test/demo code. Note: ok

### D6 — `System::name()`

Defined, unused.

- **Option A — Delete.**
- **Option B — Use in the missing-reducer panic message** (replace `panic!("schedule has no reducer registered for {:?}", tid)` with something that also names a system whose proposal triggered it).

**Recommendation: A** for now. Wiring it into panic messages requires plumbing the source system through proposal collection, which is its own small design choice. Delete now, add back when there's a reason. Note: ok

### D7 — Module visibility: `pub mod` vs private modules + `pub use`

Today `src/lib.rs:1-7` declares every module `pub`, so the file layout doubles as API. `esc::world::World` is a legal import alongside `esc::prelude::*`. That ties module names — and the existence of `world.rs` vs `entity.rs` vs a future `storage/mod.rs` — to backwards compatibility.

- **Option A — Keep `pub mod …`.** Two valid import paths per type. Maximum flexibility for users.
- **Option B — Make modules `pub(crate)` (or just `mod`), re-export types at the crate root.** One canonical import path per type (`use esc::World;`), and the `prelude` stays as the bulk-import convenience. Module names become free to change.

**Recommendation: B.** Pairs directly with the guiding principle. The `prelude` becomes the documented user surface; everything outside it is "you're holding it wrong." Internal module reshuffling (e.g. D8) becomes a no-op for downstream users.

### D8 — Extract type-erasure into `src/erased.rs`

The framework's one piece of cleverness — type-erased component storage and reducers — is currently split between `world.rs` (the column field type) and `schedule.rs:116-148` (`Erased<C, R>`, `ErasedReducer`, `ChangeErased`).

- **Option A — Status quo.** Keep `ChangeErased` etc. in `schedule.rs`; have `world.rs` and `system.rs` repeat the boxed `dyn Any + Send + Sync` shape inline.
- **Option B — New private module `src/erased.rs`.** Owns:
  - `pub(crate) type AnyComponent = Box<dyn Any + Send + Sync>;`
  - `pub(crate) type AnyResource = Box<dyn Any + Send + Sync>;`
  - `pub(crate) struct Erased<C, R>(R, PhantomData<C>);`
  - `pub(crate) trait ErasedReducer: Send + Sync { … }`
  - `pub(crate) enum ChangeErased { Set(AnyComponent), Remove }`
  
  `schedule.rs` becomes pure orchestration; `world.rs`, `system.rs`, and `resource.rs` import from `erased` instead of repeating the boxed trait-object definition.

**Recommendation: B.** This is the one grouping that pays for itself even at the current crate size, because the erasure machinery is a coherent concept that currently leaks across three files. Subsumes the bare-alias version of §12.

### D9 — Close internal fields on user-facing types

The minimization principle applied to today's leaks:

- `entity.rs:1`: `pub struct EntityId(pub u64);` — the `u64` is an implementation choice (could become a generational index later). Users never construct `EntityId` themselves; they only receive one from `World::spawn` and pass it back. Field should be `pub(crate)`.
- `query.rs:64`: `pub struct EntityView<'w> { pub id: EntityId, world: &'w World }` — replace public field with `pub fn id(&self) -> EntityId`.
- `query.rs:11`: `pub fn Query::new(world)` — used only by `World::query()` in the same crate. Make `pub(crate)`.
- (Already covered by D3) `system.rs`: `Proposal` variant fields → `pub(crate)`.
- (Already covered by D8) `AnyComponent` is not re-exported.

**Recommendation: apply all four.** Each is a one-line change; together they make the user-facing types opaque tokens that can evolve without breaking callers.

### D10 — Generalize `Shape` to typed resources

After D2 landed as a `Shape` trait with a single type-erased slot on `World`, the pattern was recognized as a general one: any simulation-global data that systems need to read (grid bounds, physics constants, RNG seeds, configuration) has exactly the same access pattern — insert once, read by type during `System::run`.

- **Option A — Keep `Shape` as a single slot.** One resource per world; additional global data requires ad-hoc solutions.
- **Option B — Replace `Shape` with a multi-slot `Resource` system.** `World` stores a `HashMap<TypeId, AnyResource>` behind a `Resources` struct. `world.insert_resource(r)` adds any `Resource`-bounded type; `world.resource::<R>()` retrieves it. `Resource` trait has the same blanket impl as `Component` (`Any + Send + Sync + 'static`). The `Shape` trait and `World::with_shape` constructor are removed.

**Recommendation: B.** The single-slot design was immediately limiting. Multiple resources per world is the standard ECS pattern (Bevy, Legion, etc.) and the implementation is a straightforward generalization. Note: ok

### D11 — Tighten public re-exports

After all types stabilized, audit which re-exports users actually need to name in their code:

- `EntityView` — received from query iteration, but users interact through `for v in query` without naming the type. Remove from re-exports.
- `QueryIter` — the `IntoIterator` associated type. Users never construct or name it. Remove from re-exports.
- `Component` and `Resource` — blanket-impl traits. Users never `impl Component for X`; the blanket covers all qualifying types. Keep for now (users may want them as generic bounds).

**Recommendation: remove `EntityView` and `QueryIter`.** Both are implementation details of the query system that users receive but never name. Note: ok

### D12 — `Reducer` from a plain function

`System` has a blanket impl for `Fn(&World) -> Vec<Proposal>`, so a system can be a bare function. `Reducer<C>` had no equivalent.

- **Option A — Trait-object only.** Every reducer is a named type implementing `Reducer<C>`.
- **Option B — Add a blanket impl** for `Fn(Option<&C>, Vec<ComponentChange<C>>) -> Option<C>`, so a closure or `fn` is a reducer.

**Recommendation: B.** Symmetry with `System`; the test reducer becomes a free `last_write_wins` function instead of a `LastWriteWins` unit struct. Note: ok

### D13 — Document the public API

The crate shipped with no doc comments.

**Recommendation: add `//!` headers on every module and `///` comments on every public item** (plus short notes on the internal `erased.rs` machinery), and add `cargo doc` with warnings denied to the verification gate. Note: ok

### D14 — Idiomatic naming pass

An audit against the Rust API guidelines flagged several non-idiomatic names.

**Recommendation: rename them all.**

- `Schedule::tick` → `step`; `Schedule::system` / `reducer` → `with_system` / `with_reducer` (verb-prefixed builders, like `Query::with`).
- `World` keyed accessors → `get` / `insert` / `remove` / `contains` (mirroring `HashMap`); entity-liveness → `exists`; resource accessors stay qualified (`insert_resource` / `resource`).
- `insert` and `insert_resource` return the displaced value (`Option<_>`), like `HashMap::insert`.
- `Components` → `ComponentBundle` (singular type name); `ChangeErased` → `ErasedChange` (consistent `Erased*` prefix).
- Drop the redundant `'static` from `Component` / `Resource` (`Any` already implies it); move the `Component` bound off the `ComponentChange` enum definition.

Only the `insert` return value is a behavior change; the rest are pure renames. Note: ok

### D15 — Descriptive identifiers

Local bindings and parameters used terse abbreviations (`tid`, `e`, `c`, `v`, …).

**Recommendation: expand every value binding to a full word** across `src/` and `tests/` (`tid` → `type_id`, `e` → `entity`, and so on). Single-letter generic type parameters (`C`, `R`, `S`) and the `'w` lifetime stay — those are idiomatic. `Erased` also becomes a named-field struct (no `self.0`), and `Resources`' field is renamed `by_type`. Note: ok

### D16 — Rename the crate to `esc`

The package was `esc-framework`, though the crate doc and prose already call it "ESC".

**Recommendation: rename the package to `esc`** so imports read `use esc::prelude::*;`. The repository directory keeps its name — renaming it is a filesystem move outside the crate. Note: ok

## Sequencing notes / risk

- §1, §5, §12 are entangled: unifying the builders means choosing the shape of `Proposal::Spawn`'s payload, which means deciding D3 first.
- D2 and §6 should land together — changing `Bounds`' name and hiding the field is one user-facing change.
- D1, D2, D3, D5, D7, D8, D9 are all observable to downstream users. Today there are none, so this is the cheapest time to make these changes.
- D7 (module visibility flip) is best done early — once it's in place, every subsequent step trivially keeps the new module-name freedom.
- D8 (extract `erased.rs`) replaces §12 as a free-standing step. It depends on no other decision, but `schedule.rs` is easier to read afterward, so doing it before the bundle refactor pays off.
- §14's filename rename is a `git mv` plus a one-line edit in `CLAUDE.md`. Keep it in its own commit so the rename is reviewable.
- D10 (resources) supersedes D2's `Shape` — the single-slot shape was an intermediate step that was generalized immediately after landing.
- D11 (tighten re-exports) should come last — after all types are stable, audit what users actually need to name.
- D12–D16 are post-plan: closure reducers, documentation, the idiomatic-naming pass, descriptive identifiers, and the crate rename landed after steps 1–12 and are appended here to keep the record complete.

## What `plan.md` will contain

Assuming the recommendations above stand, `plan.md` will lay out, in order:

1. Lint/style sweep (§8 + §9 + §11 + §14 + D6).
2. Module visibility flip (D7).
3. Extract `erased.rs` (D8, subsumes §12).
4. Drop `Component: Clone` (§2).
5. Honest `Send + Sync` (D1).
6. Close `Proposal` variants (§5 / D3).
7. Close `EntityId` and `EntityView` (D9).
8. Unify builders into `Components` (§1).
9. `Shape` trait + hide `World::bounds` (§4 / D2 + §6).
10. `Query` ergonomics (§10 / D5).
11. Generalize `Shape` to typed resources (D10): replace single-slot `Shape` with multi-slot `Resource` system, extract `resource.rs` module, add `AnyResource` alias to `erased.rs`.
12. Tighten public re-exports (D11): remove `EntityView` and `QueryIter` from crate root and prelude.
13. `Reducer` from a plain function (D12).
14. Document the public API (D13).
15. Idiomatic naming pass (D14).
16. Descriptive identifiers (D15).
17. Rename the crate to `esc` (D16).

D4 (system-signature change) is deferred per the inline note. Each step is self-contained and leaves `cargo test` and `cargo clippy --all-targets -- -D warnings` green — and, from step 14 on, `cargo doc` with warnings denied.
