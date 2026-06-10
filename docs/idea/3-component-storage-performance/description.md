# Idea 3 — Component storage performance: boxing, locality, allocation churn

## Status (2026-05-30, branch `idea/3-component-storage-performance`)

The full ladder **D0–D4 has been worked and measured** on this branch (each rung a
sub-folder here with research → plan → results). Net result vs the original boxed
map-of-maps: single-component scan **−86 %** (~12 ns/entity), two-component scan
**−71 %**, spawn/despawn + membership churn **parity-to-better**, write/alloc
**−23…−46 %**, `conway` **−38 %** — with **no public API change**, the
"any `Any + Send + Sync` is a component" ergonomics intact, and `rayon` the only
production dependency (the provisional D1 `mimalloc` bench knob has been dropped now
that it has served its measurement purpose; see the D1 Status below). **Merged to
`main`** (status line updated 2026-06-10; the original held-pending-review posture
is obsolete). The gated
D4 follow-ons (`Changes<C>` inline, single-`Set` fast path) were deliberately not
pursued; the per-`Set` proposal/reducer boxes are the documented dep-free floor.
Rung-by-rung detail below.

## Observation

The framework's defining storage choice — type-erased, individually-boxed
component values in a map-of-maps — is the single biggest lever on simulation
runtime. This doc captures *why*, separates the costs that actually matter from
the ones that don't, and lays out a graduated ladder of changes to explore. It is
shelved (no current consumer is large enough to be bottlenecked), but worth
having written down as a known-known before a consumer hits the wall.

Today's storage (`world.rs`):

```rust
HashMap<TypeId, HashMap<EntityId, AnyComponent>>   // AnyComponent = Box<dyn Any + Send + Sync>
```

Column-per-component-*type*, but each column is a `HashMap<EntityId, _>` of
**individually boxed** values — not a dense array. So it is neither a true
structure-of-arrays/archetype store nor a sparse-set; it is a map of maps of
heap pointers.

## Where the cost is

Two categories of `Box<dyn …>` / dynamic dispatch, with very different profiles.

**Per-value boxing (scales with the sim — this is what matters):**
- Component storage: every component of every entity is its own allocation.
- Proposals: `Proposal::set(e, c)` boxes `c` into `ProposalKind::Set { value: AnyComponent }`.
- Reducer output: `erased.rs` does `reduce(...).map(|v| Box::new(v) as _)` — re-box per reduction group.
- Metric values (feature 9): one `Box<dyn Any>` per metric per step (few; negligible).

**Per-dispatch boxing (cheap — created once, called via vtable):**
- `Arc<dyn System>`, `Arc<dyn ErasedReducer>`, `Arc<dyn ErasedMutSystem>`, `Arc<dyn ErasedMetric>`.

### The three distinct costs

1. **Heap allocation churn — real, scales per mutation.** A single `Set` walks the
   pipeline allocating: proposal box → reducer downcasts it out, produces
   `Option<C>`, re-boxes → apply inserts the new box and drops the prior stored
   box. Roughly **2 allocs + 2–3 frees per mutated component per tick**, on top of
   the container allocations the pipeline makes (`Proposals` per system,
   `by_component` + its `Vec<ErasedChange>` per group). At 50k entities each
   touching a component per tick that is ~100k+ allocs/tick of pipeline overhead.
   This is what the `proposal_allocation_density` bench (feature 7) watches and
   why it is documented as inherent.

2. **Pointer indirection / cache locality — usually dominant at scale.** A boxed
   value lives at a scattered heap address, not adjacent to its neighbours.
   Iterating "all entities with `Position`" pointer-chases into random cache
   lines: ~one cache miss per component access, no prefetch, no SIMD. Fast ECSs
   (Bevy archetypes, EnTT/flecs sparse-sets) pack a component type into a dense
   array precisely to stream through cache. For iteration-bound, large-N sims —
   most simulations — this is typically the biggest factor; the workload becomes
   memory-bandwidth bound, not compute bound.

