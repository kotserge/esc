use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

#[derive(Clone, Copy)]
struct Marker;

fn lww(_current: Option<&Marker>, changes: Changes<Marker>) -> Option<Marker> {
    let mut next = None;
    for ch in changes {
        if let ComponentChange::Set(m) = ch {
            next = Some(m);
        }
    }
    next
}

fn build_world(n: usize, tracked: bool) -> (World, Vec<EntityId>) {
    let mut world = if tracked {
        World::new()
            .with_component::<Marker>()
            .with_tracked::<Marker>()
    } else {
        World::new().with_component::<Marker>()
    };
    let ids: Vec<EntityId> = (0..n)
        .map(|_| world.spawn(ComponentBundle::new().with(Marker)))
        .collect();
    (world, ids)
}

fn build_schedule(ids: Vec<EntityId>) -> Schedule {
    let bump = move |_w: &World| {
        ids.iter()
            .map(|&e| Proposal::set(e, Marker))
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
