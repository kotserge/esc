# Idea 3 · D2 — Results: Dense component columns (D2a, storage-only)

Closes the loop on `description.md` / `research.md`. **Headline: D2a is a
tradeoff, not a pure win** — it makes large-N iteration cheaper but makes
spawn/despawn and membership *churn* dearer, and it leaves the set pipeline flat
(the proposal/reducer boxing it does not touch is D4's territory). The numbers
below should drive the "what next" decision (D2b vs D3 vs optimize the churn path).

## Method

- Machine: AMD Ryzen 5 5600H (12 threads); rustc 1.94.0; 2026-05-30. System
  allocator (the `mimalloc` cross-check is discussed at the end).
- **before** = `a694415` (boxed `HashMap<EntityId, Box<dyn Any>>`); **after** =
  `5a9bc4a` (dense `TypedColumn<C>`). Bench files are byte-identical between the
  two commits — the only variable is `src/`.
- criterion **full** sampling (not `--quick`), `cargo bench --bench <b>`. The
  `change` column is criterion's own before/after estimate (negative = dense
  faster). Point estimates; one run each.
- **Caveat — small-N is noisy.** At N = 100 / 1 000 the per-call work is a few µs
  and run-to-run variance reaches ±30 % (e.g. `component_scan/single/1000` swung
  68 → 103 µs across runs of the *same* boxed code; `phase_step_baseline/100`
  shows −33 % that is pure noise). Trust the N = 10 000 / 100 000 rows and the
  *consistent-sign* effects; treat single small-N cells as indicative only.

## Read / iteration — `component_scan` (the gate D2 targets)

| bench            | boxed      | dense      | change | ns/entity (boxed→dense) |
|------------------|-----------:|-----------:|-------:|-------------------------|
| single / 1 000   |   103.4 µs |    71.1 µs | −31 %  | (small-N noise)         |
| single / 10 000  |   749.4 µs |   708.9 µs |  −5 %  | 74.9 → 70.9             |
| single / 100 000 |   8.538 ms |   7.764 ms |  −9 %  | 85.4 → 77.6             |
| two / 1 000      |   132.1 µs |   137.9 µs |  +4 %  | (small-N noise)         |
| two / 10 000     |   1.412 ms |   1.430 ms |  +1 %  | 141.2 → 143.0           |
| two / 100 000    |  19.149 ms |  16.542 ms | −14 %  | 191.5 → 165.4           |

The read win is **real but modest and scale-dependent**: it appears once the
working set spills cache (single −9 % and two −14 % at 100 k) and is lost in noise
below that. This is exactly the D4 expectation in `research.md`: D2a removes the
per-`get` box-deref + downcast, but keeps **both hashes** (`TypeId`→column,
`EntityId`→slot), and the double hash still dominates each `get`. The big
single-column locality win the D0 snapshot implied needs the query to *stream* the
dense array (**D2b**) and/or the second hash to go (**D3**).

## Set pipeline — `proposal_allocation_density`, `phase_step_baseline`

| bench                              | boxed     | dense     | change |
|------------------------------------|----------:|----------:|-------:|
| proposal_allocation / marker_0B    |  248.2 µs |  250.3 µs |  +1 %  |
| proposal_allocation / small_8B     |  285.5 µs |  279.6 µs |  −2 %  |
| proposal_allocation / medium_64B   |  299.6 µs |  296.5 µs |  −1 %  |
| phase_step_baseline / 1 000        |  248.9 µs |  251.8 µs |  +1 %  |
| phase_step_baseline / 10 000       |   3.109 ms |  2.758 ms | −11 %  |

**Flat** on `proposal_allocation_density` and small `phase_step`, with a real
−11 % at `phase_step/10000`. Expected: a `Set` still allocates the **proposal box**
and the **reducer-output box** (both pipeline, untouched by D2 — that is D4); D2
only removed the *stored* box, which is one of ~three allocations here and is
overwritten in place on the common replace path. So killing storage allocation
barely moves a bench dominated by pipeline allocation. The `phase_step/10000`
improvement is most likely the read side (the reducer's `current` lookup + apply
now hit dense, cache-friendlier values).

## Churn — `spawn_despawn_churn`, `tracked_membership_churn` (the regression)