3. **Dynamic dispatch (vtable) — negligible here.** Every `dyn` call is
   coarse-grained: once per system run, once per reduction group — never per
   entity. The indirect call and lost inlining are amortised over all the work
   inside. Downcasting (`downcast_ref::<C>()`) is one `TypeId` compare per erased
   access. People fixate on this; it is the cheap part.

### The compounding factor

The box does not act alone. The inner store is `HashMap<EntityId, _>`, **keyed by
entity, not a dense index**. Even with the box removed, a component access is
still: hash `TypeId` → bucket → hash `EntityId` → bucket → value — two
cache-unfriendly hash lookups. The box adds one more indirection on top of an
already non-contiguous store. So "the boxing" and "the per-entity HashMap" are
really one combined locality problem; fixing only the box helps allocation churn
but not iteration locality.

### Interaction with `parallel()`

The global allocator is shared state. Under `Phase::parallel()` /
`parallel_reduce()`, many rayon workers malloc proposal/reducer boxes at once and
contend on allocator arenas, which can flatten parallel speedup. See
`docs/migration/1-parallelism-regression/` for the rayon adoption context.

## Possible directions (a graduated ladder — least to most invasive)

Each rung is a separate, independently-shippable experiment. Earlier rungs are
cheap and API-invisible; later rungs touch the storage model and the erased
pipeline.

### D0 — Measurement baseline (do this first)
Before any change, land a bench that isolates the cost the storage rewrite
targets, so each rung is measured rather than assumed.

**Already covered — the write/allocation path (cost 1, D4):** `phase_step_baseline`
(proposal→reduce→apply at N up to 10k) and `proposal_allocation_density`
(per-`Set` boxing across payload sizes) exercise it and confirm the
boxing-dominates hypothesis.

**The gap — the read/iteration path (cost 2, what D2/D3 target):** no clean bench.
`conway_end_to_end` iterates and reads at 10k, but it is a single fixed size and
contaminated by user-side work (a per-tick `HashMap` rebuild + 8-neighbour
counting), so it can neither isolate storage access nor show the scaling curve.

**Add a `component_scan` bench** that scans a query and reads each matched entity's
component(s) with trivial per-entity work (a field add), parameterized across N
(1k / 10k / 100k) so the locality curve becomes visible as the working set spills
L2/L3. Two shapes:
- single-component scan (one column) — baseline iteration/read cost;
- two-component scan (`with::<A>().with::<B>()`) — the multi-column locality cost
  archetypes/D3 specifically attack.

Iterate the query directly (not through `Schedule::step`) to isolate storage
access from pipeline overhead. **Limitation:** criterion measures wall-clock, not
cache-miss/allocation counts — for attribution run it under `perf stat` / `dhat`
out of band; the committed bench stays criterion-only per `benches/README.md`.
This is the "before" for D1–D4 and the regression guard afterward.

#### Baseline snapshot

`component_scan`, criterion `--quick`. Machine: AMD Ryzen 5 5600H (12 threads),
rustc 1.94.0, 2026-05-29. Point estimates; criterion's own baselines live in
`target/criterion/` (local-only) — this written snapshot is the cross-machine
reference for D1–D4. Numbers are machine-specific; re-baseline on the same box
before comparing.

| N       | `single` total | `single` /entity | `two` total | `two` /entity |
|---------|----------------|------------------|-------------|---------------|
| 1,000   | 68.1 µs        | 68.1 ns          | 133.3 µs    | 133.3 ns      |
| 10,000  | 719.6 µs       | 72.0 ns          | 1.405 ms    | 140.5 ns      |
| 100,000 | 7.99 ms        | 79.9 ns          | 16.67 ms    | 166.7 ns      |

