# Idea 3 · D3 — Research: Sparse-set index + generational entity ids

Sub-idea of `docs/idea/3-component-storage-performance/`. Replaces the per-column
`EntityId → slot` HashMap with a hash-free sparse-set, enabled by recycling entity
ids with generations (decided). Decisions below each carry a `> Note:` slot.

## Goal

Make every component column's slot lookup O(1) and hash-free, so (a)
multi-component reads stop paying a hash on the non-candidate column and (b) the
remove path stops paying two hashes — repaying the D2a churn regression and
extending D2b's single-column read win to the multi-column case.

Success criterion: `component_scan/two` approaches `single` (both hash-free);
`spawn_despawn_churn` / `tracked_membership_churn` return to **≤ the original boxed
baseline** (regression repaid); all existing tests pass; public API unchanged.

## The contract — what stays the same

- **`EntityId` is still an opaque `Copy` token.** `Debug`/`Clone`/`Copy`/`PartialEq`/
  `Eq`/`Hash` unchanged; the inner stays a `u64`. Users cannot read or build its
  parts. No public signature changes anywhere.
- **Public API byte-for-byte.** `spawn` returns an `EntityId`; `despawn` / `exists`
  / `get` / `contains` / `query` / lifecycle reads keep their behaviour. The only
  *observable* change is the intended one: a despawned id is no longer "alive", and
  a *new* spawn may reuse a freed index (with a distinct id) — which is already the
  documented despawn semantics.
- **Lifecycle / change-log / tracked index (features 5/8)** keep their semantics;
  they remain `HashMap`-keyed by `EntityId` (now generational). No event-window
  change.
- **No new production dependency.** Sparse-set is `Vec<u32>`; free-list is `Vec<u32>`.

## Open decisions

### D1 — `EntityId` layout: packed `(index, generation)` in the existing `u64`

Keep `pub struct EntityId(pub(crate) u64)`; treat it as `index` in the low 32 bits
and `generation` in the high 32 bits, via `pub(crate)` helpers:

```rust
impl EntityId {
    pub(crate) fn new(index: u32, generation: u32) -> Self {
        EntityId(((generation as u64) << 32) | index as u64)
    }
    pub(crate) fn index(self) -> u32 { self.0 as u32 }
    pub(crate) fn generation(self) -> u32 { (self.0 >> 32) as u32 }
}
```

Packed-`u64` over a two-field struct: keeps the type 8 bytes, keeps `Hash`/`Eq` on
a single integer (cheap), and the inner stays `u64` so the change is invisible past
`pub(crate)`. Internal construction sites move to `EntityId::new(..)`
(`World::allocate_id`, the `column.rs` test helper `eid`, any test using
`EntityId(n)`).

- *Debug*: keep deriving (shows the packed integer) or impl to show `index#gen`.
  **Recommend** a small manual `Debug` (`EntityId { index, generation }`) for
  legibility — it's a closed type, no contract.

**Recommendation: packed `u64`, `pub(crate)` `new`/`index`/`generation`, manual
`Debug`.**

> Note: ok

### D2 — Id allocation, recycling, and liveness (the lifecycle change)

`World` gains:

```rust
generations: Vec<u32>,   // generations[i] = current generation for index i
free_indices: Vec<u32>,  // freed indices available for reuse (LIFO)
```

- **allocate**: `if let Some(i) = free_indices.pop() { (i, generations[i]) } else {
  let i = generations.len() as u32; generations.push(0); (i, 0) }` → insert into the
  live set, return `EntityId::new(i, gen)`.
- **despawn(id)**: on successful liveness removal, `generations[i] += 1;
  free_indices.push(i);` (bump so the next id at this index differs from the one
  just despawned).
- **liveness**: keep the existing `entities: HashSet<EntityId>`. `exists(id) =
  entities.contains(&id)`. (A stale id isn't in the set; a reused id has a new
  generation and is.) The `generations` Vec is only for *allocation* — it does not
  decide liveness, so there is no "free index but generation matches" ambiguity.

*Why keep the `entities` HashSet rather than derive liveness from `generations`?*
Deriving needs an extra "is this index currently occupied" bit anyway (a freed
index has a generation but no live holder). The existing set already answers
liveness in O(1) and keeps the change minimal; turning *it* into a bitset/sparse
form is a possible later tidy, not D3's point.

