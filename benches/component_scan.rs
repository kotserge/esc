//! D0 measurement baseline for `docs/idea/3-component-storage-performance`.
//!
//! Isolates the *read/iteration* cost the storage rewrite (idea-3 D2/D3) targets:
//! scanning a query and reading each matched entity's component(s). Per-entity
//! work is a single field add, so wall-clock is dominated by storage access —
//! the boxed, hash-keyed `HashMap<TypeId, HashMap<EntityId, Box<dyn Any>>>`.
//! Parameterised across N so the cache-locality curve is visible (cost per entity
//! steepening as the working set spills L2/L3).
//!
//! The query is iterated directly rather than through `Schedule::step` to isolate
//! storage access from the proposal/reduce/apply pipeline (that path is covered by
//! `phase_step_baseline` and `proposal_allocation_density`).
//!
//! Two shapes:
//! - `single` — one column; baseline iteration + read cost.
//! - `two` — `with::<Position>().with::<Velocity>()`; the multi-column locality
//!   cost archetypes / idea-3 D3 specifically attack.
//!
//! Note: criterion measures wall-clock, not cache-miss or allocation counts. For
//! attribution run this under `perf stat` / `dhat` out of band; the committed
//! bench stays criterion-only per `benches/README.md`.

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

#[derive(Clone, Copy)]
struct Position {
    x: i64,
    y: i64,
}

#[derive(Clone, Copy)]
struct Velocity {
    dx: i64,
    dy: i64,
}

const SIZES: [usize; 3] = [1_000, 10_000, 100_000];

fn single_component_scan(c: &mut Criterion) {
    let mut group = c.benchmark_group("component_scan/single");
    for &n in &SIZES {
        let mut world = World::new()
            .with_component::<Position>()
            .with_component::<Velocity>();
        for i in 0..n {
            world.spawn(ComponentBundle::new().with(Position {
                x: i as i64,
                y: (i as i64) * 2,
            }));
        }
        group.bench_with_input(BenchmarkId::from_parameter(n), &n, |b, _| {
            b.iter(|| {
                let mut acc = 0i64;
                for view in world.query().with::<Position>() {
                    let p = view.get::<Position>().unwrap();
                    acc += p.x + p.y;
                }
                acc
            });
        });
    }
    group.finish();
}

fn two_component_scan(c: &mut Criterion) {
    let mut group = c.benchmark_group("component_scan/two");
    for &n in &SIZES {
        let mut world = World::new()
            .with_component::<Position>()
            .with_component::<Velocity>();
        for i in 0..n {
            world.spawn(
                ComponentBundle::new()
                    .with(Position {
                        x: i as i64,
                        y: (i as i64) * 2,
                    })
                    .with(Velocity { dx: 1, dy: -1 }),
            );
        }
        group.bench_with_input(BenchmarkId::from_parameter(n), &n, |b, _| {
            b.iter(|| {
                let mut acc = 0i64;
                for view in world.query().with::<Position>().with::<Velocity>() {
                    let p = view.get::<Position>().unwrap();
                    let v = view.get::<Velocity>().unwrap();
                    acc += p.x + p.y + v.dx + v.dy;
                }
                acc
            });
        });
    }
    group.finish();
}

criterion_group!(benches, single_component_scan, two_component_scan);
criterion_main!(benches);
