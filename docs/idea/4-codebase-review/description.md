# Idea 4 — Codebase review findings (2026-06-10)

> **Status: resolved in bulk (2026-06-10).** A point-in-time, full read of `src/` on
> `main` (`59f1048`), categorized: bugs, logical/contract inconsistencies, performance,
> code quality, API/DX. The four findings in **Bugs** were each confirmed with a minimal
> repro test (sketches inline) before being written down. **Most findings have since
> been fixed in a single implementation pass — see [`fixes.md`](fixes.md)** for what
> changed, the post-fix measurements, and what was deliberately left open (L1 — user
> decision; P3/P4/Q1 — promotable follow-ups). The text below is the original log,
> unmodified except for the measurement annotations added during the drill-down.

## Scope and method

Every file under `src/` was read in full (`world.rs`, `phase.rs`, `column.rs`,
`query.rs`, `erased.rs`, `change_log.rs`, `schedule.rs`, `report.rs`, plus the small
ones). Existing known-knowns were checked first so this log doesn't re-report them:
the storage/boxing ladder and its residual per-`Set` box floor are
`docs/idea/3-component-storage-performance/` (D0–D4 landed, D5 fixed by
`docs/migration/2-write-pipeline-bucketing/`); generation wrap-around is documented at
the despawn site. Findings below are new.

---

## 1. Bugs (each confirmed by repro)

### B1 — `added`/`changed` disjointness is violated across phases within one tick

`ComponentEvents` documents (`change_log.rs:15-18`) — and `Query::added` /
`Query::changed` (`query.rs:74-98`) and CLAUDE.md repeat — that `added` and `changed`
are disjoint by construction. The construction only holds *within one phase*:
`record_set_event_by_id` (`world.rs:554-569`) picks the set purely from pre-apply
presence. If phase A adds component `C` to an entity (→ `added`) and phase B sets it
again in the same tick (now present → `changed`), the entity ends the tick in **both**
pending sets, and after the flush in both published sets.

Repro (confirmed): world with tracked `Pos`, entity without `Pos`, two phases each
running a `Proposal::set(e, …)` system; after one `schedule.step`, both
`query().pending().added::<Pos>()` and `query().pending().changed::<Pos>()` match `e`.

Suggested fix: in `record_set_event_by_id`, when `was_present`, only insert into
`changed` if the entity is not already in this tick's `added` ("born this tick and then
modified" is still just *added* for the tick window). The sibling case — `removed` in
phase A then re-`Set` in phase B leaves the entity in both `removed` and `added` — needs
an explicit semantic decision at the same time (arguably correct as-is, but undocumented).

### B2 — Despawn proposals targeting non-live entities record phantom lifecycle events

`Phase::step` records despawn events for **every** proposed despawn target before
checking liveness (`phase.rs:356-361`): `record_despawn_events` runs unconditionally,
then `World::despawn` silently no-ops for non-live ids. Consequences:

- A `Despawn` proposal naming an already-dead id inserts that id into
  `pending.despawned` — consumers of `world.despawned()` see an entity "despawned" in a
  tick where it was never alive. Confirmed by repro (despawn an entity during setup,
  then have a system propose `Proposal::despawn(e)`; `pending().despawned()` yields `e`).
- Worse with index recycling: `record_despawn_events` (`world.rs:538-548`) reads
  `signature(entity)` by **index only** (no generation check), so a stale id whose index
  was recycled reads the *new occupant's* signature and records phantom per-component
  `removed` events (under the stale id) for whatever tracked components the new occupant
  happens to have.

Suggested fix: gate the event recording on `world.exists(entity)` (one pass over
`despawns` filtering to live ids, used for both the events and the despawn loop). Fixes
L2 (report over-count) for free.

### B3 — Parallel phase: a missing-resource panic during take loses other systems' resources