Reading two `i64`s should cost ~1–5 ns/entity from a dense array; we pay
68–167 ns — the double hash (`TypeId` → column, `EntityId` → slot) + fat-pointer
deref + downcast per `get::<C>()`. That gap is the headroom D2/D3 target.

- **Locality penalty rises with N** (the curve to flatten): `single` 68 → 72 →
  80 ns/entity (+17 % over 1k → 100k), `two` 133 → 141 → 167 ns/entity (+25 %). A
  moderate rise, not a cliff — the fixed hashing cost masks some misses, and the
  tight spawn loop likely left boxes roughly sequential in the heap (a churning,
  long-running sim would fragment that and widen the gap).
- **Multi-column ≈ 2× and scales worse:** `two` ≈ 2× `single` (two lookups/entity)
  and rises 25 % vs 17 % — the two-scattered-columns cost archetypes/D3 attack,
  distinct from the single-column case D2 already helps.

### D1 — Thread-caching global allocator (zero API change)
Drop in `mimalloc` / `jemalloc` via `#[global_allocator]` (in the *consumer*, or
behind a crate feature). Attacks cost (1) and the parallel allocator contention
directly, with no framework-API change. Open: make it a `esc` dev/bench feature
only, or leave it entirely to consumers? Likely the latter — allocator choice is
a binary-level decision, not a library's to impose.

**Measured (mimalloc vs system, same machine/params, idea-3 branch):** −10–26 % on
the write/allocation benches (`phase_step_baseline`, `proposal_allocation_density`;
biggest at the highest allocation volume), and ~0 on the read-bound
`component_scan` control. So the allocation-churn cost is real and ~10–26 % of the
write path is recoverable allocator overhead. The win does *not* touch the
read/iteration path — that's D2/D3.

**Status — resolved (2026-05-30): the mimalloc wiring has been dropped.** It was an
optional, off-by-default bench feature kept only to measure the allocator headroom
through D2–D4; once D4 closed the allocator gap on the representative write bench
(`d4-pipeline-allocation/results.md`), it had served its purpose. The optional
dep, the `[features] mimalloc`, `benches/common/mod.rs`, and the `mod common;`
lines were removed, so **`rayon` is again the only production dependency**. The
finding stands as a **consumer recommendation**: a consumer that is allocation-bound
can set a thread-caching global allocator (mimalloc/jemalloc) in its *own* binary;
esc does not impose one. (D1 was the smallest win on the least-important axis, and
the only rung that would have needed a dependency — so dependency-free D4 carried
the in-framework allocation win instead.)

### D2 — Store components inline in the per-type map (kill the storage box)
Replace `HashMap<EntityId, Box<dyn Any>>` per type with a type-erased *dense*
container that owns `C` values inline (e.g. a `Vec<C>` behind an erased vtable for
drop/swap/move, plus an `EntityId → index` map). Removes the per-stored-value
allocation and gives **contiguous values within a type** — attacking both (1) and
(2). The entity→index map is still a hash (or could become a sparse-set; see D3).
Open questions:
- How to erase a *homogeneous typed column* without per-element `Box`? A custom
  `ErasedColumn` holding a `Vec<C>` + a manual vtable (`drop_at`, `swap_remove`,
  `get_ptr`), or a blob `Vec<u8>` + layout. This is the crux of the work.
- The proposal/reducer pipeline still hands values around type-erased
  (`AnyComponent`). Either keep boxing *in the pipeline* (cheap-ish, transient)
  and only densify *storage*, or thread typed columns all the way through reduce
  (much larger change). Start with storage-only.
- Keep the "any `Any + Send + Sync` is a component" ergonomics — no `PartialEq`,
  no registration. A manual-vtable column can preserve that.