**Recommendation: free-list + `generations` Vec for allocation; liveness stays in
the `entities` set; bump generation on despawn.**

> Note: ok

### D3 — Column sparse-set structure

`TypedColumn<C>` replaces `index: HashMap<EntityId, usize>` with a sparse array
keyed by entity *index*:

```rust
struct TypedColumn<C> {
    dense: Vec<C>,                 // values, contiguous (unchanged)
    dense_entities: Vec<EntityId>, // slot → full id (was `entities`)
    sparse: Vec<u32>,              // entity index → slot, NONE = u32::MAX
}
```

- `contains(id)`: `let i = id.index() as usize; i < sparse.len() && sparse[i] !=
  NONE && dense_entities[sparse[i]] == id`. The full-id compare validates the
  generation — a **stale id is rejected** even though it shares an index.
- `get(id)` / `get_any(id)`: same lookup → `dense[slot]`.
- `get_any_at(slot)` (D2b): unchanged — positional, always a live slot.
- `insert(id, c)`: grow `sparse` to cover `id.index()` (fill with NONE); if the
  slot is valid for `id`, overwrite in place; else append (`slot = dense.len()`,
  push value + id, `sparse[i] = slot`).
- `remove(id)`: validate; `swap_remove` `dense` + `dense_entities`; `sparse[i] =
  NONE`; if an element moved into `slot`, `sparse[moved.index()] = slot`. **No
  hash** — all array indexing.
- `entities()` → `&dense_entities` (slot → id slice; backs query candidates +
  `track` backfill), unchanged.

**Recommendation: the three-vec sparse-set above; `u32::MAX` sentinel; validate via
`dense_entities[slot] == id`.**

> Note: ok

### D4 — Stale-id safety (and the id-leak interaction)

Two independent guards make a stale `EntityId` safe once indices are reused:

1. **World liveness** (`entities` set): `exists` / the schedule's
   drop-proposals-against-despawned retain reject it.
2. **Column validation** (`dense_entities[slot] == id`): even if a stale id reaches
   a column lookup, the generation mismatch yields `None` / `false`.

So a despawned id whose index has been reused does **not** read or write the new
occupant — it reads as absent. This *strengthens* the guarantee
`docs/bug/1-entitiy-id-leak/` established (which relied on never reusing ids);
generations let us reuse safely. A test pins it: spawn → despawn → spawn (reuses
index) → the old id sees `exists=false`, `get=None`, and does not alias the new
entity.

**Recommendation: rely on both guards; add the reuse/stale-id test.**

> Note: ok

### D5 — Interaction with the lifecycle change-log and tracked index

