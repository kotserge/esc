//! Guard for `docs/idea/4-codebase-review/` P1: event-filtered query candidate
//! selection.
//!
//! An `added::<C>()` / `changed::<C>()` filter does not drive candidate selection —
//! with no `with` filter the query walks **every live entity** and probes the event
//! set per candidate, even when the event set holds a handful of ids. The `bare`
//! shape measures that scan (cost should be ~flat in N once candidates come from
//! the event set; today it is linear in N). The `narrowed` shape — `with::<C>()`
//! ahead of the event filter — approximates the cost an event-driven candidate set
//! would have, because the `C` column is small in this setup.
//!
//! Setup per size: N live entities, exactly 16 of which gained `Ev` last tick
//! (published `added` events).

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

#[derive(Clone, Copy)]
struct Body(#[allow(dead_code)] i64);

#[derive(Clone, Copy)]
struct Ev(#[allow(dead_code)] i64);

const SIZES: [usize; 3] = [1_000, 10_000, 100_000];
const EVENTS: usize = 16;

/// N live entities with `Body`; 16 of them have a published `added` event for `Ev`.
fn world_with_events(n: usize) -> World {
    let mut world = World::new()
        .with_component::<Body>()
        .with_component::<Ev>()
        .with_tracked::<Ev>();
    let mut ids = Vec::with_capacity(n);
    for i in 0..n {
        ids.push(world.spawn(ComponentBundle::new().with(Body(i as i64))));
    }
    let targets: Vec<EntityId> = ids
        .iter()
        .step_by(n / EVENTS)
        .copied()
        .take(EVENTS)
        .collect();
    let set_ev = move |_w: &World| -> Proposals {
        targets.iter().map(|&e| Proposal::set(e, Ev(1))).collect()
    };
    let schedule = Schedule::new().with_phase(
        Phase::new("ev")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(set_ev),
    );
    schedule.step(&mut world);
    world.flush_events(); // publish the 16 added events
    world
}

fn bare_added_scan(c: &mut Criterion) {
    let mut group = c.benchmark_group("event_query_scan/bare");
    for &n in &SIZES {
        let world = world_with_events(n);
        group.bench_with_input(BenchmarkId::from_parameter(n), &n, |b, _| {
            b.iter(|| world.query().added::<Ev>().into_iter().count());
        });
    }
    group.finish();
}

fn narrowed_added_scan(c: &mut Criterion) {
    let mut group = c.benchmark_group("event_query_scan/narrowed");
    for &n in &SIZES {
        let world = world_with_events(n);
        group.bench_with_input(BenchmarkId::from_parameter(n), &n, |b, _| {
            b.iter(|| world.query().with::<Ev>().added::<Ev>().into_iter().count());
        });
    }
    group.finish();
}

criterion_group!(benches, bare_added_scan, narrowed_added_scan);
criterion_main!(benches);
