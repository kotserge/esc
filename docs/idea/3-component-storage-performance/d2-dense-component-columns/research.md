# Idea 3 · D2 — Research: Dense component columns

Sub-idea of `docs/idea/3-component-storage-performance/`. Resolves the open
questions the umbrella doc's **D2** section raised, each with a recommendation for
inline `Note:` review before `plan.md`.

## Goal

Kill the per-stored-value `Box<dyn Any + Send + Sync>`. Replace each component
column — today `HashMap<EntityId, AnyComponent>` of individually boxed values —
with a type-erased *dense* column owning its `C` values inline (`Vec<C>` + an
`EntityId → index` map behind an erased vtable). Storage-side only: the proposal →
reduce → apply pipeline keeps handing values around boxed (that is D4). The
storage field is `pub(crate)`, so this is an internal rewrite with no public API
change — the success criterion is "every existing test passes unchanged, and the
bench suite moves the way this doc predicts."

## The contract — what stays the same

- **"Any `Any + Send + Sync` is a component."** No `PartialEq`, no `Clone`, no
  layout/`#[repr]` constraint, no per-type registration call. Zero-sized marker
  components keep working (`Vec<ZST>` stores no payload; membership lives in the
  index/entity vecs).
- **Public API byte-for-byte.** `World::{get,insert,remove,contains,query,spawn,
  despawn}`, `EntityView::{get,contains}`, `Query::{with,without,added,changed,
  pending}`, and every lifecycle read keep their signatures and behaviour.
  `columns` is `pub(crate)`.
- **Query semantics.** Pick the smallest matching column as the candidate set;
  intersect the rest. No iteration-order guarantee — so dense `swap_remove`
  reordering is allowed and observable only as "order was never promised."
- **Lifecycle / change-log semantics.** `added` / `changed` / `removed` /
  `spawned` / `despawned`, the `published`/`pending` split, and the per-entity
  tracked-type index (feature 8) are unchanged. The change-log is keyed by
  `(TypeId, EntityId)` and is independent of how values are stored; only the
  *access calls* it makes into storage change (e.g. `was_present`,
  `column.keys()`).
- **Parallelism.** `Send + Sync` on the column (and on stored `C`, already
  required by `Component`) so `Phase::parallel()` / `parallel_reduce()` dispatch
  stays safe. The column is read concurrently during the reduce fan-out exactly as
  the map-of-maps is today.
- **No new production dependency.** `rayon` stays the only one. (The `idea/3` D1
  `mimalloc` knob remains a bench-only, off-by-default feature; D2 does not depend
  on it — it is used to *separate* the allocator effect from this structural one
  in the measurement step.)

## Where the boxes and the access sites are (the blast radius)

`AnyComponent = Box<dyn Any + Send + Sync>` flows through, and `columns` is
touched at, exactly these places (verified against the current source):

- `world.rs`: `get` / `insert` / `remove` / `contains`; `despawn` (iterates
  `columns.values_mut()`, then `columns.retain(|_, c| !c.is_empty())`);
  `track::<C>` (reads `column.keys()` to backfill the tracked index); the
  `pub(crate)` helpers `column()`, `raw_get_component()`, `raw_insert_component()`,
  `raw_remove_component()`.
- `query.rs`: candidate selection (`world.column(t)` → `min_by_key(|c| c.len())` →
  `c.keys().copied()`); `QueryIter::next` membership checks
  (`column.contains_key(&entity)` for `with` / `without`).
- `phase.rs`: apply pass `was_present` (`columns.get(&t).is_some_and(|c|
  c.contains_key(&e))`), then `raw_insert_component` / `raw_remove_component`;
  reduce `current` via `raw_get_component`.
- `erased.rs`: `Erased::reduce` takes `current: Option<&AnyComponent>` and does
  `erased.downcast_ref::<C>()`, then re-boxes its output `Box::new(value) as _`.
- `component.rs`: `ComponentBundle::with::<C>` boxes (`Box::new(component)`).

Everything above is `pub(crate)` or private. The set is small and entirely
internal — which is what makes a storage swap a contained change.

## Open decisions

### D1 — How to erase a homogeneous typed column

**Shape A — trait object + generic concrete column (recommended).**

```rust
pub(crate) trait ErasedColumn: Send + Sync {
    fn insert_erased(&mut self, entity: EntityId, value: AnyComponent) -> bool; // was_present
    fn remove(&mut self, entity: EntityId) -> bool;                             // was_present
    fn contains(&self, entity: EntityId) -> bool;
    fn get_any(&self, entity: EntityId) -> Option<&(dyn Any + Send + Sync)>;
    fn entities(&self) -> &[EntityId]; // dense index → entity; candidate iteration + track + len
    fn len(&self) -> usize;            // == entities().len(); for query min_by_key
}

struct TypedColumn<C> {
    dense: Vec<C>,                    // contiguous values
    entities: Vec<EntityId>,          // dense index → entity (parallel to `dense`)
    index: HashMap<EntityId, usize>,  // entity → dense index
}
```

