//! Guard for `docs/idea/4-codebase-review/` P4/D5: the `TypeId → ComponentId`
//! resolution paid by every typed access that names `C` off the candidate fast path
//! (`World::get`, `EntityView::get` of a non-candidate type, `contains`).
//!
//! The registry is a `Vec` sorted by `TypeId`, binary-searched. Two shapes:
//! - `few_types` — 4 registered types, the typical small simulation.
//! - `max_types` — 64 registered types, the registry's worst case (must stay at
//!   least at parity with the old `HashMap` probe, ~15 ns/get).
//!
//! Each iteration sums 10k non-candidate `get`s through a two-column scan, so the
//! number reflects the access path a real multi-component system pays.

use criterion::{Criterion, criterion_group, criterion_main};
use esc::prelude::*;

#[derive(Clone, Copy)]
struct Candidate(#[allow(dead_code)] i64);
#[derive(Clone, Copy)]
struct Other(i64);

#[derive(Clone, Copy)]
struct Slot<const N: usize>(#[allow(dead_code)] i64);

macro_rules! register_slots {
    ($w:expr, $($n:literal),+) => { $( $w.register::<Slot<$n>>(); )+ };
}

fn populate(n: usize, max_types: bool) -> World {
    let mut world = World::new()
        .with_component::<Candidate>()
        .with_component::<Other>();
    if max_types {
        register_slots!(
            world, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21,
            22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43,
            44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61
        );
    } else {
        world.register::<Slot<0>>();
        world.register::<Slot<1>>();
    }
    for i in 0..n {
        let v = i as i64;
        world.spawn(ComponentBundle::new().with(Candidate(v)).with(Other(v)));
    }
    world
}

fn non_candidate_get(c: &mut Criterion) {
    let mut group = c.benchmark_group("registry_lookup");
    const N: usize = 10_000;
    for (label, max_types) in [("few_types", false), ("max_types", true)] {
        let world = populate(N, max_types);
        group.bench_function(label, |b| {
            b.iter(|| {
                let mut sum = 0i64;
                for view in world.query().with::<Candidate>() {
                    sum += view.get::<Other>().unwrap().0;
                }
                sum
            });
        });
    }
    group.finish();
}

criterion_group!(benches, non_candidate_get);
criterion_main!(benches);
