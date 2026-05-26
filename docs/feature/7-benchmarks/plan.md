# Feature - Plan: Performance benchmarks

Seven commits in order. Each commit must end green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo test`. `cargo bench` is not in the gate set, but every bench file added must compile. Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/).

## Step 1 — Criterion dev-dep + scaffolding

**Commit:** `build: add criterion as dev-dependency for benchmark suite`

Pure dependency wiring. No bench code yet — that lands in steps 2–6. Verifies the dep tree resolves, doesn't touch `cargo test`, and `cargo bench` is a no-op until the first bench file exists.

**`Cargo.toml`** — add:

```toml
[dev-dependencies]
criterion = "0.5"
```

`[dependencies]` stays empty (per Constraint 1 in research). No `[[bench]]` entries yet — those land alongside their bench files in steps 2–6.

**Verification:**

- `cargo build` — succeeds; production build sees no new deps in its resolved graph.
- `cargo test` — full suite passes; no behavior change.
- `cargo clippy --all-targets -- -D warnings` — clean.
- `cargo doc` — clean.
- `cargo bench` — exits successfully with no benchmarks defined.

---

## Step 2 — `phase_step_baseline` bench

**Commit:** `bench: phase_step_baseline parametric over entity count`

The baseline shape: one read-only system, one tracked component, `LastWriteWins` reducer, no parallelism. Measures the bare cost of one `Phase::step` cycle (collect → reduce → apply) at three cardinalities.

**`Cargo.toml`** — add:

```toml
[[bench]]
name = "phase_step_baseline"
harness = false
```

**New file: `benches/phase_step_baseline.rs`**

```rust
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

#[derive(Clone, Copy)]
struct Counter(u64);

fn lww(_current: Option<&Counter>, changes: Changes<Counter>) -> Option<Counter> {
    let mut next = None;
    for ch in changes {
        if let ComponentChange::Set(c) = ch {
            next = Some(c);
        }
    }
    next
}

fn build_world(n: usize) -> (World, Vec<EntityId>) {
    let mut world = World::new();
    let ids: Vec<EntityId> = (0..n)
        .map(|i| world.spawn(ComponentBundle::new().with(Counter(i as u64))))
        .collect();
    (world, ids)
}

fn build_schedule(ids: Vec<EntityId>) -> Schedule {
    let bump = move |_w: &World| {
        ids.iter()
            .map(|&e| Proposal::set(e, Counter(0)))
            .collect::<Proposals>()
    };
    Schedule::new().with_phase(Phase::new("tick").with_reducer(lww).with_system(bump))
}

fn phase_step_baseline(c: &mut Criterion) {
    let mut group = c.benchmark_group("phase_step_baseline");
    for &n in &[100usize, 1_000, 10_000] {
        group.bench_with_input(BenchmarkId::from_parameter(n), &n, |b, &n| {
            let (mut world, ids) = build_world(n);
            let schedule = build_schedule(ids);
            b.iter(|| schedule.step(&mut world));
        });
    }
    group.finish();
}

criterion_group!(benches, phase_step_baseline);
criterion_main!(benches);
```

Notes:
- The closure captures `ids` by move, so it's constructed once per bench setup; `b.iter` only measures the schedule step itself, not setup.
- `Counter` is tracked indirectly via the reducer registration; this bench measures the no-events baseline (no `world.track::<Counter>()` call). Step 5 measures the tracking overhead separately.
- N is parametric per D3; the three values cover three orders of magnitude.

**Verification:**

- All four green-gates pass.
- `cargo bench --bench phase_step_baseline` runs to completion in under ~30s and produces criterion output for three cardinalities.

---

## Step 3 — `systems_fan_out` bench

**Commit:** `bench: systems_fan_out comparing serial vs parallel at varying M`

Measures the parallel break-even point. Same N (~1000 entities) across runs; sweeps the number of read-only systems M; each M runs in both serial and `.parallel()` mode.

**`Cargo.toml`** — add:

```toml
[[bench]]
name = "systems_fan_out"
harness = false
```

**New file: `benches/systems_fan_out.rs`**

```rust
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

#[derive(Clone, Copy)]
struct Counter(u64);

fn lww(_current: Option<&Counter>, changes: Changes<Counter>) -> Option<Counter> {
    let mut next = None;
    for ch in changes {
        if let ComponentChange::Set(c) = ch {
            next = Some(c);
        }
    }
    next
}

fn build_world(n: usize) -> (World, Vec<EntityId>) {
    let mut world = World::new();
    let ids: Vec<EntityId> = (0..n)
        .map(|i| world.spawn(ComponentBundle::new().with(Counter(i as u64))))
        .collect();
    (world, ids)
}

