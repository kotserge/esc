# Idea 3 · D2b — Research: Dense-iteration query fast path

Sub-idea of `docs/idea/3-component-storage-performance/`. Removes the redundant
`EntityId → slot` hash for the candidate column during query iteration. Small,
contained, API-preserving. Decisions below each carry a `> Note:` slot for review.

## Goal

For `for view in world.query().with::<C>()...`, the candidate set is the smallest
`with` column's entities. We already walk that column position-by-position, so the
dense slot of each yielded entity is known — yet `view.get::<C>()` re-hashes
through `world.get` to find it again. D2b threads the known slot through so the
candidate-type `get` is a direct `dense[pos]` read (no hash, contiguous), while
everything else is unchanged.

Success criterion: `component_scan/single` improves materially (it becomes
hash-free); `component_scan/two` improves partially; all existing query tests pass
unchanged; no public API change; churn benches unaffected (D2b is read-only).

## The contract — what stays the same

- **Public API byte-for-byte.** `world.query().with/without/added/changed/pending`,
  `for view in query`, `view.get::<C>()`, `view.id()`, `view.contains::<C>()` —
  identical signatures and results. The fast path is an internal optimization
  inside `EntityView::get`.
- **Query semantics & order.** Same matched set; still no iteration-order
  guarantee (we already iterate the dense slice, whose order is arbitrary after
  `swap_remove`).
- **No storage change.** `TypedColumn<C>` / `ErasedColumn` keep the `index`
  HashMap; D2b only avoids consulting it for the candidate column. Mutation paths
  untouched → the D2a churn regression is unchanged (D3 owns that).
- **`without` / event filters / `&World` access** unchanged.

## What the current iteration does (the redundancy)

`Query::into_iter` picks `min_by_key(len)` over the `with` columns and iterates its
`entities()` slice; `QueryIter::next` filters each candidate by `has_all` /
`has_none` / `passes_events` and yields `EntityView { id, world }`. Then
`EntityView::get::<C>()` → `world.get::<C>(id)` → `columns[TypeId].get_any(id)` →
`index.get(&id)` **hash** + `dense[i]`. For the candidate column, `i` is exactly
the slice position we are already at — so that hash is pure waste.

## Open decisions

### D1 — The fast-path mechanism (the crux)

**Option A — transparent candidate hint on `EntityView` (recommended).** Iterate
the candidate column by position; carry the candidate `(TypeId, &dyn ErasedColumn,
dense_index)` on the `EntityView`; `get::<C>()` short-circuits to a direct dense
read when `TypeId::of::<C>() == candidate_type`, else falls back to `world.get`.

```rust
pub struct EntityView<'w> {
    id: EntityId,
    world: &'w World,
    candidate: Option<CandidateHint<'w>>, // private; only QueryIter constructs it
}
struct CandidateHint<'w> { type_id: TypeId, column: &'w dyn ErasedColumn, index: usize }

pub fn get<C: Component>(&self) -> Option<&C> {
    if let Some(h) = &self.candidate
        && h.type_id == TypeId::of::<C>() {
        return h.column.get_any_at(h.index).downcast_ref::<C>();
    }
    self.world.get::<C>(self.id)
}
```

API-identical; the common single-component read becomes hash-free. Cost: one extra
private field on `EntityView` and a positional accessor on `ErasedColumn`.

**Option B — a new explicit typed-iteration API** (e.g. `query.iter_with::<C>() ->
impl Iterator<Item = (EntityView, &C)>`). More surface, a second iteration idiom to
learn and document, and it only helps users who adopt it. Against the
minimum-surface philosophy.

**Recommendation: Option A.** Transparent, zero new public surface, speeds up
existing code (including the `component_scan` bench and Conway) without changes.

> Note:

### D2 — `ErasedColumn` surface addition

Add `fn get_any_at(&self, index: usize) -> &(dyn Any + Send + Sync)` for positional
dense access (`&self.dense[index] as &dyn Any`). `entities()` already exposes the
parallel id slice, so no other addition is needed. (`get_any_at` panics on
out-of-range like any slice index; it is only ever called with an in-range
position the iterator produced.)

**Recommendation: add `get_any_at`; nothing else.**

> Note:

### D3 — Candidate iteration restructure in `QueryIter`

