# Idea 4 — Fix pass (2026-06-10)

Resolution record for the findings in [`description.md`](description.md), implemented in
one pass at the user's request (the per-finding research/plan ceremony was skipped
deliberately; this file is the decision trail). Regression tests for every behavioral
fix live in `tests/it-review-fixes.rs`. All gates green: `cargo fmt --check`,
`cargo clippy --all-targets -- -D warnings` (now genuinely green — see Q6), docs with
warnings denied, full test suite.

## Fixed

| Finding | Fix | Where |
|---------|-----|-------|
| **B1** | `record_set_event_by_id` keeps `added`/`changed` disjoint over the whole tick: a re-set later in the tick leaves the entity in its original set (both directions: added→set stays added; changed→removed→set stays changed). `removed` may overlap either — documented. | `world.rs`, `change_log.rs` |
| **B2** | `Phase::step` filters despawn targets to live ids (`despawns.retain(world::exists)`) **before** recording events — no phantom `despawned`/`removed` events, no reading a recycled index's signature. | `phase.rs` |
| **L2** | Falls out of B2: `PhaseReport::despawns` now counts entities actually despawned. | `phase.rs` |
| **B3** | Two layers: `take_resources` validates **all** declared resources before removing any (a missing one panics with the world untouched), and the parallel path takes per-system under `catch_unwind`, putting back everything already taken before re-raising. | `erased.rs`, `phase.rs` |
| **B4** | `World::insert` panics on a non-live entity instead of corrupting the recycled index's occupant. Documented under `# Panics`. | `world.rs` |
| **L3** | Reducer/default coverage is validated against the non-empty buckets **before** despawns or any mutation — the missing-reducer panic now leaves the world exactly as the systems saw it. The "half-applied state" caveat on `Phase::step` is gone (a panic inside a *user* reducer can still half-apply; documented). | `phase.rs` |
| **L4** | A phase carrying a reducer for a type the world never registered panics at step time, naming the type. | `phase.rs` |
| **P1** | Query candidate selection now picks the smallest of {`with` columns, event-filter sets}; event-sourced candidates get an explicit liveness check (an event set can hold ids despawned since). **Measured: bare `added` query 18.8 ms → 912 ns at N=1M, flat in N** — now beats the hand-narrowed variant. | `query.rs` |
| **P2** | The grouping scratch (`seen`/`group_at`) is persistent — owned by the `World` (`GroupScratch`), taken/`mem::take`d per step, grown only to the largest column **actually touched**, epoch-stamped with wrap-around handling. **Measured: no-op step 99.8 µs + 8 MB → 157 ns + 168 B at N=1M, flat in N.** | `world.rs`, `phase.rs` |
| **P7** | The phase resource lock stores a `Vec<TypeId>` probed linearly instead of a `HashSet` — **measured: locked reads 19.7 → 10.5 ns, parity with unlocked (9.8)**. | `world.rs`, `phase.rs` |
| **P9** | Proposal-driven spawns route through `World::spawn_recorded`, which resolves each bundle part's `ComponentId` once for both insert and event — the per-spawn `Vec<TypeId>` collect is gone. **Measured: 3.00 → 2.00 allocs/spawn with tracking on, ns/spawn at parity with untracked.** | `world.rs`, `phase.rs` |
| **P8** | Documented as guidance on `World::track` ("track only what you read", with the measured +40 %/set cost). No representation change. | `world.rs` doc |
| **Q2** | All four doc-drift spots fixed (column `entities` backfill mention, `ProposalKind` matched-by, idea-3 status "not yet merged", idea-3 D5 pointer to migration/2) plus a fifth found while editing (column module doc still described a `HashMap` sparse index). | `column.rs`, `proposal.rs`, idea-3 doc |
| **Q3** | Dead `ErasedColumn::is_empty` removed; column tests assert `len() == 0`. | `column.rs` |
| **Q5** | Documented first-wins on duplicate phase names (`Schedule::with_phase`, `StepReport::phase`). | `schedule.rs`, `report.rs` |
| **Q6** | README line 4 made a proper blockquote continuation (`>` prefix; text unchanged) — `cargo clippy --all-targets -- -D warnings` passes on a clean tree again. | `README.md` |
| **A1** | `ProposalKind::Set`/`Remove` and bundle parts carry `type_name: &'static str`; the unregistered-proposal-type, missing-reducer, unregistered-reducer, and duplicate-`&mut R` panics all name the type now. | `proposal.rs`, `component.rs`, `erased.rs`, `phase.rs`, `world.rs` |
| **A2** | `DefaultStrategy` is `#[non_exhaustive]`. | `phase.rs` |
| **A3** | Documented last-wins for duplicate types on `ComponentBundle::with`. | `component.rs` |

