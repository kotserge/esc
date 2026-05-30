# Idea 3 · D4 — Research: Pipeline allocation

Sub-idea of `docs/idea/3-component-storage-performance/`. Cut the transient
per-`Set` heap traffic in `Phase::step`, dependency-free, public API intact.
Decisions below each carry a `> Note:` slot.

## Goal

Recover, in-framework and dep-free, the allocation overhead the D1 `mimalloc` knob
showed (~10–26 % of the write path) that D2/D3 didn't already remove. Storage
allocation is gone; the remaining churn is the pipeline's own (the proposal box,
the per-group change vecs, the reducer-output box).

Success criterion: `proposal_allocation_density` / `phase_step_baseline` improve
measurably on the system allocator, the gap to the `mimalloc` run narrows
(less allocator-recoverable headroom left), and **no public API or behaviour
change** — every existing test passes, reducers still see the same `Changes<C>`.

## Allocation inventory (per surviving `Set`, common single-change group)

| # | allocation | where | freed |
|---|------------|-------|-------|
| 1 | proposal value `Box<dyn ErasedComponent>` | `Proposal::set` (`Box::new(c)`) | in `Erased::reduce` downcast |
| 2 | per-group `Vec<ErasedChange>` | `Phase::step` `by_component` bucketing | end of step |
| 3 | typed `Changes<C>` vec | `Erased::reduce` re-collect | after reducer |
| 4 | reducer-output `Box<dyn ErasedComponent>` | `Erased::reduce` (`Box::new(v)`) | in apply `insert_erased` downcast |

\#2 and #3 are the dep-free, internal targets (both almost always hold **one**
element). #1 and #4 are the erasure-boundary boxes — see D4 below.

## Open decisions

### D1 — Inline small-buffer for the per-group erased changes (#2) — recommended core

Replace `Vec<ErasedChange>` in `by_component` with a hand-rolled, `pub(crate)`
small buffer that stores the common single change inline and spills to a `Vec` only
for 2+:

```rust
pub(crate) enum ErasedChanges {        // internal; ErasedChange is pub(crate)
    Empty,
    One(ErasedChange),
    Many(Vec<ErasedChange>),
}
// push(ErasedChange): Empty->One, One->Many(vec![prev, new]), Many->push
// into_iter() -> a small enum iterator
```

`Phase::step` buckets into `HashMap<(TypeId, EntityId), ErasedChanges>`; reduce
consumes it. For the dominant "each entity set once per tick" pattern this removes
**one heap allocation per (component, entity) group** with no API or behaviour
change (fully internal — `ErasedChange` and the bucketing are `pub(crate)`/local).
Cost: a small enum type + its iterator.

**Recommendation: do this first.** Biggest alloc-count reduction for the least
risk; entirely internal.

> Note:

### D1b — Pre-size the spine containers within the step (the cheap part of cross-step reuse)

The `by_component` HashMap is rebuilt from empty each step; inserting N groups
triggers ~log N reallocations that re-hash every live entry (~2N hash-ops amortized
vs N for a pre-sized table). The grow/rehash — not the single allocation — is the
real cost, and it is recoverable **without** cross-step state, by reserving up front
from the known proposal count:

```rust
let total: usize = batches.iter().map(Proposals::len).sum();
let mut by_component = HashMap::with_capacity(total); // total >= group count: no grow
```

`total` is an upper bound on the group count (several proposals can collapse into
one group), so `with_capacity(total)` guarantees no growth at a small, transient
memory overshoot. The other spine containers are minor; reserve them only where a
cheap loose bound exists (e.g. `resolved` = `by_component.len()` after bucketing).
The HashMap is the one that matters. Stays `&self`, dep-free, one fresh allocation
per step.

**Recommendation: fold into the D1 commit.** It captures the bulk of what cross-step
scratch (D5) would buy, without fighting the `step(&self)` contract.

> Note:

### D2 — Inline `Changes<C>` storage (#3) — optional, one API wrinkle

`Changes<C>` (public) wraps `items: Vec<ComponentChange<C>>`; `Erased::reduce`
re-collects into it. Swapping its internal storage to the same inline-1 buffer
kills alloc #3 for single-change groups. The public surface (`new` / `push` /
`extend` / `len` / `is_empty` / `iter` / `FromIterator` / `Default`) is preserved,
**except** `IntoIterator::IntoIter`, which is today `std::vec::IntoIter<...>` and
would become a custom enum iterator. That associated type is public but practically
never named by users (`for ch in changes` / `.into_iter()` are unaffected).

