# Idea 3 · D2 — Plan: Dense component columns (D2a, storage-only)

Derived from the reviewed `research.md` (all decisions `ok`; D4/D11 note: **D2b
is a separate rung between this and D3**, so this plan is storage-only — D2a).
Each step is one commit and ends green under `cargo fmt --check`, `cargo clippy
--all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`,
and `cargo test`.

## Scope recap

- **In:** dense per-type storage (`ErasedColumn` + `TypedColumn<C>`), the
  `ErasedComponent` value trait + `AnyComponent` redefinition (D2 Option A), and
  porting every `columns` access site behaviour-for-behaviour. Public API
  unchanged.
- **Out (later rungs):** D2b single-column dense-iteration query fast path (next
  rung, before D3); D3 sparse-set index; D4 pipeline de-boxing. The `Query` /
  `EntityView::get` model is **unchanged** in this plan.

## Why the storage swap is one commit, not several

The storage type is load-bearing across `world.rs`, `query.rs`, and `phase.rs`,
and `ErasedColumn` ⇄ `ErasedComponent` are mutually dependent (a column inserts an
erased value; an erased value spawns its column). It cannot be half-swapped while
staying green, and a temporary `#[allow(dead_code)]` intermediate is uglier than
one coherent atomic commit. So step 1 is the whole swap, with the new column's
unit tests riding in the same commit. (Alternative if you'd rather review the new
data structure in isolation first: split step 1 into "1a: `column.rs` +
`ErasedComponent`, behind a one-commit `#[allow(dead_code)]`, unit-tested" then
"1b: wire into World/query/phase, remove the allow." Say the word and the plan
splits; default is the single atomic commit.)

## Step 1 — The storage swap (one commit)

**`src/column.rs` (new `pub(crate)` module; `mod column;` in `lib.rs`).**

```rust
pub(crate) trait ErasedColumn: Send + Sync {
    fn insert_erased(&mut self, entity: EntityId, value: AnyComponent) -> bool; // was_present; drops old in place, no box
    fn remove(&mut self, entity: EntityId) -> bool;                             // was_present
    fn contains(&self, entity: EntityId) -> bool;
    fn get_any(&self, entity: EntityId) -> Option<&(dyn Any + Send + Sync)>;
    fn as_any_mut(&mut self) -> &mut (dyn Any + Send + Sync);                    // for World::insert/remove typed downcast
    fn entities(&self) -> &[EntityId];                                          // dense idx → entity
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool;
}

pub(crate) struct TypedColumn<C> {
    dense: Vec<C>,
    entities: Vec<EntityId>,
    index: HashMap<EntityId, usize>,
}

impl<C> Default for TypedColumn<C> { /* all-empty; manual so C: Default is not required */ }

impl<C: Component> TypedColumn<C> {
    // inherent typed paths used by the C-aware World::insert / remove / get:
    fn insert(&mut self, entity: EntityId, value: C) -> Option<C>;  // returns previous, no box
    fn remove(&mut self, entity: EntityId) -> Option<C>;           // swap_remove + index fix-up
    fn get(&self, entity: EntityId) -> Option<&C>;
}

impl<C: Component> ErasedColumn for TypedColumn<C> {
    fn insert_erased(&mut self, entity, value) -> bool {
        let c = *value.into_any().downcast::<C>().expect("BUG: column type mismatch");
        self.insert(entity, c).is_some()            // overwrite in place on replace
    }
    fn remove(&mut self, entity) -> bool { TypedColumn::remove(self, entity).is_some() }
    fn contains(&self, entity) -> bool { self.index.contains_key(&entity) }
    fn get_any(&self, entity) -> Option<&(dyn Any + Send + Sync)> {
        self.get(entity).map(|c| c as &(dyn Any + Send + Sync))
    }
    fn as_any_mut(&mut self) -> &mut (dyn Any + Send + Sync) { self }
    fn entities(&self) -> &[EntityId] { &self.entities }
    fn len(&self) -> usize { self.dense.len() }
    fn is_empty(&self) -> bool { self.dense.is_empty() }
}
```