/// One system that touches a slice of entities. Each system writes to its own slice so
/// proposals don't collide — keeps the reduce step a fixed-cost denominator.
fn make_system(ids: Vec<EntityId>) -> impl Fn(&World) -> Proposals + Send + Sync + 'static {
    move |_w: &World| ids.iter().map(|&e| Proposal::set(e, Counter(0))).collect()
}

fn build_phase(parallel: bool, ids: &[EntityId], m: usize) -> Phase {
    let chunk = ids.len() / m;
    let mut phase = Phase::new("tick").with_reducer(lww);
    for i in 0..m {
        let start = i * chunk;
        let end = if i == m - 1 { ids.len() } else { start + chunk };
        let slice: Vec<EntityId> = ids[start..end].to_vec();
        phase = phase.with_system(make_system(slice));
    }
    if parallel {
        phase = phase.parallel();
    }
    phase
}

fn systems_fan_out(c: &mut Criterion) {
    const N: usize = 1_000;
    let mut group = c.benchmark_group("systems_fan_out");
    for &m in &[4usize, 16, 64] {
        for &parallel in &[false, true] {
            let label = if parallel { "parallel" } else { "serial" };
            group.bench_with_input(
                BenchmarkId::new(label, m),
                &(m, parallel),
                |b, &(m, parallel)| {
                    let (mut world, ids) = build_world(N);
                    let schedule = Schedule::new().with_phase(build_phase(parallel, &ids, m));
                    b.iter(|| schedule.step(&mut world));
                },
            );
        }
    }
    group.finish();
}

criterion_group!(benches, systems_fan_out);
criterion_main!(benches);
```

Notes:
- M is the swept dimension; N is fixed so the per-system work doesn't change.
- Six measured combinations (3 M values × 2 modes) — the criterion output makes the cross-mode comparison readable.
- Per-system slices are disjoint, so the bench is dominated by fan-out and reduce overhead rather than reducer contention.

**Verification:**

- All four green-gates pass.
- `cargo bench --bench systems_fan_out` produces serial vs parallel pairs at three M values.

---

## Step 4 — `reduce_fan_out` bench

**Commit:** `bench: reduce_fan_out comparing serial vs parallel_reduce on heavy reducer`

Measures the `parallel_reduce` cliff. Uses a deliberately heavy custom reducer so per-group work dominates spawn cost; sweeps the number of reduction groups (= number of entities).

**`Cargo.toml`** — add:

```toml
[[bench]]
name = "reduce_fan_out"
harness = false
```

**New file: `benches/reduce_fan_out.rs`**

```rust
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;
use std::hint::black_box;

#[derive(Clone, Copy)]
struct Value(u64);

/// Deliberately heavy reducer — runs ~hundreds of arithmetic ops per call so per-group
/// wall-clock is large enough to make the parallel-reduce cliff observable. `black_box`
/// keeps the optimizer from folding the loop into a constant.
fn heavy(_current: Option<&Value>, changes: Changes<Value>) -> Option<Value> {
    let mut acc: u64 = 0;
    for ch in changes {
        if let ComponentChange::Set(v) = ch {
            // Synthetic workload: ~1000 iterations of cheap arithmetic per change.
            let mut x = v.0;
            for _ in 0..1000 {
                x = x.wrapping_mul(2_654_435_761).wrapping_add(1);
            }
            acc = acc.wrapping_add(black_box(x));
        }
    }
    Some(Value(acc))
}

fn build_world(n: usize) -> (World, Vec<EntityId>) {
    let mut world = World::new();
    let ids: Vec<EntityId> = (0..n)
        .map(|i| world.spawn(ComponentBundle::new().with(Value(i as u64))))
        .collect();
    (world, ids)
}

fn build_phase(parallel_reduce: bool, ids: Vec<EntityId>) -> Phase {
    let write = move |_w: &World| ids.iter().map(|&e| Proposal::set(e, Value(1))).collect();
    let mut phase = Phase::new("tick").with_reducer(heavy).with_system(write);
    if parallel_reduce {
        phase = phase.parallel_reduce();
    }
    phase
}

fn reduce_fan_out(c: &mut Criterion) {
    let mut group = c.benchmark_group("reduce_fan_out");
    for &n in &[100usize, 1_000, 10_000] {
        for &parallel in &[false, true] {
            let label = if parallel { "parallel_reduce" } else { "serial" };
            group.bench_with_input(
                BenchmarkId::new(label, n),
                &(n, parallel),
                |b, &(n, parallel)| {
                    let (mut world, ids) = build_world(n);
                    let schedule = Schedule::new().with_phase(build_phase(parallel, ids));
                    b.iter(|| schedule.step(&mut world));
                },
            );
        }
    }
    group.finish();
}

