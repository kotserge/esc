//! Guard for `docs/idea/4-codebase-review/` P3/D7: the liveness machinery.
//!
//! Liveness is an alive-bitvec + generation table (two array reads per `exists`;
//! the former `HashSet<EntityId>` cost ~37 ns/probe at N=1M). Two shapes:
//! - `exists` — one `World::exists` per live entity; paid on every add-path
//!   proposal, every event-sourced query candidate, and every proposed despawn.
//! - `scan_all` — the no-`with`-filter query walk over every live entity; must
//!   stay at parity with a dense column walk (and its order is deterministic).
//!
//! Both should scale linearly in N with a flat, single-digit ns/entity factor.

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

#[derive(Clone, Copy)]
struct Body(#[allow(dead_code)] i64);

const SIZES: [usize; 2] = [10_000, 100_000];

fn populate(n: usize) -> (World, Vec<EntityId>) {
    let mut world = World::new().with_component::<Body>();
    let mut ids = Vec::with_capacity(n);
    for i in 0..n {
        ids.push(world.spawn(ComponentBundle::new().with(Body(i as i64))));
    }
    (world, ids)
}

fn exists_probe(c: &mut Criterion) {
    let mut group = c.benchmark_group("entity_liveness/exists");
    for &n in &SIZES {
        let (world, ids) = populate(n);
        group.bench_with_input(BenchmarkId::from_parameter(n), &n, |b, _| {
            b.iter(|| {
                let mut live = 0usize;
                for &e in &ids {
                    live += world.exists(e) as usize;
                }
                live
            });
        });
    }
    group.finish();
}

fn scan_all(c: &mut Criterion) {
    let mut group = c.benchmark_group("entity_liveness/scan_all");
    for &n in &SIZES {
        let (world, _ids) = populate(n);
        group.bench_with_input(BenchmarkId::from_parameter(n), &n, |b, _| {
            b.iter(|| world.query().into_iter().count());
        });
    }
    group.finish();
}

criterion_group!(benches, exists_probe, scan_all);
criterion_main!(benches);
