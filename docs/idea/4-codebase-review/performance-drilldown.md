# Performance drill-down — measurements for the idea-4 findings (2026-06-10)

Companion to `description.md` §3. Every cost claimed there from code reading is
measured here; four additional paths the bench suite never covered were probed for
new hotspots (D1–D4), yielding three new findings and one cleared suspect.

> **Post-fix note (2026-06-10, same day):** P1, P2, P7 (D1), and P9 (D3) have since
> been fixed; see [`fixes.md`](fixes.md) for the after numbers (P1 and P2 are now flat
> in N; the lock penalty and spawn alloc are gone). The tables below are the *before*
> record.

## Method and artifacts

`perf` / `dhat` are unavailable in the dev sandbox, so the harness follows the
`write_path_attribution.rs` precedent: a counting global allocator (allocation calls +
requested bytes) plus `Instant` wall-clock, in a dep-free example.

- **`examples/perf_drilldown.rs`** — the harness; `cargo run --release --example perf_drilldown`.
- **`benches/event_query_scan.rs`** — criterion guard for P1 (new).
- **`benches/sparse_phase_step.rs`** — criterion guard for P2 (new).

Numbers below: release build, idle machine, 2026-06-10. Point estimates from the
harness (criterion `--quick` agreed within noise where both measured the same shape).
Machine-specific; re-run the harness before comparing against fixes.

## P1 — event-filtered query scan: **linear in N, ~28,000× off optimal**

K = 16 published `added::<Ev>()` events; query iterated to exhaustion.

| live N    | bare `added::<Ev>()` | ns/entity | `with::<Ev>().added::<Ev>()` |
|-----------|----------------------|-----------|------------------------------|
| 10,000    | 146 µs               | 14.6      | 362 ns                       |
| 100,000   | 1.56 ms              | 15.6      | 384 ns                       |
| 1,000,000 | 18.8 ms              | 18.8      | 660 ns                       |

The bare filter walks every live entity (HashSet probe per candidate); the narrowed
variant approximates an event-driven candidate set and is flat in N. For a
"react to what changed" system on a large world this is the difference between
sub-µs and tens of ms **per query per tick**. Highest-leverage query fix available;
the criterion guard's `bare` group should collapse to the `narrowed` group's flat
curve when candidates come from the event sets.

## P2 — per-step scratch: **O(largest column) even for zero proposals**

Worse than the code-reading claim in `description.md` (which said "any Set/Remove"):
the `seen`/`group_at` scratch (`phase.rs`) is allocated and zeroed on **every step
with at least one system entry**, proposals or not. One phase, one system:

| N entities | no-op step | allocs | bytes     | 1-Set step | allocs | bytes     |
|------------|------------|--------|-----------|------------|--------|-----------|
| 10,000     | 0.75 µs    | 5      | 80,192    | 0.84 µs    | 9      | 80,568    |
| 100,000    | 9.5 µs     | 5      | 800,192   | 11.0 µs    | 9      | 800,568   |
| 1,000,000  | 99.8 µs    | 5      | 8,000,192 | ~90 µs     | 9      | 8,000,568 |

`bytes ≈ 2 × 4 B × N` — the two `u32` scratch vecs dominate everything else in the
step. A 10-phase schedule on a 1M-entity world burns ~1 ms and 80 MB of
allocator traffic per tick on zeroed scratch alone, before any real work. The fix
(persistent scratch; the epoch stamp already makes reuse correct) should make the
`sparse_phase_step` bench flat in N (~the 1k-entity floor of ~0.2 µs).

## P3 — iteration containers: HashSet all-entities walk is 1.5× the dense column

| N         | no-filter query (HashSet) | `with::<C0>()` (dense column) |
|-----------|---------------------------|-------------------------------|
| 100,000   | 7.4 ns/entity             | 6.0 ns/entity                 |
| 1,000,000 | 8.9 ns/entity             | 5.8 ns/entity                 |

Real but modest, and the gap widens with N. The stronger argument for replacing the
`entities: HashSet` (description.md P3) remains determinism and the `exists()` hash
on the write path, not raw iteration speed.

## P4 — `EntityView::get` off the candidate path: 3.4× per access

Two-component world, candidate column `C0`, second column `C1`:

