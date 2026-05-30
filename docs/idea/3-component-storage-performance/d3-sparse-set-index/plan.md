# Idea 3 · D3 — Plan: Sparse-set index + generational entity ids

From the approved `research.md` (all decisions `ok`). Three commits, each green
under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo test`. The id-lifecycle
change lands **first and alone** (storage still HashMap-indexed) to isolate the
subtle part; the sparse-set swap is mechanical on top.

## Step 1 — Generational `EntityId` + id recycling (one commit)

**`src/entity.rs`.** Keep `pub struct EntityId(pub(crate) u64)`; add `pub(crate)`
helpers and a legible `Debug`:

```rust
impl EntityId {
    pub(crate) fn new(index: u32, generation: u32) -> Self {
        EntityId(((generation as u64) << 32) | index as u64)
    }
    pub(crate) fn index(self) -> u32 { self.0 as u32 }
    pub(crate) fn generation(self) -> u32 { (self.0 >> 32) as u32 }
}
// manual Debug: f.debug_struct("EntityId").field("index", &self.index())
//                .field("generation", &self.generation()).finish()
```

Drop `#[derive(Debug)]`, keep `Clone, Copy, PartialEq, Eq, Hash`.

**`src/world.rs`.** Replace the `next_id: u64` field with:

```rust
generations: Vec<u32>,   // generations[i] = current generation at index i
free_indices: Vec<u32>,  // freed indices, LIFO
```

(both `Vec::default()`-friendly, so `#[derive(Default)]` stays). Rewrite:

- `allocate_id`:
  ```rust
  let (index, generation) = match self.free_indices.pop() {
      Some(i) => (i, self.generations[i as usize]),
      None => { let i = self.generations.len() as u32; self.generations.push(0); (i, 0) }
  };
  let entity = EntityId::new(index, generation);
  self.entities.insert(entity);
  entity
  ```
- `despawn`: guard on liveness first (prevents double-free → which would hand the
  same index out twice and alias), then recycle:
  ```rust
  if !self.entities.remove(&entity) { return; } // not live: stale/dup despawn is a no-op
  for column in self.columns.values_mut() { column.remove(entity); }
  self.columns.retain(|_, column| !column.is_empty());
  let _ = self.record_tracked_membership_drop_entity(entity);
  let i = entity.index() as usize;
  self.generations[i] = self.generations[i].wrapping_add(1); // D7: documented wrap
  self.free_indices.push(entity.index());
  ```
  (`exists`, `get`, `contains`, `column`, the `raw_*` helpers, and `track` are
  unchanged — columns are still `HashMap<EntityId, _>`-keyed by the full id this
  commit.)

**Construction sites & helpers.** Update the `column.rs` test helper `eid(n)` to
`EntityId::new(n as u32, 0)`; grep the tree for any other `EntityId(` construction
in tests and convert. (`World::allocate_id` is the only non-test site.)

**Test (`tests/it-dense-columns.rs`).** Reuse/stale-id safety (research D4/D10.1):
spawn `a` with a component, despawn `a`, spawn `b`; assert `a != b`, `a` and `b`
share an index but differ in generation, `!world.exists(a)`, `world.get::<C>(a) ==
None`, and `b`'s component is intact (not aliased by `a`). Also: despawning `a`
twice is a no-op (no panic, `b` unaffected).

**Gate:** full existing suite (lifecycle, conway, dense-columns) + the new test.
The HashMap-keyed columns + generational ids must be behaviour-identical except for
the intended recycling.

## Step 2 — Column sparse-set (one commit)

**`src/column.rs`.** Replace `TypedColumn`'s `index: HashMap<EntityId, usize>` with
a sparse array; rename `entities` → `dense_entities`:

```rust
const NONE: u32 = u32::MAX;
struct TypedColumn<C> {
    dense: Vec<C>,
    dense_entities: Vec<EntityId>, // slot → full id
    sparse: Vec<u32>,              // entity index → slot, or NONE
}
```

Port (all hash-free, array-indexed):

- `slot_of(&self, id) -> Option<usize>`: `let i = id.index() as usize; (i <
  sparse.len() && sparse[i] != NONE && self.dense_entities[sparse[i] as usize] ==
  id).then(|| sparse[i] as usize)` — the `dense_entities == id` check validates the
  generation (rejects stale ids).
- `contains(id)` = `slot_of(id).is_some()`.
- `get(id)` / `get_any(id)` = `slot_of(id).map(|s| &dense[s])` / `as &dyn Any`.
- `get_any_at(slot)` (D2b) — unchanged.
- `insert(id, value)`: ensure `sparse` covers `id.index()` (resize with `NONE`); if
  `slot_of(id)` → overwrite `dense[slot]`, return previous; else append (`slot =
  dense.len()`, push value + id, `sparse[i] = slot`), return `None`.
- `remove_typed(id)`: `let slot = slot_of(id)?; let value = dense.swap_remove(slot);
  dense_entities.swap_remove(slot); sparse[id.index()] = NONE; if slot <
  dense_entities.len() { sparse[dense_entities[slot].index()] = slot as u32; }
  Some(value)`.
- `entities()` → `&self.dense_entities`. `len` / `is_empty` → off `dense`.
- `as_any_mut` unchanged.

**Unit tests.** The existing `column.rs` tests carry over (update `eid` already done
in step 1); add a churn case: interleave insert/remove across several indices
(incl. a reused index/generation) and assert `get`/`contains` match a reference
`HashMap<EntityId, C>` model.

**Gate:** full suite + `it-dense-columns` (the swap_remove / fast-path / lifecycle
tests now run over the sparse-set) + the new churn unit test.

## Step 3 — Measurement + `results.md` (one commit)

Full criterion, same box. **before = D2a+D2b** (`859a99a`), **after = +D3**:

- `component_scan/two` — expect a further drop toward `single` (non-candidate
  column now hash-free); `single` ~flat (already hash-free).
- `spawn_despawn_churn`, `tracked_membership_churn` — expect the D2a regression
  repaid; compare against the **original boxed** baseline (`a694415`) to confirm
  net parity-or-better.
- `proposal_allocation_density`, `phase_step_baseline`, `conway` — guards.

Write `d3-sparse-set-index/results.md` (table + verdict on whether the storage
rewrite is now a net win across read **and** churn) and cross-link the umbrella.

**Gate:** docs/bench only; `cargo test` + the other three still green.

## Risk

- Step 1 is the subtle one: generation-bump timing, the despawn liveness guard
  (prevents double-free/aliasing), and `record_despawn_events` still running before
  reclaim (it's in the phase apply pass, before `World::despawn`). Pinned by the
  reuse/stale-id test + the full lifecycle suite.
- Step 2 is mechanical given D2a/D2b already funnel all storage access through
  `TypedColumn` / `ErasedColumn`.
- Public API delta: **none** (all changes `pub(crate)`/private).