- **Option A**: leave `Changes<C>` as a `Vec` (skip #3). Simplest; #3 remains.
- **Option B**: inline it, accept the `IntoIter` type change (invisible in
  practice, but technically a public-type change). Reuses the D1 buffer type.

**Recommendation: defer to a follow-up — do D1 first and *measure*.** If #2 alone
closes most of the `mimalloc` gap, #3 may not be worth the (minor) public-type
churn. If the user wants both at once, take Option B (the `IntoIter` change is
acceptable on this unmerged branch). Lead with measurement, not assumption.

> Note:

### D3 — Typed single-`Set` + default-strategy fast path (#2+#3+#4 at once) — evaluate, likely defer

For the *most* common group — exactly one `ErasedChange::Set` resolved by
`LastWriteWins` (the default strategy, or no registered reducer) — the result is
just that value. Such a group could skip the `Changes<C>` collection, the reducer
call, **and** the output box (route the proposal's *own* box straight to apply),
killing #2/#3/#4 together.

But it only applies when **no custom `Reducer<C>` is registered** for the type (a
registered reducer must run even on a single change — it may transform the value),
so it special-cases the default-strategy path and adds a branch + a "is this group a
lone Set?" check to the hot loop. It also reaches into the reduce/apply seam more
than D1/D2.

**Recommendation: measure D1 (±D2) first; only pursue D3 if the numbers show the
remaining boxing (#4) still dominates and the default-strategy path is the common
case for the target workloads.** Risk/complexity is higher than its likely marginal
gain over D1+D2.

> Note:

### D4 — The erasure-boundary boxes (#1, #4) — the dep-free floor

Removing the proposal box (#1) and the reducer-output box (#4) needs either an
**arena/bump allocator** (a dependency, or a hand-rolled bump allocator for
type-erased values — significant unsafe machinery) or **typed channels** that carry
`C` through reduce without erasing (a large redesign touching `System` output and
the `Erased*` layer). Both are out of D4's dep-free, API-stable scope.

**Recommendation: document #1/#4 as the floor for this rung.** Note that the D3
fast path is the *only* way to elide #4 dep-free, and only for the default-strategy
single-`Set` case. A future "typed pipeline" idea could revisit the erasure
boundary if a consumer is allocation-bound after D1–D3.

> Note:

### D5 — Reusable cross-step scratch (rejected)

Owning `by_component` / the spine vecs on the schedule and `clear()`-ing (retaining
capacity) instead of reallocating each step would keep them warm across steps. But:

- **Most of its benefit is already captured by D1b.** The real cost is the HashMap
  grow/rehash, which in-step pre-sizing removes. Cross-step reuse adds only the
  marginal saving of *the one container allocation per step* — negligible against
  the N inserts (and against the per-`Set` boxes that dominate).
- **It fights the `step(&self)` contract** (feature-9). Persisting a buffer needs
  `&mut self` (breaks the contract + call sites), interior mutability
  (`RefCell`/`Mutex` → makes `Schedule`/`Phase` `!Sync`, a bounds regression with
  `parallel()` friction), or a thread-local (dep-free and keeps `&self`/`Sync`, but
  adds a reentrancy assumption + boilerplate) — all to buy ~one allocation/step.

**Recommendation: rejected; keep `step(&self)` and take the in-step pre-size (D1b)
instead.** Revisit only if a measurement ever shows the per-step container
allocation itself (not the rehash) is a hotspot — which is implausible.

> Note:

### D6 — Measurement

Same box, full criterion. **before = D3** (`6e7f81b`), **after = +D4**:

- `proposal_allocation_density` (marker/small/medium) and `phase_step_baseline` —
  the alloc-path gates; expect a measurable drop from removing #2 (±#3).
- Run each **with and without `--features mimalloc`**: D4's purpose is to shrink the
  *system-allocator* number toward the mimalloc number (i.e. recover allocator
  headroom in-framework). Report the before/after gap to mimalloc — that gap
  closing is the real signal.
- `component_scan` (read, unaffected — control), `conway`, churn benches — guards.

Record in `d4-.../results.md`; cross-link the umbrella. Honest framing: D4's ceiling
is small (the big wins were D2/D3); the measurement decides whether #3/D3 are worth
pursuing beyond #2.

> Note:

### D7 — Tests

Existing suite is the behaviour gate (the pipeline change must be invisible). Add
unit coverage for the `ErasedChanges` small buffer: empty / one / spill-to-many
push order, and `into_iter` yielding the same multiset as a `Vec` would — so a
multi-system write to the same `(component, entity)` (2+ changes) still reduces
identically. The `proposal_allocation_density` and multi-system tests confirm the
end-to-end behaviour.

> Note:

## Sequencing / risk

Low risk, fully internal for the recommended core (D1). Steps:

1. `ErasedChanges` small buffer (`erased.rs` or a small module) + swap
   `Phase::step`'s `by_component` value type + pre-size it from the proposal count
   (D1b) + the reduce-dispatch consumption + unit tests. One commit, green.
2. Measurement + `results.md` (+ decide D2/D3 from the numbers). One commit.
3. *(Optional, gated on D6)* `Changes<C>` inline (D2) and/or the single-`Set` fast
   path (D3), each its own commit + re-measure.

Each green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo test`.

## Public API delta

**None** for the recommended core (D1) — `ErasedChanges` is `pub(crate)`, the
bucketing is internal. D2 (if taken) changes only `Changes<C>`'s `IntoIter`
associated type (invisible in practice). `Reducer<C>` / `Proposal` / `System`
unchanged.