Both are keyed by `EntityId` and store/compare full ids, so generations flow
through unchanged: a recycled index produces a *new* id, hence a new key — no
collision with the old entity's events or tracked-type list. `record_despawn_events`
must run **before** the id is freed/reused (it already runs in the apply pass
before `World::despawn`'s reclaim — ordering preserved). The per-entity tracked
index `HashMap<EntityId, Vec<TypeId>>` stays a HashMap (out of scope to sparse-ify).

**Confirmed: no semantic change; keep the change-log/tracked structures as-is.**

> Note: ok

### D6 — Sparse array sizing, growth, and memory

Each column's `sparse` grows to cover the largest entity *index* inserted into it
(filled with `NONE`). Because indices are recycled, the max index is bounded by the
peak count of *concurrently live* entities — not lifetime spawns — so the arrays do
**not** leak on churn (the whole point of D2's choice). Memory cost: per column,
`sparse` is `~peak_live_index × 4 bytes`; across `M` component types that is
`O(M × peak_live)` u32s — the standard sparse-set space/time trade. For the current
consumers (hundreds of entities, few types) it is negligible; documented as the
trade for large-`M`, large-`N` worlds.

**Recommendation: grow-on-insert with `NONE` fill; document the `O(M × peak_live)`
sparse memory.**

> Note: ok

### D7 — Exhaustion / wraparound

- **Index**: `u32` → up to ~4.29 B concurrently-live entities. Far beyond any
  realistic world; if exceeded, allocation panics (documented), same spirit as a
  `Vec` capacity overflow.
- **Generation**: `u32` per index → after ~4.29 B spawn/despawn cycles *at one
  index*, the generation wraps and a very old stale id could theoretically alias.
  Document as a known limit (matches Bevy/EnTT); optionally retire an index from the
  free-list when its generation saturates (cheap insurance, can be a follow-up).

**Recommendation: `u32`/`u32`; panic on index exhaustion; document generation wrap,
retirement deferred.**

> Note: ok

### D8 — Alternatives considered (rejected)

- **Monotonic ids + sparse sized to `next_id`** — no `EntityId` change, but sparse
  arrays grow with lifetime spawns → memory leak on churn-heavy sims. Rejected (the
  reason D2 chose reuse).
- **Faster hasher (FxHash/ahash) on the existing HashMap** — non-structural, only
  shrinks the hash constant, doesn't repay the churn fix-up cost, and needs a new
  dependency (against the one-prod-dep philosophy). Rejected.
- **Archetypes** — co-locate multiple types; bigger machinery (archetype graph,
  move-on-insert), and orthogonal to killing the slot hash. Out of scope.

> Note:

### D9 — Measurement plan

Same box, full criterion. **before = D2a+D2b** (`859a99a`), **after = +D3**:

- `component_scan/two` (the multi-column read) — expect it to drop toward `single`
  (the non-candidate column's hash is gone). `single` should stay ~flat (already
  hash-free via D2b).
- `spawn_despawn_churn`, `tracked_membership_churn` (the regressed benches) —
  expect the ~11–23 % regression repaid; compare against the **original boxed**
  baseline (`a694415`) to confirm net parity-or-better.
- `proposal_allocation_density`, `phase_step_baseline`, `conway` — guards.

Record in `d3-.../results.md`; cross-link the umbrella. This is the rung that
should make the whole storage rewrite a net win across read **and** churn.

> Note:

### D10 — Test coverage

Existing suite (incl. `it-dense-columns`, lifecycle, conway) is the correctness
gate. Add:

1. **Id reuse + generation safety** (D4): spawn `a`, despawn `a`, spawn `b` (reuses
   `a`'s index, new generation); assert `a != b`, `!world.exists(a)`,
   `world.get::<C>(a) == None`, and `b`'s component is intact and not aliased by `a`.
2. **Sparse-set under churn**: interleave spawn/despawn/insert/remove across several
   indices; assert `get`/`contains`/query results match a reference `HashMap` model.
3. **`free_indices` LIFO reuse** doesn't corrupt other columns (an index reused for
   an entity *without* component `C` leaves `C`'s column unaffected).
4. Generational `EntityId` round-trips through the change-log / tracked reads
   (lifecycle events still correct after a reuse).

> Note:

### D11 — Sequencing / risk

Biggest blast radius in the ladder. Phase into green commits:

1. **`EntityId` (index, generation) + allocation/recycle** in `entity.rs` +
   `world.rs` (free-list, `generations`, despawn bump), liveness still via the
   `entities` set. Existing tests + the reuse/stale test green. *(Storage still
   HashMap-indexed at this point — this commit is purely the id lifecycle.)*
2. **Column sparse-set**: swap `TypedColumn`'s `index` HashMap for `sparse: Vec<u32>`
   (+ `dense_entities`); port `get`/`contains`/`insert`/`remove`/`entities`. Existing
   suite + sparse-set tests green.
3. **Measurement + `results.md`** + umbrella cross-link.

Each green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo test`.

**Risk notes:** the id-lifecycle commit is the subtle one (generation bump timing,
`record_despawn_events` before reclaim, the schedule's despawn retain). The
sparse-set commit is mechanical given D2a/D2b already isolated storage access. Both
are `pub(crate)`/private — no public API delta.

> Note:

## Public API delta

**None.** `EntityId` stays an opaque `u64`-backed `Copy` token; `generations` /
`free_indices` are private `World` fields; `sparse` / `dense_entities` are private
to `TypedColumn`. The only behavioural change is the intended id recycling, within
the existing despawn contract.

## What `plan.md` will contain (sketch — pending notes)

1. `EntityId::new`/`index`/`generation` + `World` free-list/`generations` +
   despawn bump + `allocate_id` reuse; update internal construction sites + test
   helpers; reuse/stale-id test. One commit.
2. `TypedColumn` sparse-set (`sparse` + `dense_entities`, hash-free
   get/contains/insert/remove); sparse-set churn test. One commit.
3. Measurement + `results.md` + umbrella cross-link. One commit.
