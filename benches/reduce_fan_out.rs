use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;
use std::hint::black_box;

#[derive(Clone, Copy)]
struct Value(u64);

/// Deliberately heavy reducer — runs ~1000 iterations of cheap arithmetic per change so
/// per-group wall-clock is large enough to make the parallel-reduce cliff observable.
/// `black_box` prevents the optimizer from folding the synthetic loop into a constant.
fn heavy(_current: Option<&Value>, changes: Changes<Value>) -> Option<Value> {
    let mut acc: u64 = 0;
    for ch in changes {
        if let ComponentChange::Set(v) = ch {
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
    let mut world = World::new().with_component::<Value>();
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
            let label = if parallel {
                "parallel_reduce"
            } else {
                "serial"
            };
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
