# Feature 10 — Results: component registration (dense `ComponentId`)

Post-implementation measurement closing the loop on the feature: did dense
`ComponentId` routing + bitset signatures + the deleted lifecycle index pay off,
and what did the breaking `register` requirement cost?

## Method

- **Baseline (`before`):** `main` at `ace3a55` — dense columns (idea-3) + the
  feature-8 per-entity tracked index, keyed by `TypeId` throughout. The pre-feature-10
  state.
- **Candidate:** this branch at `fdea33e` (steps 1–3 + the D12 strict-access change).
- Criterion baselines (`--save-baseline before` on `main`, `--baseline before` here).
  **Quick run** for a same-machine A/B: `--warm-up-time 0.5 --measurement-time 1.5
  --sample-size 10`. Single dev machine, so treat single-digit percentages as noise;
  the deltas that matter here are tens of percent and `p < 0.05` with tight intervals.
- Numbers below are point estimates; `Δ` is criterion's reported change vs `before`
  (negative = faster).

## Read / query path — the headline win

Multi-filter matching collapses from one `column.contains()` probe per constrained
type per entity to a single `u64` mask test. `composition_scan/full` (intersect all
`M` `with` filters, read all `M`) shows it: the matching cost stops scaling with `M`,
leaving the irreducible per-component reads.

| bench | before | after | Δ |
|---|---|---|---|
| `composition_scan/full` n100000 m1 | 1.68 ms | 0.81 ms | **−52 %** |
| `composition_scan/full` n100000 m4 | 12.90 ms | 6.60 ms | **−49 %** |
| `composition_scan/full` n100000 m16 | 55.76 ms | 48.28 ms | **−14 %** |
| `composition_scan/lead` n100000 m16 | 1.65 ms | 0.83 ms | **−50 %** |
| `component_scan/single` 100000 | (−27 %) | 0.80 ms | **−27 %** |
| `component_scan/two` 100000 | (−40 %) | 3.14 ms | **−40 %** |

- `full` wins most where matching dominates (low `M`, ~−50 %) and least at `M = 16`
  where the all-`M` reads dominate and are unchanged (−14 %).
- `lead` (one `with`, one read, in an `M`-column world) is now **flat in `M`**
  (~0.83 ms at m1/m4/m16) and ~2× faster than `before`. This exceeds what the
  matching change alone explains — the dense-`Vec` column routing (array index vs a
  per-access `HashMap<TypeId>` lookup) and the removal of the `ErasedComponent`
  indirection layer (step 1) are the other contributors. The split was not attributed.

## Lifecycle / despawn churn — the index removal pays off

Step 3 deleted the feature-8 per-entity tracked index (`HashMap<EntityId,
Vec<TypeId>>`) and derives a despawning entity's tracked components from
`signature & tracked_mask` instead. Tracking now costs a mask bit, not per-mutation
upkeep — so the tracked vs untracked gap essentially closes.

| bench | before | after | Δ |
|---|---|---|---|
| `tracked_membership_churn/tracked` 10000 | 1.57 ms | 0.40 ms | **−74 %** |
| `tracked_membership_churn/tracked` 100 | 14.2 µs | 3.9 µs | **−73 %** |
| `lifecycle_overhead/tracked` 10000 | 2.52 ms | 1.91 ms | **−24 %** |
| `spawn_despawn_churn` 1000 / tracked_10 | 894 µs | 558 µs | **−37 %** |
| `spawn_despawn_churn` 100 / tracked_10 | 80.8 µs | 46.2 µs | **−43 %** |

`tracked_membership_churn/tracked` is now within noise of its `untracked` sibling
(0.40 ms vs 0.40 ms at 10000) — the per-mutation index maintenance is gone.

## Write / step path — the registration cost

The flip side: every applied write now resolves `TypeId → ComponentId` through the
registry and maintains the entity signature bit. On write-bound, query-light paths
that is pure overhead.

| bench | before | after | Δ |
|---|---|---|---|
| `phase_step_baseline` 10000 | 1.455 ms | 1.611 ms | **+12 %** |
| `composition_step/lead` n1000 m16 | 137.9 µs | 151.5 µs | **+10 %** |
| `composition_step/full` n1000 m1 | 131.1 µs | 151.7 µs | **+16 %** |
| `proposal_allocation_density/marker_0B` | 136.6 µs | 148.3 µs | **+9 %** |
| `conway_end_to_end/100x100` | 5.44 ms | 5.77 ms | **+6 %** |
| `tracked_membership_churn/untracked` 10000 | 333 µs | 401 µs | **+21 %** |
| `lifecycle_overhead/untracked` 10000 | 1.445 ms | 1.613 ms | **+11 %** |

The regression is bounded (~+6 % to +16 %, worst case +21 % on the tiniest ZST-marker
insert/remove loop where the per-write signature bit is the largest relative cost).
`composition_step/full` at the largest sizes is neutral-to-better (n100000 m16: −6 %),
where reduce/apply work dwarfs the per-write bookkeeping.

## Net

| Workload shape | Direction |
|---|---|
| Query / scan heavy (the common ECS read loop) | **−14 % to −54 %** |
| Lifecycle-tracked, despawn churn | **−24 % to −74 %** |
| Write / apply heavy, query light | **+6 % to +21 %** |

Feature 10 trades a modest, bounded write-apply cost for a large read/query speedup
and removes the lifecycle index outright. For the workload an ECS actually runs —
systems query the world far more than they write it — the trade is favourable.
Beyond the wall-clock: iteration/apply order is now deterministic (id-ordered `Vec`
vs `HashMap` randomization), and a whole `HashMap` (the feature-8 index) plus the
`ErasedComponent` hack are gone.

The one hard constraint introduced is the **64-component cap** (the `u64` signature);
a word-`Vec` bitset would lift it if a consumer ever approaches it.

## Caveats

Quick same-machine run (`--sample-size 10`, 1.5 s measurement) for an A/B delta, not
a precision baseline. Re-run with full sample sizes on a quiet/pinned machine before
treating any single-digit number as real. The tens-of-percent deltas reported here
are robust to that noise floor.
