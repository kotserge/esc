# Idea 3 · D4 — Plan: Pipeline allocation

From the approved `research.md`. The recommended core (D1 + D1b) is one commit;
measurement is the second; `Changes<C>` inline (D2) and the single-`Set` fast path
(D3) are gated on the numbers. Each commit green under `cargo fmt --check`, `cargo
clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc
--no-deps`, `cargo test`.

## Step 1 — `ErasedChanges` small buffer + pre-sizing (one commit)

**`src/erased.rs`.** Add a `pub(crate)` inline-1 buffer next to `ErasedChange`,
replacing the `Vec<ErasedChange>` the pipeline passes per group:

```rust
pub(crate) enum ErasedChanges {
    Empty,
    One(ErasedChange),
    Many(Vec<ErasedChange>),
}

impl Default for ErasedChanges { fn default() -> Self { ErasedChanges::Empty } }

impl ErasedChanges {
    fn push(&mut self, change: ErasedChange) {
        match self {
            ErasedChanges::Empty => *self = ErasedChanges::One(change),
            // promote One -> Many, preserving push order (prev, then new)
            ErasedChanges::One(_) => {
                let ErasedChanges::One(prev) = std::mem::replace(self, ErasedChanges::Empty)
                    else { unreachable!() };
                *self = ErasedChanges::Many(vec![prev, change]);
            }
            ErasedChanges::Many(v) => v.push(change),
        }
    }
    /// The last-pushed change (for `LastWriteWins`). Consumes self.
    fn into_last(self) -> Option<ErasedChange> {
        match self {
            ErasedChanges::Empty => None,
            ErasedChanges::One(c) => Some(c),
            ErasedChanges::Many(mut v) => v.pop(),
        }
    }
}

// IntoIterator yielding owned ErasedChange in push order (Empty->none, One->one,
// Many->vec). A small enum iterator, or delegate: `Many(v) => v.into_iter()`,
// `One(c) => once(c)`, `Empty => empty()` unified behind a custom iterator type.
```

Change the erased-reduce signatures from `Vec<ErasedChange>` to `ErasedChanges`:

- `ErasedReducer::reduce(&self, current, changes: ErasedChanges) -> Option<AnyComponent>`.
  `Erased::<C,R>::reduce`'s body is unchanged — it already does
  `changes.into_iter().map(...).collect()` (now over `ErasedChanges`).
- `DefaultStrategy::reduce(self, _current, changes: ErasedChanges)` uses
  `changes.into_last()` instead of `Vec::pop` (same last-write-wins semantics, same
  push order).

**`src/phase.rs`.**

- `by_component: HashMap<(TypeId, EntityId), ErasedChanges>`.
- **Pre-size (D1b)** before bucketing: `let total: usize = batches.iter().map(
  Proposals::len).sum(); let mut by_component = HashMap::with_capacity(total);`
  (`total >= group count`, so no rehash-on-grow).
- Bucketing: `by_component.entry((type_id, entity)).or_default().push(
  ErasedChange::Set(value) | ErasedChange::Remove)` (`or_default` → `Empty`).
- `dispatch_reducer` / `run_reduce_parallel` take `ErasedChanges` instead of
  `Vec<ErasedChange>`; `by_component.into_iter().collect()` now yields
  `((TypeId, EntityId), ErasedChanges)`. `groups = by_component.len()` unchanged.

**Tests (`src/erased.rs` `#[cfg(test)]`).** `ErasedChanges`: empty/one/many push
keeps order; `into_iter` yields the same sequence a `Vec` would; `into_last`
returns the last-pushed (Empty→None, One→it, Many→last). The existing
multi-system-write-to-one-entity integration tests + `proposal_allocation_density`
confirm reduction is behaviour-identical (a 2+-change group still reduces the same).

**Gate:** full existing suite (reduction behaviour must be identical) + the new
unit tests.

## Step 2 — Measurement + `results.md` (one commit)

Full criterion, same box. **before = D3** (`6e7f81b`), **after = +D4**:

- `proposal_allocation_density` (marker/small/medium) + `phase_step_baseline` —
  the alloc-path gates. Run **with and without `--features mimalloc`**; report the
  before→after drop on the system allocator **and the shrinking gap to the mimalloc
  number** (the real signal — D4 recovering allocator headroom in-framework).
- `component_scan` (read control, expect ~flat), `conway`, churn benches — guards.

Write `d4-pipeline-allocation/results.md` (table + the system-vs-mimalloc gap
before/after) and cross-link the umbrella. Decide from the numbers whether D2/D3 are
worth pursuing: if #2 (+ pre-size) closes most of the mimalloc gap, stop; if the
remaining gap is the `Changes<C>` vec (#3) or the reducer box (#4), take D2 / D3.

**Gate:** docs/bench only; `cargo test` + the other three still green.

## Step 3 — (Optional, gated on Step 2) `Changes<C>` inline (D2) and/or single-`Set` fast path (D3)

Only if Step 2 shows headroom. Each its own commit + re-measure:

- **D2:** swap `Changes<C>`'s internal `Vec` for the inline-1 buffer (reuse the D1
  shape), preserving the public surface; `IntoIterator::IntoIter` becomes a custom
  iterator (document the type change). Kills alloc #3 for single-change groups.
- **D3:** in `dispatch_reducer`, when a group is a lone `ErasedChange::Set` **and no
  custom `Reducer` is registered** for the type (default-strategy path), route the
  value straight to apply — eliding the `Changes<C>` collection, the reducer call,
  and the output box (#3 + #4) for that case. Behaviour-identical to LastWriteWins
  on a single change.

## Risk

Low; the core is fully internal. The one subtlety is preserving **push order** in
`ErasedChanges` so `LastWriteWins` (`into_last`) and any order-sensitive-but-
commutative reducer observe the same sequence as the old `Vec` — pinned by the unit
tests + the multi-system reduction tests. Public API delta: **none** for the core
(D1/D1b); D2 (if taken) touches only `Changes<C>::IntoIter`.
