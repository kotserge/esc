# Feature 10 — Component registration (dense `ComponentId`)

Consumers **register** the component types a world may hold up front, so each type
gets a dense `ComponentId` (a small integer) instead of being keyed by `TypeId` (a
128-bit hash). This is a deliberate, **breaking** identity change: it trades the
framework's "any `Any + Send + Sync` is a component, no registration tax" pillar
(CLAUDE.md) for performance + predictability + a simpler core.

**Chosen on performance grounds** (see *Decision* below) after the four-axis
analysis and the prototype measurement here: registration's decisive win is the
**read/query axis** (M-scaling bitset matching), plus flat steady-state and an
archetype on-ramp, whereas the incremental alternative (idea/3 D5 rung (a)) only
addresses the write balloon and leaves queries untouched.

## What it is

Registration assigns each component type a dense **`ComponentId`** (a `u16`/`u32`,
`0..C`) instead of leaning on `TypeId` (a 128-bit hash):

- `columns: HashMap<TypeId, Box<dyn ErasedColumn>>` → **`Vec<Box<dyn ErasedColumn>>`
  indexed by `ComponentId`** (array, no hash). Columns are created at
  `register::<C>()` — *where `C` is named* — not lazily on first insert.
- `TypeId → ComponentId` is one small map consulted **at the API boundary** (when a
  generic call like `world.get::<C>()` / `Proposal::set::<C>()` resolves `C`),
  **once per type-operation** — never per entity in a hot loop.
- An entity's component set becomes a **`C`-bit signature**, so `with`/`without`
  queries are bitmask intersections.

This is the **type-axis analog of D3**: D3 made `entity → slot` an array index
(sparse-set); registration makes `type → column` an array index. Together a write
routes as `columns[component_id].sparse[entity.index()]` — two array indexes, zero
hashes.

## Prototype findings

`examples/registration_prototype.rs` (a standalone model, **not** the framework —
release; isolates the type axis, everything else identical). `x` = hashed ÷ indexed.

| N | M | write hash (ns/set) | write idx | query hash (ns/ent) | query bitset |
|---|---|---|---|---|---|
| 10 000 | 1 | 10 | 1 | 9 | ~0 |
| 10 000 | 4 | 9 | 1 | 35 | ~0 |
| 10 000 | 16 | 9 | 1 | 143 | ~0 |
| 100 000 | 16 | 10 | 1 | 140 | ~0 |

- **Write type-axis routing — modest in practice.** Hashing a `TypeId` to find a
  column costs ~9 ns vs ~1 ns for an array index (~10× on the *routing alone*). But
  ~8 ns absolute, and the prototype's writes are sequential/cache-cheap; in the real
  pipeline the cache-missing dense write (100s of ns) dwarfs it, so this is an
  **upper bound** — registration's write-path speedup is small, and idea/3 D5
  rung (a) already targets the dominant write cost (the `by_component` cache balloon)
  without registration.
- **Query multi-filter matching — dramatic, and grows with M.** Per-filter `TypeId`
  hashing scales **linearly** (9 → 35 → 140 ns/entity at M = 1/4/16), while a bitset
  signature is **sub-nanosecond and flat** in M (one `AND`, regardless of filter
  count). At M = 16 that is ~2 orders of magnitude, and the gap widens with M. This
  is the axis idea/3 left untouched (`composition_scan/full` scaled with M for
  exactly this reason) — **registration's strongest perf case is reads/queries.**

## The four axes

**Performance.** Eliminates *all* `TypeId` hashing on hot paths (column lookup in
`get`/`contains`/`insert`, the `by_component` key, `was_present`, the reducer
`current` fetch, every query filter). The write-routing win is modest (above); the
**query win is large and M-scaling** via bitsets; and it is the foundation for
archetype-grade multi-component iteration. It does **not** address the memory-
bandwidth floor or the per-`Set` proposal box (that is rung (c), typed channels).

**Predictability.** The biggest qualitative gain, especially for real-time loops:
- **No lazy column creation / rehash spikes.** Today the first `Set` of a never-seen
  type allocates a column and may grow/rehash `columns` — a mid-step latency spike.
  Registration front-loads all column creation → **every step has identical
  structure, flat per-step cost.**