**Worked + measured** in `d2-dense-component-columns/` (D2a, storage-only):
landed dense `TypedColumn<C>` behind an `ErasedColumn` trait with no public-API
change. Result was a **tradeoff, not a pure win** — read/iteration at scale
improved (`component_scan` single 100k −9 %, two 100k −14 %; `conway` −4 %) but
spawn/despawn + membership *churn* regressed ~11–23 % (each removal now does a
`swap_remove` + an index fix-up, a second hash vs the old single `HashMap::remove`;
the downcast also moved to write-time). The set pipeline stayed flat (its boxing is
D4). See `d2-dense-component-columns/results.md`.

**Then D2b** (`d2b-dense-iteration-query/`) added the single-column dense-iteration
fast path: iterate the candidate column by dense position and let
`EntityView::get` of the candidate type read `dense[slot]` directly instead of
hashing. This was a **large, clean read win** — `component_scan/single` dropped
~85 % to **~11 ns/entity** (hash-free, the dense-array ideal; ~7–10× faster than
the original boxed store), and `component_scan/two` dropped ~40 % (candidate column
hash-free; the *other* column still hashes). No churn impact (read-only). See
`d2b-dense-iteration-query/results.md`. The two remaining costs — the
non-candidate column's hash in multi-component scans, and the D2a churn regression
(remove-path slot hash + fix-up hash) — both point at **D3**, which makes *every*
column's slot lookup O(1) hash-free.

### D3 — Sparse-set or archetype columns (kill the per-entity hash too)
Go to dense contiguous arrays indexed via a sparse-set (`EntityId → dense index`,
`dense → EntityId`) per component type, or full archetypes (entities grouped by
component signature, each archetype a set of parallel dense arrays). Fully
attacks (2): iteration streams through packed arrays, queries intersect by
smallest set as today but over contiguous data.
Open questions:
- Sparse-set per type is simpler and matches the current "column-per-type,
  pick-smallest-candidate" query model with minimal conceptual change; archetypes
  iterate faster for multi-component queries but add an archetype graph,
  move-on-insert/remove churn, and far more machinery. **Sparse-set is the likely
  sweet spot** for this framework's philosophy (minimum surface, no archetype
  bookkeeping).
- Entity id reuse / generations: dense indices need a stable `EntityId → slot`
  mapping; interacts with the opaque `EntityId` (inner `u64` is `pub(crate)`).
- Interaction with the lifecycle change-log (feature 5) and the per-entity
  tracked-type index (feature 8) — both currently lean on the map-of-maps shape.
  A storage rewrite must keep their `added/changed/removed/spawned/despawned`
  semantics intact.

**Worked + measured** in `d3-sparse-set-index/`: landed the sparse-set per column
plus generational `EntityId` (index recycled with a generation tag, still opaque).
This made *every* column's slot lookup hash-free and was a broad win — the
two-component scan **−52 %** (vs D2a+D2b) and the D2a churn regression **fully
repaid** (membership churn −61 %, spawn/despawn churn −30 %, both now ≤ the original
boxed store). Cumulative **boxed → D2a+D2b+D3**: single-scan −86 %, two-scan −71 %,
churn parity-to-better, write/alloc −8…−21 %, conway −38 %. See
`d3-sparse-set-index/results.md`. **The storage rewrite is now a net win across
read and churn**; the only remaining cost on this ladder is the pipeline boxing
(D4). Generational ids also closed the latent stale-id aliasing of
`docs/bug/1-entitiy-id-leak/`.

### D4 — Reduce pipeline allocation (orthogonal to storage)
Independent of D2/D3: cut the transient boxing in the proposal→reduce→apply flow.
Options to explore — small-buffer/inline storage for `Proposals`, arena/bump
allocation for a tick's proposal boxes (reset each step), or a typed fast-path for
single-`Set` groups that skips the `Vec<ErasedChange>`. Attacks cost (1) without
touching the storage model.

