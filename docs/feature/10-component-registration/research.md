# Feature 10 — Research: component registration (dense `ComponentId`)

Resolves the open design questions from `description.md`. The decision (registration,
on performance grounds) is made; this is *how*. Each decision carries a `> Note:`
slot for review. Chosen for the read/query axis (bitset matching, M-scaling) +
predictability + a simpler core; the write delta over idea/3 D5 rung (a) is small.

## Goal

Every hot path keys on a dense `ComponentId` (array index) instead of `TypeId` (a
128-bit hash); multi-filter queries use bitset signatures; columns are created at
`register::<C>()` (so `ErasedComponent::spawn_empty_column` and the lazy-creation
spike both go away). **Behaviour is otherwise identical** — same stored values, same
reduced results, same lifecycle events — with exactly one new, intentional
behaviour: using an unregistered component is an error.

## The contract — what stays the same

- **Reducer / proposal / system model**: read-only systems → `Proposals`;
  `Reducer<C>` over `Changes<C>`; `DefaultStrategy`; despawn-before-reduce-before-
  spawn; LWW order. The pipeline restructure (idea/3 D5) is *subsumed* here, not
  re-litigated — semantics preserved (incl. the LWW collection-order invariant).
- **"Any `Any + Send + Sync` is a component"** stays — no `PartialEq`/`Clone`/layout
  tax. The *only* new requirement is **registration before use**.
