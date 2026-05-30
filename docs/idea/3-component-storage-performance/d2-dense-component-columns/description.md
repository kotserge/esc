# Idea 3 · D2 — Dense component columns (kill the per-stored-value box)

Sub-idea of `docs/idea/3-component-storage-performance/` (the storage-performance
ladder). This folder works rung **D2** in depth — task, research, and (later) plan.
The umbrella `../description.md` keeps the D0–D4 overview and the D0 baseline; this
folder does not duplicate it.

## Task

Replace the inner store of each component column — today a
`HashMap<EntityId, Box<dyn Any + Send + Sync>>` of **individually boxed** values —
with a type-erased *dense* column that owns its `C` values **inline** (a `Vec<C>`
behind an erased vtable, plus an `EntityId → index` map). This removes the
per-stored-value heap allocation and makes the values of one component type
contiguous in memory, while leaving the public API and the "any
`Any + Send + Sync` is a component" ergonomics untouched.

Today (`world.rs`):

```rust
pub(crate) columns: HashMap<TypeId, HashMap<EntityId, AnyComponent>>
//                                              ^ Box<dyn Any + Send + Sync>, one alloc per component
```

Target:

```rust
pub(crate) columns: HashMap<TypeId, Box<dyn ErasedColumn>>
// each column owns Vec<C> inline + an EntityId→index map; no per-value box
```

## Why (idea 3, rung D2)

The umbrella doc's D0 baseline measured a single-component scan at 68–80 ns/entity
and a two-component scan at 133–167 ns/entity (`../description.md`, "Baseline
snapshot"). Reading two `i64`s from a dense array should cost a handful of
nanoseconds; the gap is the double hash (`TypeId` → column, `EntityId` → slot), the
fat-pointer deref into a scattered heap box, and a per-access downcast.

D2 attacks two of the three documented cost classes:

1. **Heap allocation churn** — storage allocations drop from O(components) to
   O(columns) amortized (geometric `Vec` growth instead of one `Box` per stored
   value). This is the same cost class D1 (allocator) and D4 (pipeline) also
   target, but D2 removes the storage allocations outright rather than making them
   cheaper.
2. **Pointer indirection / locality** — values of one type become contiguous, so a
   read is a direct array access instead of chasing a scattered box, and the
   downcast pointer-chase disappears.

It does **not** remove the per-entity `EntityId → index` hash (that is D3's
sparse-set), and on its own it does not change the query to *stream* dense arrays
(that is the D2b/D3 question raised in `research.md`). So D2's guaranteed win is
allocation churn + a per-`get` indirection/downcast saving; how much of the
`component_scan` read headroom it recovers is the thing the measurement step
settles.

## In scope

- A type-erased dense column (`ErasedColumn` trait + generic `TypedColumn<C>`).
- Swapping every `columns` access site (`world.rs`, `query.rs`, `phase.rs`) onto
  the new column surface, behaviour-for-behaviour.
- The one consequential `pub(crate)` ripple: the reducer's `current` parameter
  becomes a borrowed `&dyn Any` instead of `&Box<dyn Any>`, because a dense column
  has no box to lend out (`research.md` D8).
- Re-running the bench suite (read + write/alloc paths, with and without the D1
  `--features mimalloc` knob) to measure the rung, mirroring the `migration/`
  why → results discipline.

## Out of scope (later rungs)

- **D3** — replacing the per-column `EntityId → index` HashMap with a sparse-set
  (kills the second hash) or going to archetypes. D2 keeps the HashMap.
- **D4** — cutting the *transient* boxing in the proposal → reduce → apply
  pipeline. D2 densifies **storage only**; the pipeline keeps handing values around
  boxed.
- Any public API change. `columns` is `pub(crate)`; this is an internal rewrite by
  design (the API-surface discipline in `docs/refactor/1-structure/`).

## Status / placement

Explored on the `idea/3-component-storage-performance` branch and kept here as a
**sub-idea** rather than a top-level `feature/` so it inherits the umbrella's
"reconsider before landing on `main`" posture — promoting the docs implies no
merge to `main`. It still follows the research → plan → implementation discipline
(this folder holds `research.md` now, `plan.md` next, `results.md` after
measurement); promote the whole of idea 3 to `feature/N-<slug>/` if and when a
concrete consumer motivates shipping it.
