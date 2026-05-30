# Idea 3 · D4 — Results: Pipeline allocation (inline groups + pre-sizing)

Closes the loop on the rung **and the ladder**. The D4 core (inline single-change
groups + pre-sized `by_component`) cut the write path **−25…−38 %** on the system
allocator — more than the "modest" the research forecast — and **closed the
allocator gap** on the representative bench (`phase_step_baseline`): mimalloc no
longer helps there, because the allocations it was helping with are gone. The only
residual allocator headroom is on the pure-`Set` micro-bench, where the per-`Set`
proposal/reducer boxes (the documented dep-free floor) dominate.

## Method

- Machine: AMD Ryzen 5 5600H; rustc 1.94.0; 2026-05-30. Full criterion, point
  estimates. **before = D3** (`6e7f81b`), **after = D4** (`6ee7b68`), back-to-back
  this session. Each alloc bench run on **system** and **`--features mimalloc`** —
  the system→mimalloc gap is the headroom signal.

## Write / allocation path — D3 → D4

| bench (system allocator)           | D3        | D4        | change | vs boxed |
|------------------------------------|----------:|----------:|-------:|---------:|
| proposal_allocation / marker_0B    |  252.6 µs |  190.4 µs | **−25 %** | −23 % |
| proposal_allocation / small_8B     |  273.2 µs |  189.7 µs | **−31 %** | −34 % |
| proposal_allocation / medium_64B   |  281.6 µs |  205.4 µs | **−27 %** | −31 % |
| phase_step_baseline / 1 000        |  240.2 µs |  150.0 µs | **−38 %** | −40 % |
| phase_step_baseline / 10 000       |  2.681 ms |  1.665 ms | **−38 %** | **−46 %** |

Removing the per-group `Vec<ErasedChange>` alloc for the dominant single-change
case, plus pre-sizing `by_component` so it never rehashes mid-build, took ~a third
off the write path. Cumulative **boxed → D4**, `phase_step/10000` is **−46 %**.

## Allocator headroom — did D4 recover what `mimalloc` showed?

| bench                              | D3 sys→mi gap | D4 sys→mi gap | reading |
|------------------------------------|--------------:|--------------:|---------|
| phase_step_baseline / 10 000       | mi −16.6 %    | mi **+7.3 %** | **gap closed** — mimalloc now *slower*; nothing left for it to recover |
| proposal_allocation / marker_0B    | mi −17.8 %    | mi −17.9 %    | relative gap persists; absolute headroom 44.9 → 34.0 µs (−24 %) |

The point of D4 was to recover *in-framework* the allocation overhead the D1
`mimalloc` knob exposed. On `phase_step_baseline` — the broad write bench — it did
so **completely**: after D4 the system allocator is *faster* than mimalloc, i.e.
there is no allocator-recoverable headroom left. On `proposal_allocation_density`
— a pathological micro-loop of nothing but `Set`s — a ~18 % gap remains, because
that bench's time is dominated by the **per-`Set` proposal box (#1) and
reducer-output box (#4)**, which D4 deliberately did not touch (the dep-free
floor: removing them needs an arena or typed channels). Real workloads look like
`phase_step`/`conway`, not the micro-loop, so the practical headroom is closed.

## Guards — reads and churn unaffected

D4 touches only the proposal→reduce bucketing, so reads and churn are within
run-to-run noise of D3: `component_scan/two/100000` 5.52 → 5.81 ms (+5 %, noise),
`conway` 6.354 → 6.390 ms (flat), `tracked_membership/untracked/10000` 376 → 385 µs
(+2 %, noise). No regression.

## Verdict — D4 core is enough; the ladder is complete

