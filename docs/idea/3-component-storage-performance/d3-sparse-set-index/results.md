# Idea 3 · D3 — Results: Sparse-set index + generational entity ids

Closes the loop on this rung **and on the storage ladder**. D3 makes every
column's slot lookup hash-free, and the effect is broad: the multi-component read
halves, the D2a churn regression is **fully repaid** (now at or below the original
boxed store), and even the write/allocation path gets cheaper. With D2a + D2b + D3
the storage rewrite is a net win across **read and churn** versus the boxed
map-of-maps it replaced.

## Method

- Machine: AMD Ryzen 5 5600H; rustc 1.94.0; 2026-05-30. System allocator. Full
  criterion, point estimates, one run each.
- **before = D2a+D2b** (`859a99a`); **after = +D3** (`6e7f81b`) — measured
  back-to-back this session (the clean delta). The **boxed** column
  (`a694415`) is carried from `../d2-dense-component-columns/results.md`
  (same machine, earlier session) for the cumulative view.
- Small-N rows (100 / 1 000) carry the usual ±high-percent run-to-run noise;
  trust the 10 000 / 100 000 rows and consistent-sign effects.

## Read / iteration — `component_scan`

| bench            | boxed     | D2a+D2b   | D3        | D2a+D2b→D3 | boxed→D3 |
|------------------|----------:|----------:|----------:|-----------:|---------:|
| single / 100 000 |  8.538 ms |  1.190 ms |  1.169 ms |   −2 % (flat) | **−86 %** |
| two / 1 000      |    196 µs* |    96.0 µs |   54.3 µs |   **−43 %** | −72 % |
| two / 10 000     |   2.115 ms* |  1.015 ms |  540.5 µs |   **−47 %** | −74 % |
| two / 100 000    |  19.149 ms |  11.430 ms |  5.522 ms |   **−52 %** | **−71 %** |

\* boxed `two` small-N from the D2 results table.

- **Single-component scan is unchanged** by D3 (−2 %, noise): D2b already made it
  hash-free, and D3 doesn't touch the streamed candidate column.
- **Two-component scan halves again.** D2b made only the *candidate* column
  hash-free; D3's sparse-set makes the *non-candidate* column's `get` / `contains`
  hash-free too. `two/100000` falls to ~55 ns/entity (from ~165 boxed → ~114
  after D2b → ~55 now). It stays above the single-component ~12 ns/entity because a
  two-component read still does two slot lookups + two value reads per entity (full
  co-location is archetype territory, out of scope).

## Churn — the D2a regression repaid

| bench                                    | boxed     | D2a+D2b   | D3        | D2a+D2b→D3 | boxed→D3 |
|------------------------------------------|----------:|----------:|----------:|-----------:|---------:|
| spawn_despawn / 1 000 ent, 5 tracked     |  593.6 µs |  776.1 µs |  545.6 µs |   **−30 %** | −8 % |
| spawn_despawn / 1 000 ent, 10 tracked    |  993.8 µs |  1.354 ms |  952.4 µs |   **−30 %** | **−4 %** |
| tracked_membership / tracked / 10 000    |  2.081 ms |  2.372 ms |  1.787 ms |   **−25 %** | −14 % |
| tracked_membership / untracked / 1 000   |   73.6 µs |   90.9 µs |   35.6 µs |   **−61 %** | −52 % |
| tracked_membership / untracked / 10 000  |  794.5 µs |  955.2 µs |  376.0 µs |   **−61 %** | **−53 %** |

The D2a regression (the remove path's two hashes — slot lookup + fix-up) is gone:
both are now array writes. Every churn bench is **at or below the original boxed
store** — `spawn_despawn/1000_t10` −4 % vs boxed, `tracked_membership/untracked`
−52..53 % vs boxed (the sparse-set is far cheaper than the per-value boxed HashMap
it replaced for membership-heavy churn). The regression `../d2-...` flagged is
fully closed.

## Write / allocation + holistic

| bench                              | boxed     | D2a+D2b   | D3        | D2a+D2b→D3 | boxed→D3 |
|------------------------------------|----------:|----------:|----------:|-----------:|---------:|
| proposal_allocation / medium_64B   |  299.6 µs |  327.7 µs |  275.3 µs |   −16 %    | −8 %  |
| phase_step_baseline / 10 000       |  3.109 ms |  3.029 ms |  2.461 ms |   −19 %    | −21 % |
| conway 100×100                     | 10.189 ms |  9.422 ms |  6.354 ms |   **−33 %** | **−38 %** |

D3 helps the write path too: the apply pass's `was_present` (`contains`) and the
reduce step's `current` lookup are now hash-free, so `phase_step` and
`proposal_allocation_density` improve ~16–21 % even though the *pipeline* boxing
(D4) is untouched. Conway — a mixed read/mutate workload that does a `contains` per
cell — drops ~33 %.

## Verdict — the storage ladder pays off

Cumulative, **boxed map-of-maps → D2a+D2b+D3**:

- single-component scan **−86 %** (~7× faster, ~12 ns/entity — the dense-array
  ideal);
- two-component scan **−71 %**;
- membership churn **−52 %** and spawn/despawn churn **≈ parity-to-better** — the
  thing D2a regressed is now better than where it started;
- write/alloc **−8…−21 %**, conway **−38 %**.

The rewrite is now a **net win across read and churn**, with no public API change
(every step was `pub(crate)`/private), the "any `Any + Send + Sync` is a component"
ergonomics intact, and `rayon` still the only production dependency. The remaining
known cost is the **pipeline boxing** (proposal + reducer-output boxes per `Set`),
which is **D4** — orthogonal to storage and measurable against the bench-only
`mimalloc` knob.

Generational ids also closed the latent stale-`EntityId` aliasing window
(`docs/bug/1-entitiy-id-leak/`): a despawned id whose index is recycled is rejected
by both the liveness set and the column's `dense_entities[slot] == id` generation
check (`it-dense-columns` pins this).

Per-bench point estimates, one run each; the headline effects (−52 % two-scan,
−61 % membership churn, −86 % cumulative single-scan) dwarf small-N noise.