| N         | candidate `get::<C0>` | non-candidate `get::<C1>` |
|-----------|-----------------------|---------------------------|
| 100,000   | 7.1 ns/access         | 23.7 ns/access            |
| 1,000,000 | 7.1 ns/access         | 24.1 ns/access            |

~17 ns/access of registry hash (`TypeId → ComponentId`) + sparse probe + downcast,
paid per entity per non-candidate component in every multi-component scan. Matches
the residual idea-3 D2b left behind; a typed query surface that resolves
`ComponentId`s once per query removes the hash share.

## P6 — fixed per-step overheads: negligible

Empty world, steady state: read-only phase 52 ns / 1 alloc / 24 B per step; mut
phase 114 ns / 5 allocs / 127 B per step (lock string + set clone + take/put-back
boxes). Not worth standalone work; bundle with other changes if touched.

## D1 (new) — the phase resource lock doubles `resource()` reads for everyone else

1M reads of a resource **not** declared `&mut`:

| context                              | ns/read |
|--------------------------------------|---------|
| outside any phase (no lock)          | 10.3    |
| inside a phase holding a lock on a *different* resource | 19.7 |

`assert_unlocked` probes the locked-type `HashSet` on every read whenever `locked`
is `Some`. A system that reads a resource per entity in a mut phase pays double.
Cheap fix shape: for the common 1-locked-resource case store the `TypeId` inline
(compare, don't hash), or check a `u64`/small-array instead of a `HashSet`.

## D2 (new) — lifecycle tracking costs +40% on the write path

100k `Set`s per step on one component:

| tracking         | ns/set | allocs/set |
|------------------|--------|------------|
| untracked        | 67.7   | 1.00       |
| tracked          | 94.8   | 1.00       |

+27 ns/set is the per-event `HashSet<EntityId>` insert in the apply pass. Allocation
is flat, so this is hashing/probing, not boxing. Worth documenting as guidance
("track only what you read"); a fix would need a cheaper event-set representation
(e.g. a Vec + dedup-on-publish, or a per-column epoch stamp).

## D3 (new) — any tracked type adds 1 alloc to **every** spawn proposal

10k spawn proposals per step, bundles containing only untracked `C0`:

| world state                      | ns/spawn | allocs/spawn |
|----------------------------------|----------|--------------|
| nothing tracked                  | 131.7    | 2.00         |
| one unrelated type tracked       | 161.8    | 3.00         |

The apply pass collects the bundle's `TypeId`s into a fresh `Vec` whenever
`tracked_mask != 0` (`phase.rs`), even though none of the bundle's types is tracked.
Fix shape: check the bundle's parts against `tracked_mask` first (or pass the parts
slice through without collecting).

## D4 (cleared) — reduce-group contention is *not* a hotspot

16 systems all setting the same 1k entities (16 changes per group, the
`ErasedChanges` spill path): 50.0 ns/set vs 73.9 ns/set for the 1-system baseline —
per-set cost *drops* under contention (grouping amortizes), spill adds only
0.25 allocs/set. No action needed; recorded so the suspect isn't re-chased.

## Ranked by leverage (measured, per tick on a large world)

1. **P1** — ms-scale per event query; fix is query-internal candidate selection.
2. **P2** — ~100 µs + 8 MB per phase per 1M-entity world for *zero* work; fix is
   persistent scratch.
3. **P4** — ~17 ns × (entities × non-candidate accesses); fix is typed id caching
   on the query path.
4. **D2 / D3 / D1** — tens of ns per op; real, bounded, fix opportunistically.
5. **P3 / P6** — measurable, minor; bundle with related work.

## Toolchain note (gate breakage, found while running the gates)

`cargo clippy --all-targets -- -D warnings` currently fails on **unmodified `main`**:
clippy 1.95's `doc_lazy_continuation` fires on `README.md` line 4 (the "misspelled &
won't fix" quote continuation), which `lib.rs` includes via `#![doc = include_str!]`.
Not introduced by any code change — toolchain drift broke the documented gate.
Options: add the `>` marker to that README line, escape it, or
`#![allow(clippy::doc_lazy_continuation)]` at the crate root. Until then the gate
needs `-A clippy::doc_lazy_continuation` to be meaningful.