`TypedColumn::remove` (D5 swap-remove + fix-up): `let i = self.index.remove(&e)?;
self.dense.swap_remove(i); self.entities.swap_remove(i); if i <
self.entities.len() { let moved = self.entities[i]; *self.index.get_mut(&moved)
.unwrap() = i; } Some(value)`.

**`src/erased.rs`.** Add the `ErasedComponent` trait + blanket impl and redefine
the alias:

```rust
pub(crate) trait ErasedComponent: Send + Sync {
    fn as_any(&self) -> &(dyn Any + Send + Sync);
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send + Sync>;
    fn spawn_empty_column(&self) -> Box<dyn ErasedColumn>;
}
impl<C: Component> ErasedComponent for C {
    fn as_any(&self) -> &(dyn Any + Send + Sync) { self }
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send + Sync> { self }
    fn spawn_empty_column(&self) -> Box<dyn ErasedColumn> { Box::<TypedColumn<C>>::default() }
}
pub(crate) type AnyComponent = Box<dyn ErasedComponent>; // alias name kept
```

Then change the two reduce signatures to borrow `&dyn Any` (D8): `ErasedReducer::
reduce(&self, current: Option<&(dyn Any + Send + Sync)>, changes: Vec<ErasedChange>)
-> Option<AnyComponent>`; in `Erased::<C,R>::reduce`, `let current = current
.and_then(|c| c.downcast_ref::<C>());`. Output re-box `Box::new(value) as _` still
coerces through the blanket impl (pipeline box; D4 territory, unchanged).

**`src/world.rs`.** `columns: HashMap<TypeId, Box<dyn ErasedColumn>>`. Port:

- `get::<C>` → `columns.get(&t)?.get_any(entity)?.downcast_ref::<C>()`.
- `contains::<C>` → `columns.get(&t).is_some_and(|c| c.contains(entity))`.
- `insert::<C>` → `entry(t).or_insert_with(|| Box::<TypedColumn<C>>::default())`,
  `as_any_mut().downcast_mut::<TypedColumn<C>>().unwrap().insert(entity,
  component)` for the `Option<C>` return; then `record_tracked_membership_add`.
- `remove::<C>` → `columns.get_mut(&t)?.as_any_mut().downcast_mut::<TypedColumn<C>>()
  .unwrap().remove(entity)`; on `Some`, `record_tracked_membership_remove`.
  (Parity: leaves an emptied column in place, exactly as today; queries pick it as
  the smallest candidate and yield nothing.)
- `despawn` → iterate `columns.values_mut()` `col.remove(entity)`; then
  `columns.retain(|_, c| !c.is_empty())`.
- `track::<C>` backfill → `column.entities().to_vec()` (was `column.keys()`).
- `column(&t)` → returns `Option<&dyn ErasedColumn>` (`columns.get(t).map(|b|
  &**b)`).
- `raw_get_component(&t, entity)` → `Option<&(dyn Any + Send + Sync)>` via
  `columns.get(&t)?.get_any(entity)` (D8).
- `raw_insert_component(t, entity, value)` → `entry(t).or_insert_with(|| value
  .spawn_empty_column()).insert_erased(entity, value)`; then
  `record_tracked_membership_add` (unchanged).
- `raw_remove_component(t, entity)` → `if let Some(c) = columns.get_mut(&t) { if
  c.remove(entity) { record_tracked_membership_remove } }`.

**`src/query.rs`.** Candidate selection: `with.iter().filter_map(|t|
world.column(t)).min_by_key(|c| c.len())` → `Some(col) => Box::new(col.entities()
.iter().copied())`, `None => empty`. Membership in `QueryIter::next`:
`world.column(t).is_some_and(|c| c.contains(entity))` (with),
`world.column(t).is_none_or(|c| !c.contains(entity))` (without). `EntityView::get`
unchanged (delegates to `World::get`).

**`src/phase.rs`.** `was_present` → `world.columns.get(&type_id).is_some_and(|c|
c.contains(entity))`. `dispatch_reducer`: `current` is now `Option<&dyn Any>` from
`raw_get_component`; pass straight to `reducer.reduce` / `strategy.reduce`.
`DefaultStrategy::reduce` signature takes `Option<&(dyn Any + Send + Sync)>`
(unused today, just retyped). The apply insert/remove calls (`raw_insert_component`
/ `raw_remove_component`) are unchanged at the call site.

