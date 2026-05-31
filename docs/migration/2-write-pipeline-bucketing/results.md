# Migration 2 — Results: ComponentId-bucketed, sparse-routed writes

Post-implementation measurement closing the loop on `why.md`: did dropping the global
`(TypeId, EntityId)` map for per-`ComponentId` buckets + sparse-slot grouping flatten the
per-set balloon, and at what cost elsewhere?

**Verdict: the balloon is eliminated and there are no regressions.** The per-set cost no
longer scales with total writes `T`; `composition_step/full` is **−44 % to −70 %** (the
biggest win at the biggest scale), the write floor is **−43 % to −56 %**, and the
read-heavy / churn guards are neutral-to-better. Step 4 (parallel apply) is **not needed**
for the current consumer — the serial apply already flattened toward the bandwidth floor.

## Method

- **Baseline (`before_m2`):** `main` at `99e7190` — feature 10 merged, the global
  `by_component: HashMap<(TypeId, EntityId), ErasedChanges>` write pipeline.
- **Candidate:** this branch at `4b28c2a` (steps 1 + 2).
- Criterion at **full sample size** (`--save-baseline before_m2` on main, `--baseline
  before_m2` here), single dev machine. Plus `examples/write_path_attribution.rs` (a
  counting global allocator + `Instant`, release) for ns/set + allocs/set.
- `Δ` is criterion's reported change vs `before_m2` (negative = faster), all `p < 0.05`
  with tight intervals unless noted.

## The balloon is gone (the headline)

`write_path_attribution`, ns/set vs `T = entities × components-set-per-tick`:

| N | M | T | main ns/set | branch ns/set | allocs/set |
|---|---|---|---|---|---|
| 1 000   | 1  | 1k   | 227 | 95  | 1 |
| 10 000  | 1  | 10k  | 304 | 152 | 1 |
| 1 000   | 16 | 16k  | 292 | 157 | 1 |
| 100 000 | 1  | 100k | 432 | 191 | 1 |
| 10 000  | 16 | 160k | 452 | 161 | 1 |
| 100 000 | 4  | 400k | 638 | 127 | 1 |
| 100 000 | 16 | 1.6M | 735 | **223** | 1 |

`main` climbs **227 → 735 ns/set (3.2×)** with `T` — the memory-hierarchy balloon. The
branch is **flat at ~95–223 ns/set** with no monotonic climb: the per-set cost no longer
tracks the working-set size, because the `T`-entry global hash map is gone — changes
bucket by `ComponentId` (array index) and group through each column's array-indexed sparse
slot. **`allocs/set` stays exactly 1** across the whole matrix (the lone proposal box; the
per-step scratch is amortized container allocation, not per-set), so the win is pure
memory-hierarchy / hashing, as `why.md` predicted.

## `composition_step` (criterion, full samples)

`/full` (re-set all `M` components on `N` entities each tick) — the balloon bench:

| N · M (= T) | Δ |
|---|---|
| 1 000 · 1 (1k)    | −44 % |
| 1 000 · 4 (4k)    | −52 % |
| 1 000 · 16 (16k)  | −55 % |
| 10 000 · 1 (10k)  | −50 % |
| 10 000 · 4 (40k)  | −56 % |
| 10 000 · 16 (160k)| −45 % |
| 100 000 · 1 (100k)| −61 % |
| 100 000 · 4 (400k)| −49 % |
| 100 000 · 16 (1.6M) | **−70 %** |

`/lead` (M columns exist, set only one — the control that was already flat in M): also
faster, **−27 % to −46 %**, from step 1's removal of the per-set registry re-lookups plus
the cheaper bucketing. So the gain is not only the balloon; the constant per-set floor
dropped too.

## Write floor and no-regression guards

| bench | Δ | note |
|---|---|---|
| `phase_step_baseline` /100 · /1k · /10k | −44 % · −46 % · −25 % | single-type write pipeline |
| `proposal_allocation_density` 0B · 8B · 64B | −47 % · −44 % · −43 % | per-proposal floor |
| `conway_end_to_end` 100×100 | −1.3 % | read-heavy, write-light — neutral |
| `spawn_despawn_churn` (all sizes) | neutral | CIs straddle 0; not the proposal path |
| `tracked_membership_churn` | −1 % … −5.5 % (10k neutral) | direct insert/remove, lightly touched |

No regression anywhere. Notably this **reverses** feature 10's +6–21 % write-apply cost
(its `results.md`): the per-write signature maintenance feature 10 added is now dwarfed by
the per-set registry lookups and the global-map hashing this migration removed.

## Net

| Workload shape | Direction |
|---|---|
| Write/apply heavy (the agent/particle/large-grid loop) | **−44 % to −70 %** |
| Per-proposal / single-type write floor | **−43 % to −56 %** |
| Read-heavy, spawn/despawn churn | neutral-to-better |

The consumer that motivated this — `evolution-simulation`'s `act` phase (~2 `Set`s/microbe
over the population) — maps to `composition_step/full` at low `M` (−44 % to −61 %).

### Consumer confirmation (`evolution-simulation`, act phase)

Re-measured after the merge. The before/after runs have different food/grid configs and a
stochastic population, so step-by-step isn't comparable; compared at **matched microbe
counts** (a per-entity cost, independent of why the population grew):

| microbes | act before | act after | Δ |
|---|---|---|---|
| ~2 500 | 1.33 ms | 0.70 ms | −47 % |
| ~3 350 | 1.75 ms | 0.97 ms | −45 % |
| ~4 300 | 2.21 ms | 1.30 ms | −41 % |
| ~5 300 | 2.67 ms | 1.45 ms | −46 % |
| ~6 800 | 3.73 ms | 1.85 ms | −50 % |
| ~7 800 | 4.10 ms | 2.12 ms | −48 % |

The `act` phase **roughly halved** (−41 % to −50 %), in the `composition_step/full` low-M
band. The after-run reached ~14.5k microbes (≈2× the population) at ~4 ms act — *below*
what 8.5k microbes cost before. `act` is `.parallel()` (4 read systems) feeding the serial
collect→reduce→apply pipeline; only the serial pipeline changed, so a ~half cut in total
`act` confirms the write pipeline was its dominant cost at scale.

## Step 4 decision: not needed

The research gate (D7): *if ns/set flattens toward the bandwidth floor, the parallel-apply
rung is unnecessary.* It flattened (3.2× balloon → flat). The residual per-set cost at high
`T` (~220 ns) is the irreducible scattered column write, not pipeline overhead. Parallel
apply across columns (idea/3·d5 rung (d)) would chase that residual but is **not warranted**
for the current consumer; it stays captured in the idea doc for a future write-bound case.

## Caveats

Single dev machine. The tens-of-percent deltas reported here are well clear of the noise
floor (`p < 0.05`, tight intervals) and corroborated independently by the allocation
harness's ns/set flattening; treat the `spawn_despawn_churn` near-zero deltas as noise, not
signal.