The compiler generates the vtable from the generic `impl<C: Component>
ErasedColumn for TypedColumn<C>`. `dense` + `entities` move in lock-step; `index`
gives entity → slot. Preserves all current ergonomics (no `Clone`/`PartialEq`,
ZSTs fine).

**Shape B — blob `Vec<u8>` + `Layout` + manual move/drop fns.** A single untyped
byte buffer with a hand-written vtable (`drop_at`, `move_into`, ptr arithmetic).
More `unsafe`, more ways to get `Send`/`Sync`/drop wrong, and no advantage over A
when each column is a single fixed `C` — A already stores values inline and
contiguous. Rejected.

**Recommendation: Shape A.** Idiomatic, safe, contiguous, and keeps the component
ergonomics. New `pub(crate)` module `src/column.rs`.

> Note: ok

### D2 — Constructing a typed column at a type-erased insert site (the crux)

The apply path calls `raw_insert_component(type_id, entity, value: AnyComponent)`
with only a `TypeId` and an erased value — it cannot name `C`, so it cannot write
`TypedColumn::<C>::default()`. We need a way to mint an empty column of the right
type without `C` in scope at the call site.

**Option A — the erased *value* carries its column constructor (recommended).**
Replace the bare `AnyComponent = Box<dyn Any + Send + Sync>` with a trait object
that adds one method:

```rust
pub(crate) trait ErasedComponent: Send + Sync {
    fn as_any(&self) -> &(dyn Any + Send + Sync);
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send + Sync>;
    fn spawn_empty_column(&self) -> Box<dyn ErasedColumn>; // makes a TypedColumn<Self>
}
impl<C: Component> ErasedComponent for C { /* trivial */ }

pub(crate) type AnyComponent = Box<dyn ErasedComponent>; // alias name kept
```

Insertion then becomes: `columns.entry(t).or_insert_with(|| value.spawn_empty_
column()).insert_erased(entity, value)`. Construction lives in the blanket impl,
exactly where `C` is statically known; nothing global. Cost: the `AnyComponent`
alias is redefined and the ~8 `pub(crate)` sites that move boxes keep compiling
(`Box::new(c)` still coerces via the blanket impl). The downcast that
`Box<dyn Any>` gave for free is replaced by `as_any().downcast_ref()` /
`into_any().downcast()`.

**Option B — a per-`World` column-constructor registry.** Keep `AnyComponent =
Box<dyn Any>`; add `HashMap<TypeId, fn() -> Box<dyn ErasedColumn>>` to `World`,
populated lazily the first time a `C` is seen at `ComponentBundle::with::<C>` /
`Proposal::set::<C>` (both know `C`). Keeps the alias unchanged but introduces a
second structure that must stay in sync with `columns`, a "what if the ctor isn't
registered yet" failure mode, and threading questions for the registry. More
global state for the same outcome.

**Recommendation: Option A.** The value already crosses the storage boundary;
letting it carry "how to make my column" keeps construction local and avoids a
parallel registry. Note that A's reach is the `AnyComponent` redefinition (one
alias, internal); B's is a new `World` field plus two registration call sites.

> Note: ok

### D3 — Entity → slot mapping inside the column: HashMap now, sparse-set later

D2 keeps `index: HashMap<EntityId, usize>`. This already delivers D2's wins
(values inline + contiguous, storage box gone, downcast pointer-chase gone) while
keeping the blast radius to "swap the store." The remaining `EntityId → index`
hash on every random `get` is **D3's** target (a sparse-set: `Vec<Option<usize>>`
or `Vec<u32>` keyed by the entity's inner index, O(1) no-hash), which also drags
in `EntityId` generation / dense-id questions (the inner `u64` is `pub(crate)`).
Keeping the HashMap in D2 keeps `EntityId` opaque and untouched.

**Recommendation: HashMap in D2; sparse-set is a separate rung (D3).** Be explicit
in the results that a random `get` still pays one hash after D2 — see D4 for what
this means for the read bench.

> Note: ok

### D4 — Does D2 touch the query, or densify storage only? (scope + honest expectation)

