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

fn build_world(n: usize) -> (World, Vec<EntityId>) {
    let mut world = World::new().with_component::<Marker>();
    let ids: Vec<EntityId> = (0..n)
        .map(|_| world.spawn(ComponentBundle::new().with(Marker)))
        .collect();
    (world, ids)
}

/// One read-only system that writes to a disjoint slice of entities. Disjoint slices keep
/// per-system contributions from colliding at the reducer, so reduce cost stays a fixed
/// denominator across runs.
fn make_system(slice: Vec<EntityId>) -> impl Fn(&World) -> Proposals + Send + Sync + 'static {
    move |_w: &World| slice.iter().map(|&e| Proposal::set(e, Marker)).collect()
}

fn build_phase(parallel: bool, ids: &[EntityId], m: usize) -> Phase {
    let chunk = ids.len() / m;
    let mut phase = Phase::new("tick").with_reducer(lww);
    for i in 0..m {
        let start = i * chunk;
        let end = if i == m - 1 { ids.len() } else { start + chunk };
        phase = phase.with_system(make_system(ids[start..end].to_vec()));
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
