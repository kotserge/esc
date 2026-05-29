use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

// Optional mimalloc global allocator (idea-3 D1), gated by the `mimalloc` feature.
mod common;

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

fn build_world(n: usize) -> (World, Vec<EntityId>) {
    let mut world = World::new();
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
