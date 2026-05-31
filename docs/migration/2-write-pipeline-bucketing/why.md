# Migration 2 — Why: the write pipeline balloons with scale

`Phase::step` collects every `Set`/`Remove` from a phase's systems into one global
`by_component: HashMap<(TypeId, EntityId), ErasedChanges>`, reduces each group, then
applies. That map holds one entry per written `(type, entity)` pair — `T = entities ×
components-set-per-tick` — and is rebuilt and re-hashed every tick. The per-set cost
is not constant: it **balloons with `T`**, exactly the regime an agent/particle sim
runs in.

This migration promotes the shelved
`docs/idea/3-component-storage-performance/d5-write-pipeline-at-scale/` rung **(a)**,
refreshed for the post-feature-10 codebase, now that a concrete consumer is bottlenecked
on it.

## The consumer observation

`evolution-simulation`'s `act` phase (`tmp/timing.log`) is four read-only systems —
`microbe_movement`, `microbe_hunger`, `microbe_reproduction`, `microbe_die` — each
scanning the `Microbe` population and emitting ~2 `Set`s per microbe (`Position`,
`Energy`; `Energy` written twice → reduced). It is the phase that grows with the
population, and it overtakes everything else:

| microbes | act/step | act % of step | tick/step (O(grid), ~const) |
|---|---|---|---|
| 92    | 0.15 ms | 8 %  | 1.79 ms |
| 661   | 0.41 ms | 18 % | 1.61 ms |
| 2 573 | 1.33 ms | 36 % | 1.37 ms |
| 5 193 | 2.67 ms | 50 % | 1.01 ms |
| 8 309 | 5.00 ms | 68 % | 0.10 ms |

The grid-tick cost is flat; `act` scales ~linearly with the population and is the
dominant term once the sim is busy. The systems themselves are cheap per entity
(read a couple of components, build one proposal) — the growth is in the
proposal→reduce→apply pipeline they feed.

## Reproduced in the framework benches (current `main`, feature 10 merged)

`composition_step/full` (each of `N` entities re-`Set`s `M` components/tick) on this
machine — quick criterion run (`--sample-size 10 --measurement-time 1.5`), point
estimates, so treat the **shape** as the signal, not the third digit:

| N | M | T = N·M | ns/step | ns/set |
|---|---|---|---|---|
| 10 000  | 1  | 10k  | 1.89 ms | 189 |
| 1 000   | 16 | 16k  | 3.30 ms | 206 |
| 100 000 | 1  | 100k | 35.6 ms | 356 |
| 10 000  | 16 | 160k | 69.2 ms | 433 |
| 100 000 | 4  | 400k | 239 ms  | 598 |
| 100 000 | 16 | 1.6M | 1.529 s | **956** |

`ns/set` rises ~5× from small `T` to 1.6M, and tracks `T` regardless of how it splits
between `N` and `M` (e.g. `T≈160k` as 10k×16 ≈ `T=100k` as 100k×1). The control
`composition_step/lead` (M columns exist, set only one) stays **flat across M** —
so this is not query/match cost. `proposal_allocation_density` confirms ~1 box/set
independent of payload — so it is not allocation churn either.

## Where the cost is (carried from idea/3·d5's attribution, still valid)

d5's dep-free attribution harness (counting allocator + `Instant`, release) found:

1. **Allocation is a flat 1/set across the whole matrix** — not the balloon.
2. **Per-set wall-clock rises with total working-set size** — the signature of cache
   misses on the O(T) per-step structure: the global `by_component` map, which holds
   `T` entries (tens of MB at 1.6M), is rebuilt every step, and is hashed `T` times
   into a table far larger than cache.

**The lever is the bucketing, not the box.** The phase map re-derives, with a hash
over a 24-byte `(TypeId, EntityId)` key, what the per-type columns can already answer
by array index.

## What feature 10 changed (and didn't)

Feature 10 landed dense `ComponentId` columns + a per-entity `u64` signature and made
**reads/queries much faster** — but it **did not touch the write pipeline**:
`phase.rs` still builds `HashMap<(TypeId, EntityId), ErasedChanges>`, and each applied
set still re-resolves `TypeId → ComponentId` through the registry several times
(`was_present` lookup + `raw_insert` + `record_set_event`, plus `raw_get`/`reducers.get`
in reduce). It also added a small per-write cost (the signature-bit maintenance), so the
high-`T` per-set is now *marginally heavier* than pre-feature-10 (~956 ns vs the d5
research's ~923 ns at 1.6M).

But feature 10 also makes the fix **cleaner than the d5 doc assumed**:

- The column's `slot_of` is **already hash-free** — `sparse: Vec<u32>` indexed by
  `entity.index()` (d3). The entity→slot resolution the d5 plan wanted to introduce
  already exists; the only hashing left on the write path is the global phase map and
  the `TypeId` re-lookups.
- The dense **`ComponentId` (0..64)** turns d5's "bucket by `TypeId` into an M-entry
  HashMap" into a plain **`Vec` indexed by id** — no outer hash at all.
- The **signature** gives `was_present` / add-vs-update membership for free, removing
  the apply pass's extra presence lookup.

## Why now

idea/3·d5 was shelved with an explicit promotion trigger: *"when a concrete consumer
re-sets many components across 10⁴–10⁶ entities each tick and the per-set balloon
bites."* `evolution-simulation` at 8k+ microbes is that consumer. The fix is dep-free
(rayon-only posture intact), API-preserving (`pub(crate)` pipeline only), characterized,
and benched. `research.md` refreshes the d5(a) design for feature-10 main;
`composition_step/full` (balloon) + `composition_step/lead` (flat control) +
`write_path_attribution` (allocs stay 1) are the before/after gate, closed in
`results.md`.