**Worked + measured** in `d4-pipeline-allocation/`: an inline-1 `ErasedChanges`
buffer for the per-group changes plus pre-sizing `by_component` (both dep-free,
`&self`-preserving) cut the write path **−25…−38 %** on the system allocator and
**closed the allocator gap** on `phase_step_baseline` (mimalloc no longer helps —
the allocations it recovered are gone). The residual ~18 % gap survives only on the
pure-`Set` `proposal_allocation_density` micro-bench, dominated by the per-`Set`
proposal/reducer boxes — the dep-free floor (removing those needs an arena or typed
channels). D2 (`Changes<C>` inline) and D3 (single-`Set` fast path) were **not
pursued** — the gated measurement showed the gap already closed on representative
workloads. See `d4-pipeline-allocation/results.md`.

### D5 — Write pipeline at scale (many entities × many components)
Captured + **attributed**, not yet worked (`d5-write-pipeline-at-scale/`). The
`composition_step/full` bench showed per-set write cost ballooning ~4.5× with the
total set count `T = N·M`. A dep-free counting-allocator harness
(`examples/write_path_attribution.rs`) pinned the cause: **allocation is exactly 1
per set and flat** (D4's box floor), while **per-set wall-clock tracks `T`
regardless of the N/M split** — cache misses on the O(`T`) per-step
`by_component: HashMap<(TypeId, EntityId), …>`, not allocation. The highest-leverage
fix (dep-free, API-preserving) is to **drop the global map and route writes through
the per-type columns' sparse index** (array lookups, no hash); arena boxing,
typed command buffers, and parallel-apply are the further rungs. **Worked since
(2026-06-10 note):** `docs/migration/2-write-pipeline-bucketing/` shipped exactly this
fix — the `by_component` map is gone, replaced by `ComponentId` bucketing through the
columns' sparse index; this section is kept as the original attribution record. See
`d5-write-pipeline-at-scale/` and the migration's `results.md`.

## Open design questions (cross-cutting)

- **Preserve the public contract.** Whatever changes, keep: read-only systems
  returning `Proposals`, per-component reducers over `Changes<C>`, default
  strategy, despawn-before-reduce-before-spawn ordering, and "any `Any + Send +
  Sync` is a component" with no `PartialEq`/registration tax. The storage is
  `pub(crate)`; this is an internal rewrite, not an API change — by design.
- **Where to stop.** D1 alone may buy enough for mid-size sims. D2 is the biggest
  bang-for-buck (kills storage allocs + gives intra-type contiguity) without the
  archetype complexity. D3 is only worth it for genuinely large-N,
  iteration-bound consumers.
- **Measurement first.** Any rung must be justified against a bench that models
  the target workload — large-N, cheap-per-entity, iteration-heavy — which the
  current suite (`conway_end_to_end`, `proposal_allocation_density`) only partly
  covers. A "many dumb entities" bench should land *before* D2/D3 so the win is
  measured, not assumed (mirrors the `migration/` why → results discipline).

## Why shelved / when to promote

No in-framework consumer is bottlenecked today. `evolution-simulation` runs at
~1ms/step with a few hundred microbes (the per-phase `[step]` telemetry from
feature 9), comfortably in the regime where per-entity logic hides the storage
costs. The boxed map-of-maps was a deliberate trade: maximum flexibility and
minimum surface (no archetype graph, no layout/`PartialEq` constraints) over
iteration speed.

Promote to `feature/N-<slug>/` when a concrete consumer hits the wall — a large-N
(10⁴–10⁶), iteration-bound, memory-bandwidth-limited workload (a particle/agent
sim, a big cellular grid). Land **D0** first to establish the baseline, then start
at **D1** (free), then **D2** (the high-value, API-invisible storage
densification), and only reach for **D3** if the D0 bench proves multi-component
iteration locality is still the bottleneck.

See also: `docs/feature/7-benchmarks/` (the bench harness + `proposal_allocation_density`),
`docs/feature/8-per-entity-tracked-index/` (a prior targeted storage-cost fix),
`docs/migration/1-parallelism-regression/` (rayon / allocator-contention context),
`docs/idea/1-world-snapshot/`.
