# Idea 3 · D4 — Pipeline allocation (cut the transient boxing/vecs per Set)

Sub-idea of `docs/idea/3-component-storage-performance/`. The last rung on the
ladder, **orthogonal to storage** (D2/D3 densified *storage*; D4 targets the
*transient* allocations the proposal → reduce → apply pipeline makes each tick).

## Task

Reduce the per-`Set` heap traffic in `Phase::step`'s collect → reduce → apply flow,
**without a new dependency** and **without changing the public `System` / `Reducer`
/ `Proposal` API**. After D2/D3 the *storage* allocation is gone; what remains is
the pipeline's own churn, which the D1 `mimalloc` knob showed is ~10–26 % of the
write path's wall-clock.

## The transient allocations today (per surviving `Set`)

Tracing one `Proposal::set(e, c)` that reaches apply:

1. **Proposal value box** — `Proposal::set` does `Box::new(c)` → `AnyComponent`
   (`Box<dyn ErasedComponent>`). 1 alloc; freed in `Erased::reduce`'s downcast.
2. **Per-group `Vec<ErasedChange>`** — `Phase::step` buckets changes into
   `by_component: HashMap<(TypeId, EntityId), Vec<ErasedChange>>`; each new group
   allocates a `Vec`. For the dominant "each entity set once per tick" pattern that
   is **one alloc per (component, entity) group**, almost always holding a single
   element.
3. **`Changes<C>` vec** — `Erased::reduce` re-collects the erased changes into a
   typed `Changes<C>` (another `Vec`) to hand the reducer. 1 alloc per group.
4. **Reducer output box** — `reduce(...).map(|v| Box::new(v) as _)` re-boxes the
   result. 1 alloc per group; freed in apply's `insert_erased` downcast.

Plus the per-system `Proposals` `Vec` and the `by_component` `HashMap` itself. So a
single-`Set`-per-entity tick over N entities is roughly **~4N transient
alloc/free + container churn** — the "100k+ allocs/tick" the umbrella doc cites.

## Constraints (these shape the whole rung)

- **No new production dependency.** Rules out `smallvec`, `bumpalo`/arena crates,
  faster-hasher crates. Any small-buffer / arena must be hand-rolled, `pub(crate)`.
- **`Schedule::step` / `Phase::step` stay `&self`** (feature-9 instrumentation
  contract). Rules out owning a reusable scratch buffer mutated across steps
  without interior mutability (which adds its own cost/complexity).
- **Public `Reducer<C>` / `Changes<C>` / `Proposal` API unchanged** where possible;
  any change to `Changes<C>`'s internals must preserve its public surface.
- Reducers stay commutative / order-independent; no fast path may change *which*
  value wins.

## In scope (the dep-free, in-bounds targets — see `research.md`)

- Inline small-buffer for the per-group erased changes (kill alloc #2 for the
  common single-change group).
- Pre-size the `by_component` map from the proposal count (kills its per-step
  grow/rehash; the `&self`-friendly part of what cross-step scratch would buy).
- Possibly inline `Changes<C>` storage (alloc #3) and/or a typed single-`Set`
  fast path.
- Re-measure `proposal_allocation_density` / `phase_step_baseline` (and the churn
  benches) with **and without** the `mimalloc` knob, to separate the in-framework
  win from the allocator's.

## Out of scope

- The **proposal value box** (#1) and **reducer output box** (#4): removing these
  needs typed (non-erased) channels through the pipeline or an arena — a much
  larger change and/or a dependency. Documented as the irreducible-without-deps
  floor unless a later decision revisits the erasure boundary.
- Storage (done in D2/D3); archetypes; any public API change.

## Status / placement

Sub-idea on the `idea/3-component-storage-performance` branch; inherits the
"reconsider before `main`" posture. The lowest-leverage rung (the big wins were
D2/D3), pursued for completeness and to recover dep-free what `mimalloc` showed.
Research → plan → implementation as usual.
