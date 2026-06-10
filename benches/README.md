# Benchmarks

This suite is for regression tracking by the framework's own maintainers — not a
public performance commitment.

## Running

Run everything:

    cargo bench

Run one bench:

    cargo bench --bench phase_step_baseline

Filter within a bench (criterion's own filter):

    cargo bench --bench systems_fan_out -- serial/16

A quick smoke run (smaller sample sizes, faster but noisier):

    cargo bench -- --quick

## Reading output

Criterion prints one block per measurement. The interesting field is `change`:

    systems_fan_out/parallel/16
                            time:   [180.5 µs 182.3 µs 184.2 µs]
                            change: [+1.2% +3.4% +5.6%] (p = 0.01 < 0.05)
                            Performance has regressed.

- `time:` — `[lower estimate, point estimate, upper estimate]`, derived from
  many samples with outlier rejection.
- `change:` — the delta vs the previous run on this machine, with the same
  bracket form.
- `Performance has regressed.` / `Performance has improved.` — criterion's
  own assessment based on the change distribution.

The HTML report (open `target/criterion/report/index.html` after a run) shows
distribution plots and per-bench detail, useful when a regression is borderline
or noisy.

## When numbers are unreliable

- The machine is under load — close other heavy applications first.
- A laptop is on battery or thermally throttling.
- The dev environment is virtualized (Docker, VM) — bench inside the host or
  on a pinned dedicated runner.

If the noise floor of your machine is higher than a real regression, the
suite's signal is gone — and that's a signal in itself: switch machines, or
treat the result as inconclusive rather than green.

## Baselines

Criterion stores the last run's results under `target/criterion/`. **This
directory is local-only — do not commit it.** Every developer's machine has
its own baseline; cross-machine comparison is not the workflow.

## Not part of the green-gates set

`cargo bench` is not run by `cargo test` and is not required for a green
build. It's a manual pre-commit step for changes likely to affect performance.

## What each bench measures

| Bench                          | What it measures                                                                |
|--------------------------------|---------------------------------------------------------------------------------|
| `phase_step_baseline`          | One read-only system + LWW reducer, no parallelism. Baseline cost of one tick. |
| `systems_fan_out`              | Serial vs `.parallel()` at varying system counts (M). Parallel break-even.     |
| `reduce_fan_out`               | Serial vs `.parallel_reduce()` with a heavy custom reducer. Reduce cliff.      |
| `lifecycle_overhead`           | Tracked vs untracked component. Per-tick cost of `World::track::<C>()`.        |
| `conway_end_to_end`            | One Conway tick on a 100×100 grid. Integration check.                          |
| `spawn_despawn_churn`          | Despawn cost as a function of entity count × tracked-type count.               |
| `proposal_allocation_density`  | Per-proposal cost across component sizes. Tests boxing-dominates hypothesis.   |
| `tracked_membership_churn`     | Direct insert/remove churn cost with vs without tracking. Feature 8 index.     |
| `component_scan`               | Query-scan + component read at N=1k/10k/100k (single & two columns). Iteration/locality baseline for idea 3. |
| `event_query_scan`             | `added::<C>()` query with K=16 events vs live-entity count N. Guard for idea-4 P1 (event-driven candidates). |
| `sparse_phase_step`            | No-op / single-`Set` step on an N-entity world. Guard for idea-4 P2 (per-step O(max column) scratch).        |
| `registry_lookup`              | Non-candidate `EntityView::get` per access at 4 vs 64 registered types. Guard for idea-4 P4/D5 (sorted-Vec registry). |
| `entity_liveness`              | `exists()` probe + no-filter query scan at N. Guard for idea-4 P3/D7 (alive-bitvec liveness).                |