## Deliberately not done (and why)

- **L1** (ordering contract vs `LastWriteWins`) — `description.md` marks this as a
  decision only the user can make (document the de-facto deterministic order vs keep
  "unordered" and replace LWW). Nothing implemented; both options stay open.
- **P4 / P5** (typed query surface caching `ComponentId`s) — feature-sized: needs a new
  public query API shape. Still the next perf rung (~26 ns vs ~9 ns per non-candidate
  access, re-measured post-fix). Promote to `feature/` when wanted.
- **P3** (replace `entities: HashSet` with generation-table liveness) — medium refactor;
  iteration gap re-measured at 12.8 vs 6.7 ns/entity at 1M. The determinism argument is
  the stronger one; promote together with P4 if a reproducibility consumer appears.
- **P6** — measured negligible; the remaining per-step `String`/`Vec` lock allocs are
  unchanged.
- **Q1** (`Phase::step` decomposition) — skipped to keep this pass behavior-focused; the
  B2/L3/L4 changes added structure (validation block, `spawn_recorded`) without the full
  stage-helper refactor. Still worth a `refactor/` task.
- **Q4** (twin bag macro) — deliberate shape-as-contract duplication; left as-is.

## Post-fix measurements (same machine/method as `performance-drilldown.md`)

| Probe | Before | After |
|-------|--------|-------|
| P1 bare `added` query, N=1M, K=16 | 18.8 ms | **912 ns** (flat in N) |
| P2 no-op step, N=1M | 99.8 µs / 8 MB | **157 ns / 168 B** (flat in N) |
| P2 1-set step, N=1M | ~90 µs / 8 MB | **210 ns / 560 B** |
| D1/P7 locked `resource()` read | 19.7 ns | **10.5 ns** (unlocked: 9.8) |
| D3/P9 spawn with unrelated tracked type | 161.8 ns / 3.00 allocs | **128.3 ns / 2.00 allocs** |
| D2/P8 tracked set (unchanged, by design) | 94.8 ns | 93.4 ns |

Criterion guards agree: `sparse_phase_step` −99.1 % at N=100k (now ~71–77 ns at every
N), `event_query_scan/bare` −99.97 % at N=100k (now ~490–500 ns at every N);
`event_query_scan/narrowed` unchanged (control).

## Round 2 (same day): discovery probes D5–D7 and the P3/P4 follow-through

Three further paths the suite had never measured were probed (harness sections D5–D7
in `examples/perf_drilldown.rs`), yielding one cleared suspect and two implemented
fixes:

- **D5 — registry resolution** (the `TypeId → ComponentId` probe behind P4/P5):
  measured at ~15.4 ns/get via the `HashMap`, flat in type count. **Fixed:** the
  registry is now a `Vec` sorted by `TypeId`, binary-searched (`TypeId: Ord`, ≤ 64
  entries). After: **8.0 ns/get at 3 types** (the typical case), 16.6 ns at the
  64-type worst case (parity with the old hash). Non-candidate `EntityView::get`
  (P4) drops 24–26 → **14.6 ns/access**; the remaining cost is the sparse probe +
  downcast, which only the deferred typed-query surface can remove.
- **D7 — `exists()` liveness probe**: measured at **37.5 ns/call** at N=1M (SipHash +
  large-set probe), paid per add-path proposal, per event-sourced query candidate,
  per proposed despawn. **Fixed (= the P3 fix):** liveness is an `alive: Vec<bool>`
  + generation match — two array reads. After: **0.9 ns/call**. The
  `entities: HashSet` is gone entirely: spawn loses its hash insert (D3 spawns
  129.5 → 95.2 ns), despawn its hash remove, and the no-filter query scan drops
  12.8 → **6.5 ns/entity** at 1M (parity with a dense column walk) — and **entity
  iteration is now deterministic** (ascending index order, run-to-run reproducible).
- **D6 — `flush_events` tick boundary: cleared.** 50 ns/flush with 64 registered
  types (tracked or not), and the post-spike residual capacity is free
  (~5 ns/flush after a 100k-event tick — `HashSet::clear` early-outs on empty).
  Recorded so the per-tick clear loop isn't re-suspected.

New criterion guards: `benches/registry_lookup.rs` (few vs max types; max must stay
≥ parity with the old hash) and `benches/entity_liveness.rs` (`exists` + scan-all).

Still open after round 2, in leverage order: **P4 residual** (~6 ns/access of sparse
probe + downcast — needs the typed query surface, feature-sized), **P8** (tracked-set
insert on the write path, +~28 ns/set — needs a cheaper event-set representation),
**P6** (per-step lock/instrumentation allocs, measured negligible).
