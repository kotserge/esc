# Feature 10 — Plan: component registration (dense `ComponentId`)

From the approved `research.md` (all decisions `ok`). Four commits per D11, each
green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo test`. Breaking;
behaviour-preserving except **panic-on-unregistered** + **deterministic order**.

## Scope reality to acknowledge first

D3's "registration is required, panic on unregistered" + D4's "delete
`spawn_empty_column`" together mean **every in-crate site that uses a component must
now `register` it first** — all integration tests, every bench, the **doctests**
(in `world.rs` etc.), and `examples/write_path_attribution.rs`. That mechanical
migration is the *bulk* of step 1's diff (the engine change itself is contained).
This is the accepted cost of the break. (If the churn proves unpalatable, the
fallback — *not* chosen — is auto-register on the `C`-aware `World::insert`/`spawn`
paths, which keeps a bundle-side column constructor; it softens migration but
retains a mini-`spawn_empty_column`. Flagging only; the plan follows the decided
mandatory-registration design.)

## Step 1 — `ComponentId` re-key + `register` + erasure simplification (one commit)

The engine change, behaviour-preserving (no bitsets yet — queries still per-column,
just `ComponentId`-routed).

- **`ComponentId(u16)`** (`pub(crate)`, in `component.rs`); `Copy`/`Eq`/`Hash`.
- **`World`**: `columns: HashMap<TypeId, Box<dyn ErasedColumn>>` → `registry:
  HashMap<TypeId, ComponentId>` + `columns: Vec<Box<dyn ErasedColumn>>` (indexed by
  id). New `register::<C>()` (idempotent: assign `columns.len()` as the id, push
  `Box::new(TypedColumn::<C>::default())`, return the id) + `with_component::<C>()`
  builder + a `pub(crate)` resolver `component_id(TypeId) -> Option<ComponentId>` and
  a panic-on-miss helper (clear "register `C` before use" message).
- **Accessors by id**: `get`/`insert`/`remove`/`contains`/`track::<C>` resolve `C`→id
  (panic if unregistered) → `columns[id]`. `despawn` iterates `columns` (the `Vec`)
  and **drops the `retain(!is_empty)`** — columns are permanent now (created at
  `register`, never dropped); the dense-columns "respawn" test still holds (it checks
  query results, not column existence). `column(...)` accessor + the `raw_*` helpers
  take/resolve a `ComponentId`.
- **Erasure simplification**: delete `ErasedComponent::spawn_empty_column`; with only
  `into_any` left, **remove the `ErasedComponent` trait** and revert `AnyComponent`
  to `Box<dyn Any + Send + Sync>`; `TypedColumn::insert_erased` downcasts the
  `Box<dyn Any>` directly; `ComponentBundle::with` / `Proposal::set` keep `Box::new`.
  `raw_insert_component` resolves the id and writes `columns[id]` (the column already
  exists — no creation; unregistered → panic).
- **Pipeline**: `Phase::step` resolves each proposal's `TypeId`→`ComponentId` (via
  the world registry, D2a) and keys `by_component` by `(ComponentId, EntityId)`;
  reduce/apply/`was_present` go through `columns[id]` (array) + the sparse index.
- **Migrate all in-crate call sites** to `register` (the scope reality above):
  `tests/it-*`, `benches/*`, the doctests, `examples/write_path_attribution.rs`.
- **Tests**: unregistered `get`/`set`/`spawn`/`with` panics (clear message); two
  worlds assign independent `ComponentId`s; the full existing suite passes once
  migrated (semantics preserved).

**Gate:** all four checks green.

## Step 2 — Bitset signatures + query rewrite (one commit)

- **Signature** = a `u64` bitmask over `ComponentId`s (≤ 64 registered types;
  documented cap, panic on the 65th `register`). `World` keeps `signatures:
  Vec<u64>` indexed by `entity.index()`, set/cleared on insert/remove/despawn (and
  sized with the entity index space).
- **`Query`**: `with::<C>`/`without::<C>` fold into a `with_mask`/`without_mask`
  (resolving each `C`→id once). `QueryIter` matches a candidate by `sig & with_mask
  == with_mask && sig & without_mask == 0` — flat in M — keeping the "smallest
  matching column" candidate pick (by `ComponentId`) then bitmask-filter. Lifecycle
  filters (`added`/`changed`) compose on top, unchanged.
- **Tests**: `with`/`without` combinations (incl. multi-`with`, mixed) return the
  same entity sets as before; the ≤64-types cap panics cleanly on the 65th register.

**Gate:** green + the bitset query tests.

## Step 3 — Lifecycle / tracked index by `ComponentId` (one commit)

- `change_log.per_component: HashMap<TypeId, ComponentEvents>` → `Vec<ComponentEvents>`
  indexed by `ComponentId`. `tracked: HashSet<TypeId>` → a `u64` `tracked_mask`.
- **Fold the feature-8 per-entity tracked index** (`HashMap<EntityId, Vec<TypeId>>`)
  into `signature & tracked_mask`: the despawn path enumerates an entity's tracked
  components from its signature ∩ the tracked mask — dropping a whole `HashMap`
  (fall back to a `ComponentId`-keyed index only if the derivation proves awkward).
- **Tests**: lifecycle parity — `added`/`changed`/`removed`/`spawned`/`despawned`
  identical under a churny step (the existing `it-lifecycle*` + tracked tests, plus
  the dense-columns lifecycle test, are the guard).

**Gate:** green.

## Step 4 — Measurement + results + consumer migration + docs (one commit, then a follow-up in the consumer repo)

- **Re-measure** vs merged-main: `composition_scan/full` (the headline — should
  **flatten in M** via bitsets), `composition_step/full` + `write_path_attribution`,
  `component_scan`, `conway`, churn, `phase_step_baseline`,
  `proposal_allocation_density`. Write `results.md`; cross-link the feature.
- **Retire the pillar in `CLAUDE.md`**: replace "any `Any + Send + Sync` is a
  component, no registration tax" with the registration model + the rationale.
- **`evolution-simulation` migration** (separate repo, the acceptance gate, like
  feature 9): add `register`/`with_component` calls for its component types; confirm
  it builds + runs unchanged.

**Gate:** docs/bench for the crate commit; the consumer migration is the
acceptance proof.

## Risk

- **Step 1's call-site migration is the dominant effort** (every test/bench/doctest/
  example registers) — mechanical but wide; the engine re-key itself is contained.
- **Behaviour preserved** (semantics): same stored values, reduced results,
  lifecycle events; only the panic-on-unregistered + now-deterministic order are
  new. The LWW collection-order invariant from the D5 research carries through the
  `by_component` re-key.
- **The ≤64-types cap** (step 2) is a documented limit; a word-`Vec` bitset lifts it
  later if a consumer needs it.

## Public API delta (breaking)

New `World::register::<C>()` / `with_component::<C>()`; unregistered use panics;
iteration order deterministic. `Proposal::set::<C>` / `Query::with::<C>` /
`World::get` / `Reducer<C>` / `Component` signatures **unchanged** (resolution is
internal). The `CLAUDE.md` no-registration pillar is retired.

## Step 2a — Strict unregistered access (follow-up to step 2, one commit)

Reverts step 1's lenient-reads refinement to the approved D3 (see research D12):
unregistered-component access panics on **every** path, not just writes.

- `World::require_component_id::<C>()` promoted to `pub(crate)` with a read/write-agnostic
  message ("used before `World::register::<C>()`"); it now backs `get` / `contains` /
  `remove` / `track` / `insert`.
- `Query::with` / `without` resolve `C`→id eagerly (panic on unregistered) and build the
  `with_mask` / `without_mask` as filters are added — the `into_iter` `impossible`/lenient
  branch is gone.
- `raw_remove_component` made strict (symmetric with `raw_insert_component`), so a
  `Remove` proposal for an unregistered type panics at apply like `Set` / `Spawn` already did.
- Docs: `register` / `get` / `contains` / `remove` / `track` doc-comments updated from
  "lenient / returns None" to "panics if unregistered".
- Tests: `tests/it-registration.rs` (new) covers reads/checks/writes/proposals/track +
  idempotency + per-world isolation; the two `unregistered_*` query tests in
  `tests/it-query-signatures.rs` flip from "matches nothing / no-op" to `#[should_panic]`.

**Gate:** all four checks green.