criterion_group!(benches, reduce_fan_out);
criterion_main!(benches);
```

Notes:
- The heavy reducer's ~1000-iteration loop is what makes parallel viable; on `LastWriteWins` (effectively free per call) `parallel_reduce` would lose at every N.
- `black_box` prevents the optimizer from constant-folding the synthetic work.
- The serial vs parallel break-even point in the output tells us when `parallel_reduce` starts paying for itself for this workload class.

**Verification:**

- All four green-gates pass.
- `cargo bench --bench reduce_fan_out` produces serial vs parallel pairs at three N values.

---

## Step 5 — `lifecycle_overhead` bench

**Commit:** `bench: lifecycle_overhead comparing tracked vs untracked`

Measures the per-tick cost of `World::track::<C>()`. Two worlds: one with tracking enabled, one without; same system shape; same N.

**`Cargo.toml`** — add:

```toml
[[bench]]
name = "lifecycle_overhead"
harness = false
```

**New file: `benches/lifecycle_overhead.rs`**

```rust
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

#[derive(Clone, Copy)]
struct Counter(u64);

fn lww(_current: Option<&Counter>, changes: Changes<Counter>) -> Option<Counter> {
    let mut next = None;
    for ch in changes {
        if let ComponentChange::Set(c) = ch {
            next = Some(c);
        }
    }
    next
}

fn build_world(n: usize, tracked: bool) -> (World, Vec<EntityId>) {
    let mut world = if tracked {
        World::new().with_tracked::<Counter>()
    } else {
        World::new()
    };
    let ids: Vec<EntityId> = (0..n)
        .map(|i| world.spawn(ComponentBundle::new().with(Counter(i as u64))))
        .collect();
    (world, ids)
}

fn build_schedule(ids: Vec<EntityId>) -> Schedule {
    let bump = move |_w: &World| {
        ids.iter()
            .map(|&e| Proposal::set(e, Counter(0)))
            .collect::<Proposals>()
    };
    Schedule::new().with_phase(Phase::new("tick").with_reducer(lww).with_system(bump))
}

fn lifecycle_overhead(c: &mut Criterion) {
    let mut group = c.benchmark_group("lifecycle_overhead");
    for &n in &[100usize, 1_000, 10_000] {
        for &tracked in &[false, true] {
            let label = if tracked { "tracked" } else { "untracked" };
            group.bench_with_input(
                BenchmarkId::new(label, n),
                &(n, tracked),
                |b, &(n, tracked)| {
                    let (mut world, ids) = build_world(n, tracked);
                    let schedule = build_schedule(ids);
                    b.iter(|| schedule.step(&mut world));
                },
            );
        }
    }
    group.finish();
}

criterion_group!(benches, lifecycle_overhead);
criterion_main!(benches);
```

Notes:
- The tracked-vs-untracked delta is the per-tick cost of writing into the pending event buffer.
- Same shape as `phase_step_baseline` but with the tracked variant added — directly comparable across the two bench groups via criterion's HTML report.

**Verification:**

- All four green-gates pass.
- `cargo bench --bench lifecycle_overhead` produces tracked vs untracked pairs at three N values.

---

## Step 6 — `conway_end_to_end` bench

**Commit:** `bench: conway_end_to_end integration check on 100x100 grid`

End-to-end integration check. One full Conway's Game of Life tick on a 100×100 grid (10_000 cells). The shape mirrors `tests/it-conway-game-of-life.rs` but as a hot loop — the bench measures the full Conway-shaped workload that combines spawn, query, reducer dispatch, and apply.

**`Cargo.toml`** — add:

```toml
[[bench]]
name = "conway_end_to_end"
harness = false
```

**New file: `benches/conway_end_to_end.rs`**

```rust
use criterion::{Criterion, criterion_group, criterion_main};
use esc::prelude::*;
use std::collections::HashMap;

struct Position {
    x: i32,
    y: i32,
}

struct Alive;

struct GridBounds2D {
    size: (i32, i32),
}

fn life(world: &World) -> Proposals {
    let by_position = get_entities_by_position(world);
    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|cell| {
            let pos = cell.get::<Position>().unwrap();
            let living_neighbors = count_living_neighbors(world, &by_position, pos);
            match (cell.contains::<Alive>(), living_neighbors) {
                (true, 2) | (true, 3) | (false, 3) => Proposal::set(cell.id(), Alive),
                _ => Proposal::remove::<Alive>(cell.id()),
            }
        })
        .collect()
}