| bench                                       | boxed     | dense     | change |
|---------------------------------------------|----------:|----------:|-------:|
| spawn_despawn / 100 ent, 1 tracked          |   23.3 µs |   25.9 µs | +11 %  |
| spawn_despawn / 100 ent, 5 tracked          |   54.4 µs |   65.7 µs | +21 %  |
| spawn_despawn / 100 ent, 10 tracked         |   94.1 µs |  112.2 µs | +19 %  |
| spawn_despawn / 1 000 ent, 1 tracked        |  275.4 µs |  271.6 µs |  −1 %  |
| spawn_despawn / 1 000 ent, 5 tracked        |  593.6 µs |  706.5 µs | +19 %  |
| spawn_despawn / 1 000 ent, 10 tracked       |  993.8 µs |   1.227 ms | +23 % |
| tracked_membership / tracked / 10 000       |   2.081 ms |  2.308 ms | +11 % |
| tracked_membership / untracked / 1 000      |   73.6 µs |   88.4 µs | +20 %  |
| tracked_membership / untracked / 10 000     |  794.5 µs |  932.5 µs | +17 %  |

**Dense storage regresses mutation-heavy churn by ~11–23 %**, and the effect is
consistent across sizes and across the *untracked* variant (so it is pure storage,
not lifecycle-index bookkeeping). Two attributable causes, both inherent to the
D2a design choices:

1. **Removal does two hashes, not one.** `swap_remove` looks up + removes the
   entity's slot (hash 1), then must repoint the moved last element's index entry
   (`index.get_mut(&moved)`, hash 2). The boxed `HashMap::remove` was a single
   hash. The `EntityId → slot` HashMap is exactly what **D3's sparse-set** replaces
   with an O(1), hash-free array — which would erase this regression.
2. **The downcast moved to write-time.** `insert_erased` downcasts the boxed value
   to `C` to store it inline; the boxed store kept the box and downcast only at
   read. So write-heavy workloads pay a downcast they used to defer.

## Holistic — `conway_end_to_end`

| bench         | boxed     | dense     | change |
|---------------|----------:|----------:|-------:|
| conway 100×100 | 10.189 ms |  9.770 ms | −4 %   |

A mixed read+mutate workload nets a small win — the iteration savings slightly
outweigh the churn cost at this size.

## `mimalloc` cross-check — inconclusive, deferred to D4

The `--features mimalloc` runs under `--quick` were too noisy to report (they put
mimalloc both faster and slower than the system allocator across benches). It does
not matter for the D2 story: D2's win is on the **read** path (allocator-agnostic),
and it left the **set-pipeline allocation** (proposal + reducer boxes) intact — so
the allocator-recoverable headroom D1 measured is unchanged and is **D4's** to
re-measure against the same knob. No mimalloc numbers are claimed here.

## Verdict

- **The read win is modest (≤ ~14 %, only at 10⁴–10⁵) while the churn cost is
  immediate (~20 %).** For a small-N, churn-heavy consumer (e.g.
  `evolution-simulation`, hundreds of entities spawning/despawning each tick),
  D2a *as it stands* is plausibly net-negative. For a large-N, iteration-bound,
  low-churn consumer it is a net win that grows with N.
- **D2a delivered the structural change it set out to** (storage box gone, values
  contiguous, public API and all tests unchanged), and the measurements land
  exactly where `research.md` predicted: storage-only can't move the read path far
  while both hashes remain, and can't move the alloc benches while the pipeline
  boxing remains.
- **This reshapes the next-rung decision.** The read win needs **D2b** (stream the
  dense array in the query — skip the `EntityId→slot` hash for the scanned column)
  to become decisive; and the churn regression is precisely what **D3** (sparse-set
  index, no hash on the slot lookup or the fix-up) removes. D3 now looks at least
  as motivated as D2b — it both unlocks more read win *and* repays the churn cost.
  See the umbrella ladder; the ordering is a call for the next session.

> Open question for review: given the churn regression, should D2a land on `main`
> at all on its own, or only as a stepping stone kept on the branch until D2b/D3
> make the storage change a net win across workloads? (Consistent with the
> branch's existing "reconsider before `main`" posture.)