- **Deterministic layout + order.** `TypeId` is an opaque hash and `HashMap`
  iteration is per-process-randomized, so today's apply/iteration order is
  nondeterministic across runs (results are fine — reducers are commutative — but
  ordering isn't reproducible). A declared `ComponentId` order gives deterministic
  candidate selection, apply, and iteration → reproducible runs (debugging, golden
  tests, lockstep).
- **Bounded, known schema** sized exactly (no regrow); unregistered-type use can be
  a loud boundary error instead of a silent new column.

**Overhead in a running system.** Lower, flat steady-state (array lookups, no
rehash, no lazy creation); one-time registration cost; predictable memory
(per-component arrays + `C`-bit signatures sized to a known `C`); the `TypeId →
ComponentId` translation is once-per-type-operation at the boundary, amortized to
nothing in per-entity loops.

**Implementation — it *simplifies* the core.** Counter-intuitively, registration
removes machinery:
- **Drops `ErasedComponent::spawn_empty_column` entirely.** That whole mechanism (a
  value carrying "how to build my column") exists *only* because, with no
  registration, the apply path must mint a `TypedColumn<C>` without naming `C`. With
  registration, `register::<C>()` builds it directly. The idea/3 D2 erasure trick
  was a workaround for the *absence* of registration.
- `columns` HashMap → `Vec`; lazy creation → gone; D5 rung (a)'s per-type bucketing
  → an array index by `ComponentId`.

## What you give up

- **The "no registration tax" pillar** — a stated distinguishing feature. This
  trades minimal-surface flexibility for performance + predictability; it's an
  identity shift, not just a perf tweak.
- **Breaking API** + a boundary-design question: `Proposal::set(e, c)` must resolve
  `ComponentId` (systems have `&World`, so it's reachable, but proposal construction
  changes).
- A **bigger** change than rung (a): touches every `TypeId` site, not just writes.

## Relationship to idea/3

- **Subsumes D5 rung (a)'s type axis** (which is hash-avoidance machinery for the
  *absence* of registration): with `ComponentId` the type axis is just an array
  index. So this is a **fork**, not an add-on.
- **Symmetric to D3** (entity-axis sparse-set) — together: hash-free write routing.
- **Foundation for rung (c)** (typed/archetype) — bitset signatures are the enabler.
- **Simplifies D2's erasure** (removes `spawn_empty_column`).

## Decision (made)

**Registration, on performance grounds.** The fork was between this and the
non-breaking incremental fix (idea/3 D5 rung (a), which routes writes per-type to
escape the `by_component` cache balloon). The prototype + analysis settled it:

- On **writes** the two are close — both kill the balloon; registration's extra
  type-axis win is ~8 ns/set, dwarfed by the cache-missing dense write.
- On **reads / multi-filter queries** — the axis rung (a) leaves untouched, and the
  axis most ECS/sim workloads are bound by — registration is **decisively** ahead:
  bitset matching is flat in M (sub-ns) vs per-filter `TypeId` hashing that scales
  linearly (9 / 35 / 140 ns/entity at M = 1/4/16, per the prototype).
- It also has the **higher ceiling** (the only on-ramp to archetypes) and a
  **simpler core** (drops `spawn_empty_column`).

So the incremental rung (a) (`docs/idea/3-component-storage-performance/`
`d5-write-pipeline-at-scale/`) is the **considered alternative, not taken** — kept
as a record. Its write-path cache fix would only be revisited if we ever wanted the
write win *without* the breaking change.

## Promotion

Promoted from `idea/4-component-registration/` because the performance comparison
above made registration the chosen direction (not a speculative shelf item). The
*What it is* / four-axis analysis / prototype findings above are the justification;
the open design questions below are resolved in `research.md`, with steps in
`plan.md`. Success criterion: hot paths key on `ComponentId` (array, no `TypeId`
hash), multi-filter queries use bitset signatures, the `spawn_empty_column` erasure
hack is gone, and the `composition_scan/full` (read) curve flattens in M — all
re-measured against the merged-main baseline.

## Open design questions (a promotion would resolve)

- **`ComponentId` resolution at the boundary.** A per-`World` `TypeId → ComponentId`
  map (one hash per type-operation); how `Proposal::set` / `Query::with` reach it.
- **Registration ergonomics.** `World::new().register::<C>()…` vs a schema builder;
  ordering/stability of `ComponentId`s; multiple worlds (per-world ids, not global).
- **Unregistered-type policy.** Panic at the boundary vs auto-register-on-first-use
  (keeps some ergonomics but reintroduces lazy creation).
- **Bitset query scope.** Signatures + `with`/`without` as masks; interaction with
  the lifecycle filters (`added`/`changed`) and the per-entity tracked index.
- **Migration.** Every `TypeId` site → `ComponentId`; the boundary translation; what
  the public `Proposal`/`Query`/`World` API looks like after.

See also: `examples/registration_prototype.rs` (these findings),
`docs/idea/3-component-storage-performance/` (D3 entity-axis symmetry, D5 rung (a)
the alternative, D2 `spawn_empty_column` this removes), `benches/composition_scan.rs`
/ `composition_step.rs` (the M-scaling this addresses).