fn count_living_neighbors(
    world: &World,
    by_position: &HashMap<(i32, i32), EntityId>,
    position: &Position,
) -> i32 {
    let (w, h) = world.resource::<GridBounds2D>().unwrap().size;
    let mut n = 0;
    for dx in -1..=1 {
        for dy in -1..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let nx = ((position.x + dx) % w + w) % w;
            let ny = ((position.y + dy) % h + h) % h;
            if let Some(&neighbor) = by_position.get(&(nx, ny))
                && world.contains::<Alive>(neighbor)
            {
                n += 1;
            }
        }
    }
    n
}

fn get_entities_by_position(world: &World) -> HashMap<(i32, i32), EntityId> {
    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|view| {
            let p = view.get::<Position>().unwrap();
            ((p.x, p.y), view.id())
        })
        .collect()
}

fn build_world(side: i32) -> World {
    let mut world = World::new();
    world.insert_resource(GridBounds2D { size: (side, side) });
    for y in 0..side {
        for x in 0..side {
            let id = world.spawn(ComponentBundle::new().with(Position { x, y }));
            // Seed a sparse stable pattern so the bench isn't a trivial all-dead state.
            if (x + y) % 7 == 0 {
                world.insert(id, Alive);
            }
        }
    }
    world
}

fn conway_end_to_end(c: &mut Criterion) {
    let schedule = Schedule::new().with_phase(
        Phase::new("tick")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(life),
    );
    c.bench_function("conway_end_to_end/100x100", |b| {
        let mut world = build_world(100);
        b.iter(|| schedule.step(&mut world));
    });
}

criterion_group!(benches, conway_end_to_end);
criterion_main!(benches);
```

Notes:
- 100×100 = 10_000 cells; large enough that one tick takes meaningful wall-clock, small enough to fit in the ~2-minute total budget.
- Fixed-size per D3 (Conway-specific shape doesn't benefit from cardinality sweeps; the value of this bench is "does the integration look the same shape over time," not "how does it scale").
- The seeded pattern keeps the population from collapsing to all-dead within a few ticks of warmup, which would make later iterations measure a degenerate case.
- The Conway logic is structurally the same as `tests/it-conway-game-of-life.rs`; the code is duplicated rather than shared to keep the bench self-contained (per the guiding principle).

**Verification:**

- All four green-gates pass.
- `cargo bench --bench conway_end_to_end` produces one timing for the 100×100 case.

---

## Step 7 — `benches/README.md`

**Commit:** `doc: benches/README explaining the workflow`

Short operational doc. ~30-50 lines covering how to run, how to read, when numbers are unreliable, and the local-only baseline convention.

**New file: `benches/README.md`**

```markdown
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

## Reading output

Criterion prints one line per measurement. The interesting field is `change`:

    systems_fan_out/parallel/16  time:   [180.5 µs 182.3 µs 184.2 µs]
                                 change: [+1.2% +3.4% +5.6%] (p = 0.01 < 0.05)
                                 Performance has regressed.

- `time:` — `[lower estimate, point estimate, upper estimate]`, derived from
  many samples with outlier rejection.
- `change:` — the delta vs the previous run on this machine, with the same
  bracket form.
- `Performance has regressed.` / `improved.` — criterion's own assessment.

The HTML report (open `target/criterion/report/index.html` after a run) shows
distribution plots, useful when a regression is borderline or noisy.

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
```

**Verification:**

- `cargo doc` is unchanged (no doc impact from markdown files outside `src/`).
- The README file resolves any cross-references to itself; no other gate is affected.

---

## Cross-cutting verification (every step)

After each commit:

```bash
cargo fmt --check && \
cargo clippy --all-targets -- -D warnings && \
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps && \
cargo test
```

If any step fails any gate, fix in place before committing. `cargo bench` is not in this set — running the suite is a separate workflow, exercised once after step 6 to confirm the full bench harness produces output for all five benches.

## Out of scope (reaffirmed)

- **`Conditional::when` skip-cost bench.** Narrow concern; deferred per research D2.
- **Comparative benchmarks vs other ECSs.** Different mutation models; misleading. Per `description.md`.
- **CI integration.** Single-developer single-machine today; revisit if/when that changes. Per research D4.
- **Baseline file in-repo.** Worst of both worlds (machine-specific, noisy diffs). Per research D4.
- **Custom result rendering.** Use criterion's defaults. Per research D6.
- **Profiling instrumentation in the framework itself.** No flame-graph hooks, no per-system timing. Per `description.md`.
- **Higher cardinalities (100k+).** Bench runtime grows linearly; budget caps at ~2 minutes. Per Constraint 4 in research.