- `EntityId` (D3 index+generation) + the sparse-set columns (D2/D3) are unchanged;
  registration adds the *type-axis* array on top (symmetric to D3's entity axis).
- `rayon`-only; no new dependency.

## Open decisions

### D1 — `ComponentId`: representation + scope

A dense per-`World` integer, assigned sequentially at `register` (0, 1, 2, …).
**`u16`** (65 535 types — ample for this framework's scale; compact for bitset
signatures) — `u32` if we want headroom; **recommend `u16`**. **Per-world** (each
`World` owns its `TypeId → ComponentId` map + `ComponentId`-indexed columns), not a
process-global registry — clean multi-world isolation, deterministic per-world
layout, no global lock. (Global lazy ids were considered for D2's boundary
resolution but rejected — see D2.)

> Note: ok

### D2 — Boundary resolution: how `C` becomes a `ComponentId` (the crux)

The hot pipeline must route by `ComponentId` (array), but the public API is generic
(`Proposal::set::<C>`, `Query::with::<C>`, `World::get::<C>`). Resolving `C →
ComponentId` needs the per-world registry. Options:

- **(a) Keep the generic API; resolve via the per-world registry (recommended).**
  `Proposal::set::<C>` still carries `TypeId::of::<C>()`; `Phase::step` resolves it
  to `ComponentId` once per proposal via the registry, then routes by `ComponentId`
  everywhere downstream. **Crucially the registry is tiny (M entries) and
  L1-resident**, so the per-proposal resolution is a cheap (~few-ns) L1 hash — versus
  today's `(TypeId, EntityId)` probes into a **T-entry, cache-missing** map. So even
  with per-proposal resolution, the expensive structure becomes a `ComponentId`
  array. Minimal API change (only `register` is new); resolution cost is ~1 % (T ×
  ~9 ns) and can be optimized later (resolve once per type per system).
- **(b) Resolve at construction.** Systems (which hold `&World`) resolve to a
  `ComponentId`/typed handle and `Proposal::set` carries it — no per-proposal hash,
  but a bigger `Proposal`/`Query` API change.
- **(c) Process-global lazy ids.** Rejected: Rust `static`s inside generic fns are
  *shared across monomorphizations* (no free per-type static), so global dense ids
  need a `Mutex<HashMap<TypeId, _>>` — a global lock, worse than (a)'s per-world
  L1 map.

**Recommend (a)** for the first cut — least API disruption, the resolution hash is
into an L1-resident registry (cheap), and the full win (array routing + bitsets)
still lands. Promote to (b) only if the resolution hash shows up in the re-measure.

> Note: ok

### D3 — `register` API + unregistered-type policy

`World::register::<C>()` / `with_component::<C>()` (builder) assigns the
`ComponentId` and **creates the column then and there** (`TypedColumn<C>::default()`
— `C` is named). Using an **unregistered** type (`set`/`get`/`with`/`spawn`) is a
**panic** with a clear message. This is the one new behaviour, and it's *what lets us
delete* `spawn_empty_column`: the pipeline never needs to mint a column without
naming `C`, because every column exists at registration. (Auto-register-on-first-use
was considered — but proposal-driven `Set` reaches the pipeline without `C` in
scope, so it would reintroduce the very hack we're removing. Explicit registration is
the predictable, hack-free choice.)

> Note: ok

### D4 — Storage + erasure simplification

- `columns: HashMap<TypeId, Box<dyn ErasedColumn>>` → **`Vec<Box<dyn ErasedColumn>>`
  indexed by `ComponentId`** (array; created at `register`). (`Vec`, not
  `Vec<Option<…>>`, since ids are dense per world and all registered up front.)
- **Delete `ErasedComponent::spawn_empty_column`** → the trait collapses to just
  `into_any`, which means `AnyComponent` reverts to plain **`Box<dyn Any + Send +
  Sync>`** and the `ErasedComponent` trait is **removed** (idea-3 D2's "value carries
  its column constructor" was a workaround for the absence of registration). Net: the
  erasure layer gets simpler.

> Note: ok

### D5 — Pipeline keyed by `ComponentId` (subsumes D5 rung (a))

`ProposalKind::Set { entity, type_id, value }` resolves to a `ComponentId` in
`Phase::step` (D2); bucketing routes **by `ComponentId` array**, not a global
`(TypeId, EntityId)` hash map — so the write-balloon fix idea/3 D5 rung (a) chased
falls out for free (type axis = array; entity axis = D3 sparse-set). The reduce/apply
read `current`, `was_present`, and insert all via `columns[cid]` (array) + the sparse
index — zero `TypeId` hashing in the loop. Grouping/LWW-order/lifecycle semantics
preserved exactly as rung (a)'s research specified.

> Note: ok

### D6 — Bitset signatures + query rewrite (the read win)

Each live entity carries a **signature**: a bitmask over `ComponentId`s, maintained
on insert (set bit) / remove (clear bit), stored in a `Vec<Signature>` indexed by
`entity.index()` (D3 dense ids). `Query::with::<C>` / `without::<C>` build a
`with_mask` / `without_mask`; a candidate matches iff `sig & with_mask == with_mask
&& sig & without_mask == 0` — **one-or-two word ops per entity, flat in M** (the
prototype's sub-ns bitset path), replacing the per-filter `TypeId`-hash-then-`contains`
that scales linearly with M today. Candidate set: keep "smallest matching column"
(now by `ComponentId`), then bitmask-filter.

- **Signature width.** First cut: a fixed `u64` (≤ 64 registered types) or `u128`
  (≤ 128), documented cap, panic on exceeding. A word-`Vec` bitset (no cap) is a
  clean follow-up. **Recommend `u64` first** (covers this framework's scale; simplest;
  the M-scaling query win holds regardless).
- Lifecycle filters (`added`/`changed`) stay event-set based (D6 below), composed
  with the signature match.

> Note: ok

### D7 — Lifecycle change-log + tracked index by `ComponentId`

`change_log.per_component: HashMap<TypeId, ComponentEvents>` → **`Vec<ComponentEvents>`
by `ComponentId`** (array). `tracked: HashSet<TypeId>` → a **`ComponentId` bitmask**
(or `Vec<bool>`). The feature-8 per-entity tracked-type index
(`HashMap<EntityId, Vec<TypeId>>`) can likely be **replaced by `signature &
tracked_mask`** — the despawn path enumerates an entity's tracked types from its
signature, no separate index. **Recommend** keying everything by `ComponentId` and
folding the tracked index into the signature (a real simplification); fall back to a
`ComponentId`-keyed index if the signature derivation proves awkward.

> Note: ok

### D8 — Interaction with D3 / parallelism

`ComponentId` (type axis, array) + `entity.index()` (entity axis, sparse-set) →
fully array-indexed routing. `parallel()` / `parallel_reduce`: the per-`ComponentId`
column is the natural disjoint parallel unit (replaces today's per-group fan-out);
confirm mode-independent results. No `Send`/`Sync` change (`ComponentId` is `Copy`).

> Note: ok

### D9 — Semantics: what changes and what doesn't

**Identical** stored values, reduced results, lifecycle events, ordering — given
registration. **One new behaviour:** unregistered-component use panics (D3). Query
*results* are identical (bitset match ≡ today's per-filter `contains`); only the
mechanism and speed differ. Iteration/apply order becomes **deterministic** (a
`ComponentId`-ordered `Vec` vs `HashMap` randomization) — an improvement, observable
only as "order is now stable," which the no-order-guarantee contract permits.

> Note: ok

### D10 — Measurement + tests

- **Re-measure** vs merged-main: `composition_scan/full` (read — should **flatten in
  M** via bitsets, the headline), `composition_step/full` + `write_path_attribution`
  (write — array routing), `component_scan`, `conway`, churn, `phase_step_baseline`,
  `proposal_allocation_density` (guards). `registration_prototype` already
  established the isolated type-axis case.
- **Tests:** registration required (panic on unregistered); two worlds have
  independent `ComponentId`s; bitset `with`/`without` combinations match the old
  results; lifecycle parity; full existing suite passes (semantics preserved). The
  `evolution-simulation` consumer migration (add `register` calls) is the acceptance
  gate, like feature 9's.

> Note:

### D11 — Sequencing (it's a big, breaking migration)

1. `ComponentId` + per-world registry + `register` API + panic-on-unregistered;
   `columns` HashMap→Vec; **delete `spawn_empty_column`**, revert `AnyComponent` to
   `Box<dyn Any>`; resolve `TypeId→ComponentId` at the pipeline boundary (D2a). This
   commit is the re-key — **behaviour-preserving** (queries still per-component, just
   `ComponentId`-routed; no bitsets yet). Full suite green.
2. **Bitset signatures + query rewrite** (the read win). Green + bitset query tests.
3. Lifecycle/tracked by `ComponentId` (+ signature-derived tracked).
4. Measurement + `results.md`; then the `evolution-simulation` migration.

Each green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo test`.

## Public API delta (breaking)

- **New:** `World::register::<C>()` / `with_component::<C>()` (required before use).
- **Behaviour:** unregistered-component use panics; iteration order becomes
  deterministic.
- **Unchanged signatures:** `Proposal::set::<C>` / `Query::with::<C>` / `World::get` /
  `Reducer<C>` / `Component` (D2a keeps the generic API; resolution is internal).
- The break is "you must register," plus the `CLAUDE.md` "no registration tax"
  pillar is retired (update the docs/positioning as part of the feature).

## What `plan.md` will contain (sketch — pending notes)

Per D11: (1) re-key to `ComponentId` + register + erasure simplification; (2) bitset
signatures + query; (3) lifecycle/tracked by id; (4) measurement + results +
consumer migration. Each one commit, green.

## D12 — Unregistered access is strict everywhere (revises the step-1 refinement)

> Decided during implementation (user direction), revising a refinement made in step 1.

Step 1 shipped a refinement of D3: **writes** panicked on an unregistered type, but
**reads** stayed lenient (`get`/`contains`/`query.with` returned absent/empty). The
user has reverted this to the originally-approved D3: **every** path that names an
unregistered component type panics — reads, checks, writes, proposals, and `track`.

Rationale (user): the set of component types is fixed at the world's build time. A
type the world was never told about is *assumed not to exist in the simulation*, so
touching it is a programming error, not a silent "absent". Strict access surfaces the
mistake at the call site instead of letting a typo'd or unregistered query quietly
return nothing.

Implementation: a single `World::require_component_id::<C>()` (panics, names `C`)
backs `get` / `contains` / `remove` / `track` / `insert` and `Query::with` /
`without`; the proposal apply path (`raw_insert_component` / `raw_remove_component`)
panics through the `TypeId` variant (`require_component_id_for`) since it cannot name
`C`. `register` itself stays idempotent and per-world. Tests: `tests/it-registration.rs`
(read/check/write/proposal/track panics + idempotency + per-world isolation) and the
two query-filter panic tests in `tests/it-query-signatures.rs`.