This is the decision that most affects how much of the `component_scan` headroom
D2 recovers. The D0 snapshot attributed 68–167 ns/entity to *double hash +
fat-pointer deref + downcast*. Storage densification removes the **deref +
downcast** per `get` but keeps **both hashes** (`TypeId` → column via the outer
`HashMap`, `EntityId` → slot via D3's still-present inner `HashMap`). So:

- **D2a — storage only (recommended first cut).** Densify the store; leave
  `Query` / `EntityView::get` exactly as they are (candidate = smallest column's
  entities; per-candidate `view.get::<C>()`). API-invisible, smallest diff,
  de-risks the storage rewrite. Expected effect: write/alloc benches drop clearly
  (storage allocs gone); `component_scan` improves **moderately** (deref +
  downcast removed, both hashes remain).
- **D2b — storage + a dense-iteration query fast path.** When iterating, have the
  chosen candidate column yield `(EntityId, &C)` straight from its parallel
  `entities` / `dense` vecs, skipping the `EntityId → index` hash *for that one
  column*. Captures the single-column locality win the snapshot is really about.
  Multi-column queries still hash into the *other* columns per entity (full
  multi-column streaming is archetype/D3 territory). Bigger: touches `query.rs` and
  the `EntityView` access model.

**Recommendation: ship D2a first and measure; decide D2b vs deferring-to-D3 from
the bench.** Land the storage rewrite as its own green series, take the
`component_scan` / write-bench numbers, and only then judge whether the
single-column dense-iteration fast path (D2b) is worth doing here or belongs with
D3. This keeps each commit honest and avoids bundling a query-model change into the
storage swap. (If you'd rather commit to D2b up front so the read win is visible in
this rung's results, say so and the plan folds it in as a later step in the same
series.)

> Note: Lets keep D2b as a step between this and D3

### D5 — Removal semantics (dense `swap_remove` + index fix-up)

`TypedColumn::remove(entity)`: look up `i = index.remove(&entity)?`;
`dense.swap_remove(i)` and `entities.swap_remove(i)`; if the swap moved a live
element into slot `i` (i.e. `i < entities.len()` after the swap), patch
`index[entities[i]] = i`. Returns `true` (was present) / `false`. Dense order is
unspecified afterward — consistent with the no-order-guarantee query contract.

`World::despawn` keeps its shape: iterate `columns.values_mut()` calling
`col.remove(entity)`, then `columns.retain(|_, c| c.len() != 0)` (using
`ErasedColumn::len`). No semantic change.

**Recommendation: swap-remove sparse-set bookkeeping as above.**

> Note: ok

### D6 — `ErasedColumn` surface, and replacing `column.keys()` for candidates

Trait-objects can't return `impl Iterator`, so the query's candidate iteration
(`column.keys().copied()`) and `track::<C>`'s backfill (`column.keys()`) read the
dense **`entities(&self) -> &[EntityId]`** slice instead — O(1) to obtain, cache-
friendly to walk, and exactly the set of entities in the column. `len()` (==
`entities().len()`) backs the `min_by_key` candidate pick. `contains` /
`get_any` / `insert_erased` / `remove` cover the rest of the access sites from the
"blast radius" list. No `keys()`-style boxed iterator is exposed.

**Recommendation: the six-method trait in D1, with `entities()` as the candidate
slice.**

> Note: ok

**Planning refinement (appended after review).** `World::insert::<C>` and
`World::remove::<C>` are public and return the *previous* `Option<C>`. An erased
`insert_erased(...) -> bool` cannot surface that without re-boxing the old value —
which would re-introduce a heap allocation on the **replace** path, the exact
common case (`proposal_allocation_density`, and every "re-set a component each
tick" sim loop) that D2 is trying to make allocation-free. Resolution:

- Keep `insert_erased(&mut self, entity, AnyComponent) -> bool` (overwrites
  in place, drops the old value, **no box**) and `remove(&mut self, entity) ->
  bool` for the hot, type-erased apply path (`raw_insert_component` /
  `raw_remove_component`), which ignore the previous value.
- Add `as_any_mut(&mut self) -> &mut (dyn Any + Send + Sync)` to `ErasedColumn`
  so the C-aware `World::insert` / `World::remove` downcast the column to
  `&mut TypedColumn<C>` and call **inherent typed** `insert(entity, C) ->
  Option<C>` / `remove(entity) -> Option<C>` — returning the previous value with
  zero boxing.
- Add `is_empty(&self) -> bool` alongside `len()` (clippy `len_without_is_empty`
  fires under `-D warnings`); `despawn`'s cleanup becomes `columns.retain(|_, c|
  !c.is_empty())`.

Net `ErasedColumn` surface: **8 methods** (`insert_erased`, `remove`, `contains`,
`get_any`, `as_any_mut`, `entities`, `len`, `is_empty`), plus the inherent typed
`insert` / `remove` / `get` on `TypedColumn<C>`.

### D7 — Interaction with the lifecycle change-log and the tracked-type index

No semantic change; only the storage *access calls* change:

- `was_present` in the apply pass: `columns.get(&t).is_some_and(|c|
  c.contains_key(&e))` → `columns.get(&t).is_some_and(|c| c.contains(e))`.
- `track::<C>` backfill: `column.keys().copied()` → `column.entities().to_vec()` /
  iterate the slice.
- `record_set_event` / `record_remove_event` / `record_*_spawn/despawn_events` are
  keyed by `(TypeId, EntityId)` and never look at stored values — untouched.

The feature-8 per-entity tracked-type index and the feature-5 change-log buffers
are orthogonal to value storage and need no change. **Confirmed: lifecycle
behaviour is invariant under D2; the existing `it-lifecycle*` / tracked-index
tests are the guard.**

> Note:

### D8 — The reducer `current` signature (the one consequential ripple)

Today the reduce step reads `current: Option<&AnyComponent>` (a `&Box<dyn Any>`)
and `Erased::reduce` does `erased.downcast_ref::<C>()`. A dense column has no
`Box` to lend a reference to — the stored value is an inline `&C` inside the
`Vec<C>`. So:

- `World::raw_get_component` returns `Option<&(dyn Any + Send + Sync)>` (borrowed
  erased ref from `col.get_any(entity)`), not `Option<&AnyComponent>`.
- `ErasedReducer::reduce` and `DefaultStrategy::reduce` take `current: Option<&(dyn
  Any + Send + Sync)>`; the downcast becomes `current.and_then(|c|
  c.downcast_ref::<C>())` — same operation, one fewer layer of indirection.

This is a `pub(crate)` signature change in `erased.rs` + `phase.rs` only; the
public `Reducer<C>` trait (which already takes a typed `Option<&C>`) is untouched,
so **no user-visible reducer change**. Worth calling out because it is the only
edit outside "swap the store."

**Recommendation: change the two `pub(crate)` `reduce` signatures to borrow `&dyn
Any`; public `Reducer<C>` unchanged.**

> Note: ok

### D9 — Memory profile and allocation count

Per type, D2 stores: `dense: Vec<C>` (inline, geometric growth), `entities:
Vec<EntityId>` (8 B/entity), `index: HashMap<EntityId, usize>` (≈ today's per-type
map). Versus today: a `HashMap<EntityId, Box<C>>` (one heap alloc per value + the
map). Net: **storage allocations go from O(live components) to O(columns ·
log n)**; memory is roughly neutral-to-lower (we add the `entities` vec but drop
per-value box headers + allocator slack) with strictly better locality. ZSTs:
`Vec<ZST>` is zero-byte; membership is the `entities`/`index` pair. **Confirmed
viable; the `proposal_allocation_density` + `phase_step_baseline` benches quantify
the alloc-count drop.**

> Note: ok

### D10 — Measurement plan (mirror the `migration/` why → results discipline)

Same box as the D0 snapshot (Ryzen 5 5600H, document `rustc`/date), criterion
`--quick`, point estimates. For each bench take **before/after** and **with/without
`--features mimalloc`** (the D1 knob) so the structural win is separated from the
allocator win:

- `component_scan` (read, single + two, N = 1k/10k/100k) — the D2 read gate.
- `phase_step_baseline` + `proposal_allocation_density` (write/alloc) — the
  alloc-churn gate.
- `conway_end_to_end`, `spawn_despawn_churn`, `tracked_membership_churn` — guard
  against regressing the churn/lifecycle paths.

Record the table in this rung's `results.md` and cross-link it from the umbrella
doc's D2 section. Expectation to confirm or refute: write/alloc benches improve
materially; `component_scan` improves moderately under D2a (and the gap to "dense
streaming" tells us whether D2b/D3 is worth it). Attribution beyond wall-clock
(`perf stat` / `dhat`) stays out-of-band per `benches/README.md`.

> Note:

### D11 — Scope boundary vs D3 / D4 (don't let it creep)

- **D2 (this rung):** dense per-type storage + `EntityId → index` HashMap;
  storage-only (pipeline stays boxed). Optionally D2b (single-column dense
  iteration) if D4's measurement says it's worth it here.
- **D3 (separate):** replace the index HashMap with a sparse-set, and/or
  archetypes — kills the second hash; touches `EntityId` representation.
- **D4 (separate, orthogonal):** cut the transient boxing in proposal → reduce →
  apply (SmallVec/arena for `Proposals`, typed single-`Set` fast path). The
  `mimalloc` knob exists to measure this against the same allocator.

**Recommendation: hold D2 to storage. Resist pulling the index sparse-set (D3) or
pipeline de-boxing (D4) into this rung** — each is independently shippable and
separately measurable.

> Note: see the note on d4 for d2b step before moving to d3

### D12 — Test coverage

Existing suite is the primary correctness gate (storage is internal; every
`tests/it-*` must pass unmodified). Add a focused integration test
(`tests/it-dense-columns.rs` or fold into an existing storage test) for the
storage-specific edges the map-of-maps never exercised:

1. **Round-trip** insert → get → contains → remove, including a **ZST marker**
   component and a multi-`u64` component.
2. **`swap_remove` correctness:** with ≥3 entities in a column, remove a non-last
   one; assert the element swapped into its slot is still found by `get` and by a
   query (the index fix-up).
3. **Despawn empties columns:** despawn the last holder of a type; assert the
   column is dropped (`columns.retain`) and the type no longer matches queries.
4. **Interleaved spawn/despawn churn** then a multi-component query returns exactly
   the survivors.
5. **Reducer sees the inline `current`** (covers the D8 signature change): a
   reducer that reads `Option<&C>` gets the stored value after a prior set.
6. **Lifecycle invariance under churn:** added/changed/removed/spawned/despawned
   still correct after the storage swap (lean on existing lifecycle tests; add one
   churn case if a gap shows).

The bench suite (D10) is the performance gate.

> Note: ok

### D13 — Naming / module layout

- New `pub(crate)` module **`src/column.rs`** holding `ErasedColumn` (trait) and
  `TypedColumn<C>` (concrete).
- The value trait **`ErasedComponent`** lives in `erased.rs` next to the existing
  erasure machinery; `AnyComponent` stays the alias name, redefined to
  `Box<dyn ErasedComponent>` (minimizes churn at the ~8 call sites; documents in
  one place).
- Alternatives considered: `Column`/`Storage` (too generic against the existing
  `column()` accessor name), `DenseColumn` (fine, but `Erased`/`Typed` mirrors the
  established `Erased*` naming in `erased.rs`).

**Recommendation: `src/column.rs` with `ErasedColumn` + `TypedColumn<C>`;
`ErasedComponent` in `erased.rs`; keep the `AnyComponent` alias name.**

> Note:ok

## Sequencing / risk

**Highest-risk rung in the ladder** — it touches the storage field, the reduce
`current` signature, the query candidate iteration, `despawn`, and `track`. Risk
controls:

1. **Storage-only (D2a) first**, as its own green series — no query-model change
   bundled in.
2. **Keep the index HashMap** (don't also do D3) and **keep `EntityId` opaque**.
3. **Existing tests are the correctness gate**; the storage edges get the targeted
   tests in D12; the bench suite is the perf gate.
4. One commit per slice, each green under `cargo fmt --check`, `cargo clippy
   --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`,
   and `cargo test`.

## Public API delta

**None.** `columns`, `AnyComponent`, `raw_*`, `ErasedReducer::reduce`,
`DefaultStrategy::reduce` are all `pub(crate)`/private. The public
`World`/`Query`/`EntityView`/`Reducer`/`Proposal`/lifecycle surface is unchanged.
This is the internal rewrite the umbrella doc and the API-surface discipline
(`docs/refactor/1-structure/`) anticipated.

## What `plan.md` will contain (sketch — pending the notes above)

1. `src/column.rs`: `ErasedColumn` trait + `TypedColumn<C>` (insert/remove/get/
   contains/entities/len) + unit tests for swap-remove + ZST. One commit, green.
2. `ErasedComponent` value trait in `erased.rs`; redefine `AnyComponent`; update
   the boxing sites to the new alias (still coerces). One commit.
3. Swap `World`'s `columns` to `HashMap<TypeId, Box<dyn ErasedColumn>>`; port
   `get`/`insert`/`remove`/`contains`/`despawn`/`track` + the `raw_*` helpers; the
   `raw_get_component` → `&dyn Any` change. One commit.
4. Port `query.rs` (candidate via `entities()`/`len()`, membership via `contains`)
   and `phase.rs` apply/reduce (`was_present` via `contains`, reducer `current`
   signature). One commit.
5. Targeted storage tests (D12). One commit.
6. Measurement: run the bench suite before/after, with/without `--features
   mimalloc`; write `results.md`; cross-link from the umbrella doc's D2 section.
   One commit.
7. *(Optional, gated on D4's decision)* D2b dense-iteration query fast path +
   re-measure. Separate commit(s).

Each step ends green under the four gates.
