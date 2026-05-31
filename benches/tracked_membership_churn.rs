//! Measures the per-tick cost of `World::insert` + `World::remove` churn under two
//! conditions: the component type is tracked (so the per-entity index from feature 8
//! is maintained) or untracked (so no maintenance runs). The delta tells us the
//! ongoing cost the index introduces on the direct-mutation paths.

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

#[derive(Clone, Copy)]
struct Marker;

fn tracked_membership_churn(c: &mut Criterion) {
    let mut group = c.benchmark_group("tracked_membership_churn");
    for &n in &[100usize, 1_000, 10_000] {
        for &tracked in &[false, true] {
            let label = if tracked { "tracked" } else { "untracked" };
            group.bench_with_input(
                BenchmarkId::new(label, n),
                &(n, tracked),
                |b, &(n, tracked)| {
                    let mut world = if tracked {
                        World::new()
                            .with_component::<Marker>()
                            .with_tracked::<Marker>()
                    } else {
                        World::new().with_component::<Marker>()
                    };
                    let ids: Vec<EntityId> = (0..n)
                        .map(|_| world.spawn(ComponentBundle::new()))
                        .collect();
                    b.iter(|| {
                        for &id in &ids {
                            world.insert(id, Marker);
                        }
                        for &id in &ids {
                            world.remove::<Marker>(id);
                        }
                    });
                },
            );
        }
    }
    group.finish();
}

criterion_group!(benches, tracked_membership_churn);
criterion_main!(benches);