**`src/component.rs` / `src/proposal.rs`.** No edits needed — `ComponentBundle::
with` (`Box::new(component)`) and `Proposal::set` (`value: Box::new(component)`)
coerce to the redefined `Box<dyn ErasedComponent>` through the blanket impl. Verify
they still compile (they will).

**Unit tests (in `src/column.rs`, `#[cfg(test)]`).** Round-trip insert → get →
contains → remove; **swap-remove index fix-up** (≥3 entities, remove a non-last
one, assert the swapped element is still found); replace-in-place returns the prior
value and does not grow `dense`; **ZST marker** column (`struct M; TypedColumn<M>`)
tracks membership with a zero-byte `dense`.

**Gate:** the entire existing `tests/it-*` suite (the behaviour contract) +
the new unit tests, all green under the four checks.

## Step 2 — Targeted storage integration tests (one commit)

`tests/it-dense-columns.rs`, exercising the storage edges through the **public
API** (complementing step 1's unit tests), per research D12:

1. **Despawn empties a column:** despawn the last holder of a type; assert
   `world.query().with::<C>()` yields nothing and a later spawn re-creates it.
2. **Swap-remove through the public surface:** spawn 3+ with `C`, remove a
   non-last one via a `Remove` proposal through a `Schedule::step`; assert the
   survivors are all still queryable and readable.
3. **Interleaved spawn/despawn churn** then a two-component query returns exactly
   the survivors (no stale index entries).
4. **Reducer sees the inline `current`** (covers the D8 signature change): a
   reducer reading `Option<&C>` observes the value written by a prior step.
5. **Lifecycle invariance under churn:** `added`/`changed`/`removed`/`spawned`/
   `despawned` remain correct after the storage swap (add one churn case if the
   existing `it-lifecycle*` tests leave a gap).

**Gate:** green under the four checks.

## Step 3 — Measurement + `results.md` (one commit)

Run the bench suite **before/after** (the "before" is the D0 snapshot + a fresh
re-run on the same box) and **with/without `--features mimalloc`** (the D1 knob),
per research D10:

- `component_scan` (read; single + two; N = 1k/10k/100k) — D2 read gate.
- `phase_step_baseline` + `proposal_allocation_density` (write/alloc) — alloc-churn
  gate (expect a clear drop: the stored-value box insert/drop is gone; the
  transient proposal box remains, that's D4).
- `conway_end_to_end`, `spawn_despawn_churn`, `tracked_membership_churn` — no-
  regression guards.

Write `d2-dense-component-columns/results.md` with the table (machine, `rustc`,
date — mirror the D0 snapshot header) and a short read-out: how much
`component_scan` moved (expected: moderate — deref + downcast gone, both hashes
remain), the alloc-bench drop, and the verdict on whether **D2b** (single-column
dense iteration) is worth doing as the next rung. Cross-link from the umbrella
`../description.md` D2 section.

**Gate:** docs/bench only; `cargo test` + the other three still green.

## Next rung (NOT this plan) — D2b

Per the D4/D11 review note, the single-column dense-iteration query fast path is
its own rung **between D2 and D3**: have the chosen candidate column yield
`(EntityId, &C)` straight from its parallel `entities` / `dense` vecs, skipping the
`EntityId → index` hash for that one column. It captures the single-column locality
win the D0 snapshot is really about and is the natural thing to reach for if step
3's `component_scan` numbers show the per-`get` hash still dominating. Capture it as
`d2b-dense-iteration-query/` (or fold into D3's research) once step 3's results are
in.

## Risk / sequencing notes

- Highest-risk rung; mitigated by (1) storage-only, no query-model change; (2)
  HashMap index retained, `EntityId` untouched; (3) the full existing suite as the
  correctness gate, the bench suite as the perf gate.
- `as_any_mut` + inherent typed `insert`/`remove` keep the **replace** path
  allocation-free (research D6 planning refinement) — verify in step 3 that
  `proposal_allocation_density` did not regress and ideally improved.
- Public API delta: **none** (all touched items are `pub(crate)`/private).