- **Stop at the D4 core.** The research gated D2/D3 on the measurement: "if #2 +
  pre-size closes most of the gap, stop." It did — the allocator gap is closed on
  the representative write bench. The residual ~18 % on the `Set` micro-bench is
  the **proposal/reducer boxes** (the dep-free floor), which D2 (inline `Changes<C>`,
  #3) only partly addresses at the cost of a public `IntoIter` type change, and D3
  (the LWW single-`Set` fast path) only for the default-strategy case. Neither is
  worth its complexity/API cost against a micro-bench-only residual. **Not
  pursued.**
- The dep-free floor (#1/#4) is documented; a future "typed pipeline" idea could
  revisit the erasure boundary if a consumer is ever allocation-bound here.

This rung was the lowest-leverage one (the structural wins were D2/D3), yet still
shaved ~a third off the write path with two fully-internal, `&self`-preserving,
dependency-free changes — `rayon` remains the only production dependency.

## Appendix — full allocator matrix (churn / conway / read control)

Completing the with/without-`mimalloc` matrix for the remaining benches, run at the
D4 commit (`6ee7b68`, which still carried the bench knob; the storage/pipeline code
is identical to the final tip — only the knob was later removed). Full criterion,
system vs `--features mimalloc`, the two configs run as back-to-back batches.

| bench                                       | system    | mimalloc  | mimalloc gap |
|---------------------------------------------|----------:|----------:|-------------:|
| spawn_despawn / 1 000 ent, 5 tracked        |  581.0 µs |  509.1 µs | −12 %        |
| spawn_despawn / 1 000 ent, 10 tracked       |  933.8 µs |  859.7 µs | −8 %         |
| tracked_membership / tracked / 10 000       |  1.740 ms |  1.607 ms | −8 %         |
| tracked_membership / untracked / 10 000     |  372.5 µs |  327.1 µs | −12 %        |
| conway 100×100                              |  5.932 ms |  5.436 ms | −8 %         |
| **component_scan / single / 100 000** (read control) | 1.251 ms | 1.075 ms | **−14 %** |
| **component_scan / two / 100 000** (read control)    | 5.487 ms | 4.925 ms | **−10 %** |

**Read the control first.** `component_scan` does no allocation in its loop (D2b/D3
made it a hash-free dense scan), so mimalloc *cannot* genuinely speed it up — yet it
shows ~10–14 % "faster". That is **cross-batch measurement drift** (the mimalloc
batch ran second; `component_scan/single/100k` has independently spanned 1.17–1.36 ms
across identical-code runs). The churn/conway gaps (~8–12 %) sit in the **same band**
as that drift baseline, so once you subtract it, **mimalloc's genuine effect on churn
and conway is ≈ neutral** — there is no meaningful allocator-recoverable headroom left
on these paths. This corroborates the body's finding: D3 (sparse-set, churn is now
array ops) and D4 (inline + pre-size) already recovered the allocation overhead
in-framework. The *only* path with a real residual mimalloc edge is the pure-`Set`
`proposal_allocation_density` micro-bench (~10–18 %), where the per-`Set`
proposal/reducer boxes — the documented dep-free floor — dominate.

A rigorous re-measure would interleave the two configs (system, mimalloc, system, …)
to cancel drift; the read control standing in as the drift baseline is sufficient for
the conclusion here (headroom closed except the box floor), which is why the knob was
dropped rather than kept.

### Interleaved confirmation — alloc benches

The above used the read control as a drift proxy. To confirm directly, the two
alloc benches were re-run **interleaved** — three rounds of `system, mimalloc` —
so drift is shared by both arms; the per-config means are then averaged (within-
config round spread was ~2 %, drift was small this session). Drift-canceled
mimalloc-vs-system gap (− = mimalloc faster):

| bench                              | system    | mimalloc  | gap     |
|------------------------------------|----------:|----------:|--------:|
| phase_step_baseline / 100          |  13.70 µs |  13.82 µs | +0.9 %  |
| phase_step_baseline / 1 000        |  138.4 µs |  137.2 µs | −0.9 %  |
| phase_step_baseline / 10 000       |  1.527 ms |  1.529 ms | +0.1 %  |
| proposal_allocation / marker_0B    |  139.1 µs |  138.7 µs | −0.3 %  |
| proposal_allocation / small_8B     |  180.6 µs |  156.8 µs | **−13.2 %** |
| proposal_allocation / medium_64B   |  193.4 µs |  167.9 µs | **−13.2 %** |

This **confirms and sharpens** the body:

- **`phase_step_baseline` is genuinely flat (~0 %)** with vs without mimalloc — the
  earlier batched "mimalloc 5–7 % *slower*" was drift. No allocator headroom on the
  representative write bench.
- **`proposal_allocation_density` splits by payload**: the **`marker_0B` (ZST) case
  is ~0 %** — `Box::new(ZST)` doesn't heap-allocate, so there's nothing for the
  allocator to recover — while the real-payload `small_8B` / `medium_64B` cases show
  a clean, consistent **~13 %** mimalloc edge. That ~13 % is precisely the per-`Set`
  **proposal box (#1) + reducer-output box (#4)** floor, now isolated (the batched
  run's noisy 10–18 % tightens to ~13 %, and the ZST result pins the mechanism: the
  edge is the *boxes*, not the bucketing D4 already removed).

Verdict unchanged: the only allocator-recoverable headroom left is the per-`Set`
box floor on real payloads (~13 % on a pure-`Set` micro-loop, ~0 % on representative
workloads), which is dep-free-irreducible without an arena or typed channels. The
knob was rightly dropped.