`run_systems_parallel` (`phase.rs:583-589`) takes every mut system's resources up front
via `map(...).collect()`. If the take for system *k* panics (the documented
"declared `&mut R` but no such resource" panic, `erased.rs:184-193`), the partially
built `slots` vec is dropped during unwind and systems `1..k`'s already-taken resources
are **dropped, not put back** — directly violating the consistency invariant documented
on `Phase::step` (`phase.rs:244-249`: "every resource on the world at entry is on the
world at exit"). The serial path is safe (take/run/put-back per system); only the
parallel path loses state.

Repro (confirmed): `Phase::new("p").parallel()` with two mut systems, resource `B`
absent; after catching the panic, `world.resource::<A>()` is `None`.

Suggested fix: pre-validate that every declared resource is present before taking any
(cheap: the phase already owns `mut_resources`), or take into a guard structure whose
`Drop` puts back on unwind.

### B4 — `World::insert` with a stale `EntityId` corrupts the recycled index's occupant

`World::insert` (`world.rs:435-440`) has no liveness check. With a stale id whose index
was recycled: `TypedColumn::insert` (`column.rs:117-129`) correctly rejects the stale id
in `slot_of` (generation mismatch) — and then takes the *fresh-insert* path, appending a
dense entry keyed by the **stale** id and overwriting `sparse[index]`, which clobbers
the live occupant's slot mapping. Effects: the live entity's component becomes
unreachable (orphaned dense entry — `len()` inflated forever), the stale id resolves in
`get`/queries (phantom entity: it sits in the column's `entities()` and passes the
signature test because `signatures[index]` belongs to the live occupant), and
`set_signature_bit` poisons the shared signature slot.

Repro (confirmed): spawn `e0` with `Pos`, despawn, spawn `e1` with `Pos` (index reuse),
then `world.insert(e0, Pos(99))` → `world.get::<Pos>(e1)` returns `None`.

The proposal pipeline is guarded (the add path checks `world.exists`, `phase.rs:418`);
only the direct public `World::insert` is exposed. Suggested fix: panic on
`!self.exists(entity)` in `insert` — consistent with the framework's existing
panic-on-misuse stance (unregistered types, untracked reads). `remove`/`get` are safe
(generation-validated lookups fail closed).

---

## 2. Logical / contract inconsistencies

### L1 — `LastWriteWins` is order-defined inside an "unordered" contract

`Proposals` (`proposal.rs:43-49`), `Changes` (`component.rs:72-78`), and `Reducer`
(`reducer.rs:10-17`) all state there is **no** ordering guarantee and reducers **must**
be commutative. Yet the built-in `DefaultStrategy::LastWriteWins` (`phase.rs:36-54`,
via `ErasedChanges::into_last`) is defined by order ("the last `Set` change in system
order") — and the canonical Conway test's `last_write_wins` reducer relies on order over
an explicitly unordered `Changes`. The framework's own default violates the framework's
own rule.

In reality the implementation *is* deterministic: batches are collected in system
registration order even under `.parallel()` (rayon's indexed `par_iter().collect()`
preserves order, `phase.rs:593-605`), and pushes within a batch keep their order, which
`ErasedChanges` preserves. So the contract under-promises while the only built-in
strategy quietly depends on the stronger, unwritten guarantee.

Resolution is a decision, not a fix: either (a) document the actual guarantee
(registration order between systems × push order within a system) and let LWW and
order-aware reducers be legitimate, or (b) keep "unordered" as the contract and replace
LWW with something well-defined under it (priority value, explicit tie-break). (a) costs
nothing today but constrains future scheduling freedom (e.g. proposal streaming).

### L2 — `PhaseReport::despawns` counts proposals, not despawns

Doc says "Distinct entities despawned by `Despawn` proposals this phase"
(`report.rs:74-77`); the count is `despawns.len()` — the proposal target set, including
non-live ids whose despawn was a no-op (`phase.rs:489`). Falls out of the B2 fix.

### L3 — The missing-reducer panic's half-applied state is cheaply avoidable

`Phase::step` documents that the no-reducer panic "may leave component state
half-applied — a known limitation" (`phase.rs:247-249`). But by the time reduction
runs, the buckets already know every targeted `ComponentId`; validating reducer/default
coverage *before* the despawn pass (≤ 64 array reads) would make this panic
mutation-free and delete the caveat. Worth promoting from "known limitation" to a small
fix.

### L4 — Reducers for unregistered component types are silently ignored

`reducer_by_id` is built by `component_id` lookup and silently skips reducers whose
type the world never registered (`phase.rs:365-371`). A typo'd or forgotten
registration degrades to the default strategy — or to the missing-reducer panic, whose
message then points at the wrong cause. Suggest panicking (or at minimum
`debug_assert!`) when a phase carries a reducer for a type the world doesn't know,
matching the spirit of "unregistered ⇒ programming error".

---

## 3. Performance

> **Measured (2026-06-10):** every finding in this section has been quantified with a
> dep-free attribution harness (`examples/perf_drilldown.rs`), and two criterion
> guards were added (`benches/event_query_scan.rs`, `benches/sparse_phase_step.rs`).
> Full tables, three additional findings (P7–P9), and one cleared suspect are in
> [`performance-drilldown.md`](performance-drilldown.md); headline numbers inline below.

### P1 — Event-filtered queries scan the wrong candidate set

Candidate selection (`query.rs:159-177`) only considers `with` columns (or all live
entities); `added`/`changed` filters merely *test* each candidate against the event
sets. `world.query().added::<C>()` with no `with` filter therefore walks **every live
entity** and hash-probes the event set per entity — while the event set itself is
usually a handful of ids. Candidate selection should pick the smallest of
{`with` columns, event-filter sets}; for typical "react to what changed" systems this
turns O(N) into O(events).

**Measured:** with K=16 events, the bare `added` query costs 146 µs at N=10k and
**18.8 ms at N=1M** (linear, ~15–19 ns/entity); the column-narrowed equivalent is a
flat ~360–660 ns — a ~28,000× gap at 1M. Guard: `benches/event_query_scan.rs`.

### P2 — Per-step scratch is allocated and zeroed at O(largest column)

`Phase::step` allocates `seen` and `group_at` as `vec![0u32; max_column]` on **every
step with at least one system entry — even a step that collects zero proposals**
(`phase.rs:381-385`; the original code-reading claim of "any `Set`/`Remove`" was too
generous — measurement showed the no-proposal step pays it too). The epoch trick makes
*clearing between buckets* O(touched), but the allocation+zero is O(max column len)
regardless of proposal count. Residual on top of migration/2 (which removed the
`by_component` map). Fix needs a home for persistent scratch — `step` takes `&self`,
so the world (or a `pub(crate)` scratch on `World`) is the natural owner; the epoch
stamp already makes reuse correct across steps.

**Measured:** a one-system **no-op** phase costs 0.75 µs / 80 KB per step at N=10k and
**99.8 µs / 8 MB per step at N=1M** — `bytes ≈ 2 × 4 B × N` exactly, scratch is the
whole cost. Guard: `benches/sparse_phase_step.rs`.

### P3 — `entities: HashSet<EntityId>` does work the generations table almost already does

Liveness is a SipHash set (`world.rs:36`): `exists()` hashes per add-path change
(`phase.rs:418`), spawn/despawn hash per op, and `Candidates::All` iterates a `HashSet`
through a boxed iterator (`query.rs:160`) in nondeterministic order. The
`generations`/`free_indices` tables nearly encode liveness already; an alive flag per
index (bit vec, or a liveness bit folded into the generation) gives O(1) array `exists`,
removes the hashing, and makes no-`with` query iteration deterministic — which matters
for reproducible simulations (replays, divergence hunting) independent of speed.

### P4 — Component access off the candidate fast path hashes the registry per call

`EntityView::get` for a non-candidate type goes through `World::get` →
`require_component_id` → `HashMap<TypeId, ComponentId>` lookup **per entity per
access** (`world.rs:460-465`). This is the remaining hash in the two-component scan
(idea-3 D2b left it). A typed query surface that resolves `ComponentId`s once per query
(at `with::<C>()` time, where the id is already computed and then dropped) would remove
it without touching storage.

**Measured:** 7.1 ns/access on the candidate dense path vs 23.7–24.1 ns/access for the
non-candidate type (3.4×), flat in N.

### P5 — `EntityView::contains` ignores both the hint and the signature

`contains` (`query.rs:340-342`) does registry hash + sparse probe; the entity's
signature is one array read and the mask is known at `with` time. Same resolution-
caching as P4 covers it.

### P6 — Per-step allocations in the lock/instrumentation paths

`lock_resources` clones the `HashSet` and allocates the phase-name `String` on every
step of every mut phase (`world.rs:308-313`); the instrumented `Schedule::step`
allocates a `String` per phase per step (`schedule.rs:118`). Both are
small-but-every-tick; `Arc<str>` names and a borrowed or `Arc`'d lock set would zero
them. Only worth bundling with other work. **Measured:** read-only phase 52 ns /
1 alloc per step; mut phase 114 ns / 5 allocs — negligible, confirmed minor.

### P7 — The phase resource lock doubles `resource()` reads for every other system

(Found by the drill-down, not the original read.) While any mut system's lock is
active, `assert_unlocked` (`world.rs:319-331`) probes the locked-type `HashSet` on
**every** `World::resource` call by every system in the phase — including readers of
*unrelated* resources. **Measured:** 10.3 ns/read unlocked → 19.7 ns/read inside a
mut phase. A per-entity resource read in a mut phase pays 2×. Fix shape: store the
common 1-resource lock as an inline `TypeId` compare instead of a `HashSet` probe.

### P8 — Lifecycle tracking adds ~40% to the write path

**Measured:** 100k `Set`s/step on one component: 67.7 ns/set untracked → 94.8 ns/set
tracked (allocs flat at 1.00/set) — the per-event `HashSet<EntityId>` insert in the
apply pass (`world.rs:554-569`). Not a bug; worth documenting as consumer guidance
("track only what you read") and, if it ever matters, a cheaper event-set
representation (Vec + dedup-on-publish, or per-column epoch stamps).

### P9 — Any tracked type costs +1 allocation on every spawn proposal

The apply pass collects each spawn bundle's `TypeId`s into a fresh `Vec` whenever
`tracked_mask != 0` (`phase.rs:492-498`) — even when none of the bundle's types is
tracked. **Measured:** 10k spawns/step of an untracked-only bundle: 131.7 ns / 2.00
allocs per spawn with nothing tracked → 161.8 ns / 3.00 allocs with one unrelated
type tracked. Fix shape: test the bundle's parts against `tracked_mask` before
collecting (or pass the parts slice through without a collect).

### Cleared suspect — reduce-group contention

16 systems writing the same 1k `(component, entity)` pairs (the `ErasedChanges`
spill path) costs **less** per set than the uncontended baseline (50.0 vs 73.9
ns/set; spill adds 0.25 allocs/set) — grouping amortizes. Recorded so the suspect
isn't re-chased.

---

## 4. Code quality / smells

### Q1 — `Phase::step` is a ~235-line monolith

Six distinct stages (collect → bucket → despawn → group → reduce → apply/spawn) live in
one body with stage boundaries marked by comments (`phase.rs:270-504`). Extracting
stage helpers would shrink the surface each fix touches — B2 and L3 above each land
inside what would be one small function.

### Q2 — Doc drift (four spots)

- `column.rs:60-62`: `ErasedColumn::entities` doc mentions "the `World::track::<C>`
  backfill" — track has had no backfill since the signature-derived approach
  (`world.rs:255-258` explains why).
- `proposal.rs:137`: `ProposalKind` is "matched only by the `Schedule`" — it's matched
  by `Phase`.
- `docs/idea/3-component-storage-performance/description.md` Status block still says the
  D2/D3 storage work is "**Not yet merged to `main`**" — it is on `main`.
- The same doc's D5 section describes the `by_component` map as current; migration/2
  replaced it. A one-line pointer to `docs/migration/2-write-pipeline-bucketing/` would
  stop future readers re-diagnosing a fixed problem.

### Q3 — Dead trait method

`ErasedColumn::is_empty` is `#[allow(dead_code)]` (`column.rs:70-71`). The inherent
`TypedColumn` paths don't need it and only tests call the inherent form; the trait
method can go.

### Q4 — `Proposals` / `Changes<C>` are twin bag implementations

Structurally identical unordered-bag newtypes (`proposal.rs:71-135`,
`component.rs:79-143`). Deliberate shape-as-contract duplication, but a small macro
would keep the two surfaces from drifting (e.g. one gaining a method the other lacks).

### Q5 — Duplicate phase names shadow silently

Nothing rejects two phases with the same name; `StepReport::phase(name)` returns the
first match (`report.rs:148-150`), silently hiding the second's report (and the
resource-lock panic message becomes ambiguous). Either reject duplicates in
`Schedule::with_phase` or document first-wins.

### Q6 — The clippy gate is broken on unmodified `main` by toolchain drift

(Found while running the gates for the drill-down, not by code reading.)
`cargo clippy --all-targets -- -D warnings` fails on clean `main`: clippy 1.95's
`doc_lazy_continuation` fires on `README.md` line 4 (the "misspelled & won't fix"
quote continuation), which `lib.rs` includes via `#![doc = include_str!]`. One-line
fix (add the `>` marker, escape it, or a crate-root `allow`); until then the
documented gate needs `-A clippy::doc_lazy_continuation` to be usable.

---

## 5. API / DX observations

### A1 — Panics print opaque `TypeId`s where a name was available

`require_component_id_for` (`world.rs:183-190`) and the missing-reducer panic
(`phase.rs:544-548`) print `TypeId(0x…)`. `Proposal::set`/`remove` execute in a context
where `C` is known — carrying `std::any::type_name::<C>()` (a `&'static str`, zero
cost) alongside the `TypeId` would make both messages name the actual type.

### A2 — `DefaultStrategy` is matchable-exhaustive with one variant

Adding a second built-in strategy is a breaking change for any consumer that matched
exhaustively. `#[non_exhaustive]` today is free; retrofitting it later is the same
break it prevents.

### A3 — `ComponentBundle` last-wins on duplicate types, silently

`bundle.with(Pos(1)).with(Pos(2))` stores both parts; the second overwrites at insert
(`component.rs:58-61`, `world.rs:334-340`). Probably the right semantics — but worth a
doc line, since the bundle's `parts` length also feeds the spawn-event type-id collect.

---

## Test-coverage note

None of B1–B4 was caught by the existing suite (lifecycle tests are single-phase;
parallel tests don't exercise the missing-resource panic; no test holds a stale id
across index reuse against the direct `World` mutators). The repro sketches above
convert directly into regression tests when each bug is fixed.

## Suggested promotion order

1. `bug/`: B1 + B2 together (both are event-recording guards in the apply pass; L2
   falls out), then B4 (one `exists` assert + regression test), then B3 (parallel take
   guard).
2. `refactor/`: Q1 (`Phase::step` decomposition) — ideally *before* the bug fixes if
   they're done in one pass, since it shrinks every diff.
3. Decision needed from the user (research-stage material, not code): L1 — which
   ordering contract is the real one.
4. `feature/`-sized perf, now ranked by measurement (see
   [`performance-drilldown.md`](performance-drilldown.md)): **P1** (ms-scale per
   event query; query-internal candidate selection) and **P2** (µs+MB per phase-step
   on big worlds for zero work; persistent scratch) are the two with their own
   criterion guards already in place; then P4 (typed id caching), then the bounded
   per-op costs P7–P9; P3/P6 only bundled with related work.
