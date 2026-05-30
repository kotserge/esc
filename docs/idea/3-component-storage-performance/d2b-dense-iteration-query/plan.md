# Idea 3 · D2b — Plan: Dense-iteration query fast path

From the approved `research.md` (all recommendations stand). Two commits, each
green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo test`.

## Step 1 — Fast path + tests (one commit)

**`src/column.rs`.** Add one positional accessor to `ErasedColumn`, implemented on
`TypedColumn<C>`:

```rust
fn get_any_at(&self, index: usize) -> &(dyn Any + Send + Sync); // &self.dense[index] as _
```

Only ever called with an in-range position the iterator produced; a slice
out-of-range there is a bug, so a plain index (panicking) is correct. Add a unit
test that `get_any_at(pos)` matches `get_any(entities()[pos])` for each `pos`,
including after a `swap_remove`.

**`src/query.rs`.**

- `EntityView` gains a private `candidate: Option<CandidateHint<'w>>` field, where
  `struct CandidateHint<'w> { type_id: TypeId, column: &'w dyn ErasedColumn, index:
  usize }` (private). `EntityView::get::<C>()`:

  ```rust
  pub fn get<C: Component>(&self) -> Option<&C> {
      if let Some(h) = &self.candidate
          && h.type_id == TypeId::of::<C>()
      {
          return h.column.get_any_at(h.index).downcast_ref::<C>();
      }
      self.world.get::<C>(self.id)
  }
  ```

  `id` / `contains` unchanged.

- Replace `QueryIter`'s `candidates: Box<dyn Iterator<Item = EntityId> + 'w>` with

  ```rust
  enum Candidates<'w> {
      All(Box<dyn Iterator<Item = EntityId> + 'w>),                 // empty `with`
      Column { column: &'w dyn ErasedColumn, type_id: TypeId, pos: usize },
  }
  ```

  `Query::into_iter` builds `Column { column, type_id, pos: 0 }` from the
  `min_by_key(len)` candidate (recording its `type_id`), or `All(world.entities())`
  when `with` is empty (or `All(empty)` when a `with` type has no column).

- `QueryIter::next` drives the two cases:
  - `All`: as today, yields `EntityView { id, world, candidate: None }`.
  - `Column`: loop `while pos < column.len()`, `let entity = column.entities()[pos];
    pos += 1;` apply `has_all` (skipping `candidate type_id`) / `has_none` /
    `passes_events`; on match yield `EntityView { id: entity, world, candidate:
    Some(CandidateHint { type_id, column, index: pos - 1 }) }`.

  Factor the per-entity filter test into a helper shared by both arms to avoid
  duplication.

**Tests (`tests/it-dense-columns.rs`).** Per research D8:
1. fast-path == slow-path under churn (despawn a non-last subset to force
   swap_removes, then assert `view.get::<C>()` == `world.get::<C>(view.id())` and
   the expected value for every match in `query.with::<C>()`);
2. two-component query: `get` of the *non*-candidate type returns correctly
   (fallback branch);
3. no-`with` query (`query.without::<X>()` or an `added`-only filter) yields correct
   `get` (candidate `None`).

**Gate:** existing `it-*` suite (fast path must be invisible) + new tests green.

## Step 2 — Measurement + `results.md` (one commit)

Re-run `component_scan` (single + two, N = 1k/10k/100k) full criterion on the same
box: **before = D2a** (`5a9bc4a`), **after = D2a+D2b** (this work). Spot-check
`conway_end_to_end`. (Churn benches need not be re-run — D2b doesn't touch
mutation.) Harvest criterion's change estimates.

Write `d2b-dense-iteration-query/results.md`: the single (expected sharp, hash-free)
vs two (expected ~half) deltas, the conway spot-check, and the standing position —
single-column scans now near-optimal; the residual two-column hashing and the D2a
churn regression both remain for **D3** (sparse-set). Cross-link the umbrella D2/D2b
section.

**Gate:** docs/bench only; `cargo test` + the other three still green.

## Risk

Contained to `query.rs` + one `column.rs` method; no storage or pipeline change;
public API unchanged. The only correctness subtlety (pairing `dense[pos]` with the
right id after `swap_remove`) is pinned by test 1.
