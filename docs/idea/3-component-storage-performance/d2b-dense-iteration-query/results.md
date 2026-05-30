# Idea 3 · D2b — Results: Dense-iteration query fast path

Closes the loop on this rung. **D2b is a large, clean win on the read path:** the
single-component scan becomes effectively hash-free (~11 ns/entity — the
dense-array ideal the D0 analysis pointed at), and the two-component scan drops
~40 %. No churn impact (D2b is read-only). This is the rung that turns the storage
rewrite into a decisive iteration speedup.

## Method

- Machine: AMD Ryzen 5 5600H; rustc 1.94.0; 2026-05-30. System allocator. Full
  criterion sampling (not `--quick`).
- **before = D2a** (`5a9bc4a`, dense storage, no fast path); **after = D2a + D2b**
  (`859a99a`). Same bench files. The D2a `single/100000` baseline was re-run on a
  clean rebuild to confirm it (7.685 ms) against the −86 % claim.
- Also shown: cumulative vs the **original boxed** map-of-maps (`a694415`), from
  `../d2-dense-component-columns/results.md`.

## Read / iteration — `component_scan`

| bench            | D2a (before) | D2b (after) | D2a→D2b | ns/entity (D2a→D2b) | vs boxed (cumulative) |
|------------------|-------------:|------------:|--------:|---------------------|----------------------:|
| single / 1 000   |     71.1 µs |    10.8 µs | **−85 %** | 71.1 → 10.8        | −90 %                 |
| single / 10 000  |    708.9 µs |   108.1 µs | **−85 %** | 70.9 → 10.8        | −86 %                 |
| single / 100 000 |    7.685 ms |   1.088 ms | **−86 %** | 76.8 → 10.9        | −87 %                 |
| two / 1 000      |    137.9 µs |    82.2 µs | **−40 %** | 137.9 → 82.2       | −58 % (vs 196.4)      |
| two / 10 000     |    1.430 ms |   837.3 µs | **−41 %** | 143.0 → 83.7       | −60 % (vs 2.115 ms)   |
| two / 100 000    |   16.542 ms |   9.187 ms | **−44 %** | 165.4 → 91.9       | −52 % (vs 19.149 ms)  |

- **Single-component scan is now hash-free.** It walks the candidate column's
  dense `Vec<C>` and reads each value at its known slot — no `EntityId → slot`
  hash, contiguous memory. The result is **~11 ns/entity, flat across N** (no
  cache-spill curve), down from 71–77 ns/entity. That is the "handful of ns to read
  two `i64`s" the D0 snapshot said the boxed store was missing by ~10×.
- **Two-component scan drops ~40 %.** The candidate (smaller) column goes
  hash-free; the *other* `with` column still hashes per entity (the `get` of the
  non-candidate type + its `has_all` `contains`). Roughly one of two hashes
  removed, as predicted. Closing the other one is multi-column/archetype territory,
  not this rung.

## Holistic — `conway_end_to_end`

| bench          | D2a       | D2b       | change | vs boxed |
|----------------|----------:|----------:|-------:|---------:|
| conway 100×100 |  9.770 ms |  8.889 ms | **−9 %** | −13 %   |

Conway's `life` system queries `with::<Position>()` and reads `Position` (the
candidate type) per cell, so it gets the single-column fast path; the −9 % is
diluted by the user-side neighbour-counting `HashMap` work that dominates its step.

## Churn — unchanged by design

D2b touches only `query.rs` (+ one positional accessor). It does not change
`insert` / `remove` / `despawn`, so the **D2a churn regression (~11–23 % on
`spawn_despawn_churn` / `tracked_membership_churn`) persists exactly as measured in
`../d2-dense-component-columns/results.md`.** Removing it is **D3's** job (a
sparse-set index kills the slot hash on the remove path and its fix-up hash).

## Verdict

- **D2a + D2b together flip the storage rewrite from "mixed" to a strong
  read win:** single-component iteration is **~7–10× faster than the original
  boxed store** and near the theoretical floor; two-component is ~2× faster. For
  iteration-bound, large-N consumers this is the payoff the ladder promised.
- **The remaining costs are now sharply localized**, and both point at the same
  next rung:
  1. the *second* hash in multi-component scans (the non-candidate column's
     `get`/`contains`), and
  2. the D2a churn regression (the remove path's slot hash + fix-up hash).
  **D3 (sparse-set `EntityId → slot`)** addresses both — it makes *every* column's
  slot lookup O(1) hash-free, which would extend the single-column win to the
  multi-column case *and* repay the churn regression. That is the next rung.
- API unchanged; all existing tests + the three new D2b tests pass. The win is
  transparent — existing `for view in query { view.get::<C>() }` code (and Conway,
  and the bench) got faster with no source change.

Per-bench point estimates, one run each; the −85 % effects dwarf the ±5–30 %
small-N run-to-run noise. The D2a `single/100000` baseline was re-confirmed on a
clean rebuild (7.685 ms) to rule out a stale-binary artifact behind the large
delta.
