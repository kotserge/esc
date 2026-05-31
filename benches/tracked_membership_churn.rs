//! Measures the per-tick cost of `World::insert` + `World::remove` churn under two
//! conditions: the component type is tracked or untracked. Through feature 8 a tracked
//! type maintained a per-entity index on every mutation, so the tracked variant paid a
//! real upkeep cost. Feature 10 step 3 derives an entity's tracked components from
//! `signature & tracked_mask` at despawn time and drops that index entirely, so
//! insert/remove now do identical work either way — the delta is expected to collapse
//! to noise (closing the loop in the feature-10 results).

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
