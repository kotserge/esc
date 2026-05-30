# Idea 3 · D2b — Dense-iteration query fast path

Sub-idea of `docs/idea/3-component-storage-performance/`, the rung **between D2 and
D3** (per the D2 review note). Builds directly on the dense columns landed in
`d2-dense-component-columns/`.

## Task

When a query iterates, it picks the smallest matching `with` column as the
candidate set and walks that column's `entities()` slice. Each yielded
`EntityView::get::<C>()` then re-resolves the value through
`world.get::<C>(id)` — an `EntityId → slot` **hash** into the `index` map, *even
for the very column we are iterating, whose dense slot we already know*.

D2b removes that redundant hash for the candidate column: iterate the candidate
column by dense position, and let `EntityView::get::<C>()` short-circuit to a
direct `dense[pos]` read when `C` is the candidate type. The single-component scan
— the common "iterate all entities with `C`, read `C`" loop — then becomes
hash-free and streams contiguous memory.

## Why (idea 3, rung D2b)

`d2-dense-component-columns/results.md` measured the D2a read win as **modest and
scale-dependent** (`component_scan/single/100000` −9 %, `two/100000` −14 %, flat
below) because storage-only densification removed the box-deref + downcast per
`get` but kept **both hashes**. The D0 snapshot's real headroom (68–80 ns/entity
for two `i64` reads that should cost a handful of ns) is the per-`get` hashing.
D2b eliminates one of the two hashes for the candidate column — the one we can
prove is redundant during iteration — so the single-column scan should improve
sharply, and the multi-component scan partially (the candidate column goes
hash-free; the other columns still hash, which is D3/archetype territory).

## In scope

- `EntityView` carries an optional candidate hint (the candidate column + the
  dense position it was yielded from); `EntityView::get::<C>()` uses it for a
  direct `dense[pos]` read when `C` is the candidate type, and falls back to
  `world.get` otherwise.
- `QueryIter` iterates the candidate column by dense position (so the hint index
  is available) and skips the redundant `has_all` check for the candidate type.
- A small `ErasedColumn::get_any_at(index)` for positional dense access.
- Re-run `component_scan` to measure; record in `results.md`.

## Out of scope

- **Storage mutation / churn.** D2b is query-read-only; it does not touch
  `insert`/`remove`/`despawn`, so the D2a churn regression persists unchanged
  until **D3**.
- **Full multi-column streaming.** Only the single chosen candidate column goes
  hash-free; other `with` columns still hash per entity. Streaming *all* columns of
  a multi-component query together is archetype territory, not this rung.
- **Killing the second hash entirely.** Replacing the `EntityId → slot` HashMap
  with a sparse-set is **D3**; D2b keeps the HashMap and merely avoids consulting
  it for the candidate column.
- Any public API change. The fast path is transparent inside the existing
  `for view in query { view.get::<C>() }` model.

## Status / placement

Sub-idea on the `idea/3-component-storage-performance` branch; inherits the
"reconsider before `main`" posture. Research → plan → implementation as usual.
