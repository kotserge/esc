//! Measures whether component size affects per-proposal cost.
//!
//! Every `Proposal::set(...)` boxes its payload through `Box<dyn Any + Send + Sync>`.
//! The hypothesis is that the boxing + downcast + HashMap insertion overhead dominates
//! the per-byte memcpy cost, so per-proposal time should be roughly constant across
//! component sizes — at least until allocator fast-paths give out somewhere above the
//! 64-byte mark.
//!
//! Three workloads at the same proposal count (1000), differing only in payload size:
//!   - `marker`: zero-sized struct
//!   - `small`: 8 bytes (one u64)
//!   - `medium`: 64 bytes (eight u64s)
//!
//! Flat (or near-flat) numbers across the three confirm the boxing-dominates hypothesis.
//! A meaningful slope would mean the per-byte work is a significant portion of the cost
//! and motivates revisiting the type-erasure layer.

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

#[derive(Clone, Copy)]
struct Marker;

#[derive(Clone, Copy)]
struct Small(#[allow(dead_code)] u64);

#[derive(Clone, Copy)]
struct Medium(#[allow(dead_code)] [u64; 8]);

fn lww_marker(_c: Option<&Marker>, changes: Changes<Marker>) -> Option<Marker> {
    let mut n = None;
    for ch in changes {
        if let ComponentChange::Set(m) = ch {
            n = Some(m);
        }
    }
    n
}

fn lww_small(_c: Option<&Small>, changes: Changes<Small>) -> Option<Small> {
    let mut n = None;
    for ch in changes {
        if let ComponentChange::Set(s) = ch {
            n = Some(s);
        }
    }
    n
}

fn lww_medium(_c: Option<&Medium>, changes: Changes<Medium>) -> Option<Medium> {
    let mut n = None;
    for ch in changes {
        if let ComponentChange::Set(m) = ch {
            n = Some(m);
        }
    }
    n
}

const N: usize = 1_000;

fn build_marker() -> (World, Schedule) {
    let mut world = World::new()
        .with_component::<Marker>()
        .with_component::<Small>()
        .with_component::<Medium>();
    let ids: Vec<EntityId> = (0..N)
        .map(|_| world.spawn(ComponentBundle::new().with(Marker)))
        .collect();
    let bump = move |_w: &World| ids.iter().map(|&e| Proposal::set(e, Marker)).collect();
    let schedule =
        Schedule::new().with_phase(Phase::new("p").with_reducer(lww_marker).with_system(bump));
    (world, schedule)
}

fn build_small() -> (World, Schedule) {
    let mut world = World::new()
        .with_component::<Marker>()
        .with_component::<Small>()
        .with_component::<Medium>();
    let ids: Vec<EntityId> = (0..N)
        .map(|_| world.spawn(ComponentBundle::new().with(Small(0))))
        .collect();
    let bump = move |_w: &World| {
        ids.iter()
            .map(|&e| Proposal::set(e, Small(1)))
            .collect::<Proposals>()
    };
    let schedule =
        Schedule::new().with_phase(Phase::new("p").with_reducer(lww_small).with_system(bump));
    (world, schedule)
}

fn build_medium() -> (World, Schedule) {
    let mut world = World::new()
        .with_component::<Marker>()
        .with_component::<Small>()
        .with_component::<Medium>();
    let ids: Vec<EntityId> = (0..N)
        .map(|_| world.spawn(ComponentBundle::new().with(Medium([0; 8]))))
        .collect();
    let bump = move |_w: &World| {
        ids.iter()
            .map(|&e| Proposal::set(e, Medium([1; 8])))
            .collect::<Proposals>()
    };
    let schedule =
        Schedule::new().with_phase(Phase::new("p").with_reducer(lww_medium).with_system(bump));
    (world, schedule)
}

fn proposal_allocation_density(c: &mut Criterion) {
    let mut group = c.benchmark_group("proposal_allocation_density");

    group.bench_function(BenchmarkId::from_parameter("marker_0B"), |b| {
        let (mut world, schedule) = build_marker();
        b.iter(|| schedule.step(&mut world));
    });

    group.bench_function(BenchmarkId::from_parameter("small_8B"), |b| {
        let (mut world, schedule) = build_small();
        b.iter(|| schedule.step(&mut world));
    });

    group.bench_function(BenchmarkId::from_parameter("medium_64B"), |b| {
        let (mut world, schedule) = build_medium();
        b.iter(|| schedule.step(&mut world));
    });

    group.finish();
}

criterion_group!(benches, proposal_allocation_density);
criterion_main!(benches);
