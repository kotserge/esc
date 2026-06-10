//! Guard for `docs/idea/4-codebase-review/` P2: per-step cost of a phase whose
//! proposal count is tiny relative to the world.
//!
//! `Phase::step` sizes its grouping scratch (`seen` / `group_at`) by the largest
//! column and allocates + zeroes it on **every step that has any system entry** —
//! even a step that collects zero proposals. So a sparse phase on a big world pays
//! O(largest column) per tick for O(1) work. Two shapes, both with N entities in
//! one column:
//! - `noop` — one system returning no proposals; pure fixed-cost floor.
//! - `one_set` — one system proposing a single `Set`; the minimal real write.
//!
//! Cost per step should be ~flat in N; today it is linear (the scratch
//! allocation + zeroing). The fix direction is persistent scratch (the epoch
//! stamp already makes reuse correct across steps).

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

#[derive(Clone, Copy)]
struct Body(#[allow(dead_code)] i64);

const SIZES: [usize; 3] = [1_000, 10_000, 100_000];

fn populate(n: usize) -> (World, Vec<EntityId>) {
    let mut world = World::new().with_component::<Body>();
    let mut ids = Vec::with_capacity(n);
    for i in 0..n {
        ids.push(world.spawn(ComponentBundle::new().with(Body(i as i64))));
    }
    (world, ids)
}

fn noop_step(c: &mut Criterion) {
    let mut group = c.benchmark_group("sparse_phase_step/noop");
    for &n in &SIZES {
        let (mut world, _ids) = populate(n);
        let schedule = Schedule::new().with_phase(
            Phase::new("noop")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(|_w: &World| Proposals::new()),
        );
        group.bench_with_input(BenchmarkId::from_parameter(n), &n, |b, _| {
            b.iter(|| schedule.step(&mut world));
        });
    }
    group.finish();
}

fn one_set_step(c: &mut Criterion) {
    let mut group = c.benchmark_group("sparse_phase_step/one_set");
    for &n in &SIZES {
        let (mut world, ids) = populate(n);
        let e = ids[0];
        let one_set = move |_w: &World| Proposals::from_iter([Proposal::set(e, Body(7))]);
        let schedule = Schedule::new().with_phase(
            Phase::new("one-set")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(one_set),
        );
        group.bench_with_input(BenchmarkId::from_parameter(n), &n, |b, _| {
            b.iter(|| schedule.step(&mut world));
        });
    }
    group.finish();
}

criterion_group!(benches, noop_step, one_set_step);
criterion_main!(benches);