Replace the type-erased `candidates: Box<dyn Iterator<Item = EntityId>>` with an
enum that preserves the dense position for the column case:

```rust
enum Candidates<'w> {
    All(Box<dyn Iterator<Item = EntityId> + 'w>), // no `with`: iterate world.entities(); no hint
    Column { column: &'w dyn ErasedColumn, type_id: TypeId, pos: usize }, // walk dense 0..len
}
```

- `All` (empty `with`) yields `EntityView { candidate: None }` — unchanged behaviour
  and no fast path (there is no candidate column).
- `Column` walks `pos = 0..column.len()`, reads `entity = column.entities()[pos]`,
  applies the filters, and yields `EntityView { candidate: Some((type_id, column,
  pos)) }`.
- Minor extra win: in `has_all`, **skip the candidate `type_id`** — every candidate
  entity has it by construction.

**Recommendation: the `Candidates` enum + skip-candidate-in-`has_all`.**

> Note:

### D4 — Multi-component queries (honest scope)

Only the single chosen candidate column goes hash-free. A two-component
`with::<A>().with::<B>()` picks the smaller (say `A`) as candidate; `get::<A>()` is
direct, but `get::<B>()` and the `has_all` `contains::<B>` still hash. So expect
`component_scan/single` to improve sharply and `component_scan/two` to improve
roughly halfway. Streaming *both* columns together is archetype territory (not this
rung, not D3 either).

**Recommendation: accept; set the expectation in `results.md` (single ≫ two).**

> Note:

### D5 — Correctness under `swap_remove` reordering

The `entities[i] ↔ dense[i]` invariant holds at all times (D2a maintains it), and a
query borrows `&World` (no mutation mid-iteration), so iterating positions `0..len`
and reading `dense[pos]` always pairs the right id with the right value — including
after churn has shuffled the dense order. A test will pin this: churn to force
swap_removes, then assert fast-path `get` equals `world.get` for every match.

**Recommendation: covered by a test; no design risk.**

> Note:

### D6 — Lifetimes

`CandidateHint<'w>` holds `&'w dyn ErasedColumn` (borrowed from `&'w World`) and the
returned `&C` borrows it for `'w` — same lifetime as the existing `world: &'w
World`. `EntityView<'w>` already carries `'w`. No new lifetime parameter.

**Recommendation: confirmed; no issue.**

> Note:

### D7 — Measurement

Re-run `component_scan` (single + two, N = 1k/10k/100k) before/after **on dense**
(D2a = before, D2a+D2b = after), full criterion, same box. Expect single to drop
substantially (hash-free), two to drop ~half as much. Spot-check `conway`
(reads the queried component) for a small win. Churn benches need not be re-run
(D2b doesn't touch mutation). Record in `d2b-.../results.md`, cross-link the
umbrella.

**Recommendation: component_scan as the gate; conway as a spot-check.**

> Note:

### D8 — Tests

Existing query/`it-*` tests are the correctness gate (the fast path must be
invisible). Add to `tests/it-dense-columns.rs` (or a query test):

1. **Fast-path equals slow-path under churn:** spawn many with `C`, despawn a
   non-last subset (force swap_removes), then for every `view in query.with::<C>()`
   assert `view.get::<C>()` returns the same value `world.get::<C>(view.id())` does
   (and the expected one).
2. **Candidate vs non-candidate `get`:** a two-component query where `get` of the
   *non*-candidate type still returns correctly (exercises the fallback branch).
3. **No-`with` query** still yields correct `get` (candidate `None`, all fallback).

**Recommendation: the three above; existing tests guard the rest.**

> Note:

## Sequencing / risk

Low risk, contained to `query.rs` (+ one `ErasedColumn` method in `column.rs`). No
storage or pipeline change. One or two commits:

1. `get_any_at` on `ErasedColumn`; `Candidates` enum + `CandidateHint` on
   `EntityView`; `get` fast path; skip-candidate-in-`has_all`. Existing suite + the
   new tests green.
2. Measurement + `results.md` + umbrella cross-link.

Each green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo test`.

## Public API delta

**None.** New field on `EntityView` is private; `CandidateHint` and
`get_any_at` are `pub(crate)`/private. `EntityView::get` / `id` / `contains`,
`Query`, `QueryIter` signatures unchanged.
