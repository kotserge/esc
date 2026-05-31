use criterion::{BatchSize, BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

// Ten distinct component types so the bench can register a variable number of tracked
// types on the world. Every pre-spawned entity carries all tracked types so the despawn
// loop hits the worst case: per-despawn × per-tracked-type set insertion.
#[derive(Clone, Copy)]
struct C0;
#[derive(Clone, Copy)]
struct C1;
#[derive(Clone, Copy)]
struct C2;
#[derive(Clone, Copy)]
struct C3;
#[derive(Clone, Copy)]
struct C4;
#[derive(Clone, Copy)]
struct C5;
#[derive(Clone, Copy)]
struct C6;
#[derive(Clone, Copy)]
struct C7;
#[derive(Clone, Copy)]
struct C8;
#[derive(Clone, Copy)]
struct C9;

fn build_world(n_entities: usize, n_tracked: usize) -> (World, Vec<EntityId>) {
    let mut world = World::new()
        .with_component::<C0>()
        .with_component::<C1>()
        .with_component::<C2>()
        .with_component::<C3>()
        .with_component::<C4>()
        .with_component::<C5>()
        .with_component::<C6>()
        .with_component::<C7>()
        .with_component::<C8>()
        .with_component::<C9>();
    if n_tracked >= 1 {
        world.track::<C0>();
    }
    if n_tracked >= 2 {
        world.track::<C1>();
    }
    if n_tracked >= 3 {
        world.track::<C2>();
    }
    if n_tracked >= 4 {
        world.track::<C3>();
    }
    if n_tracked >= 5 {
        world.track::<C4>();
    }
    if n_tracked >= 6 {
        world.track::<C5>();
    }
    if n_tracked >= 7 {
        world.track::<C6>();
    }
    if n_tracked >= 8 {
        world.track::<C7>();
    }
    if n_tracked >= 9 {
        world.track::<C8>();
    }
    if n_tracked >= 10 {
        world.track::<C9>();
    }

    let ids: Vec<EntityId> = (0..n_entities)
        .map(|_| {
            let mut bundle = ComponentBundle::new();
            if n_tracked >= 1 {
                bundle = bundle.with(C0);
            }
            if n_tracked >= 2 {
                bundle = bundle.with(C1);
            }
            if n_tracked >= 3 {
                bundle = bundle.with(C2);
            }
            if n_tracked >= 4 {
                bundle = bundle.with(C3);
            }
            if n_tracked >= 5 {
                bundle = bundle.with(C4);
            }
            if n_tracked >= 6 {
                bundle = bundle.with(C5);
            }
            if n_tracked >= 7 {
                bundle = bundle.with(C6);
            }
            if n_tracked >= 8 {
                bundle = bundle.with(C7);
            }
            if n_tracked >= 9 {
                bundle = bundle.with(C8);
            }
            if n_tracked >= 10 {
                bundle = bundle.with(C9);
            }
            world.spawn(bundle)
        })
        .collect();
    (world, ids)
}

fn build_despawn_schedule(ids: Vec<EntityId>) -> Schedule {
    let despawn_all = move |_w: &World| ids.iter().map(|&e| Proposal::despawn(e)).collect();
    Schedule::new().with_phase(
        Phase::new("tick")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(despawn_all),
    )
}

fn spawn_despawn_churn(c: &mut Criterion) {
    let mut group = c.benchmark_group("spawn_despawn_churn");
    for &n_entities in &[100usize, 1_000] {
        for &n_tracked in &[1usize, 5, 10] {
            let id_label = format!("entities_{n_entities}/tracked_{n_tracked}");
            group.bench_with_input(
                BenchmarkId::from_parameter(&id_label),
                &(n_entities, n_tracked),
                |b, &(n_entities, n_tracked)| {
                    b.iter_batched(
                        || {
                            let (world, ids) = build_world(n_entities, n_tracked);
                            let schedule = build_despawn_schedule(ids);
                            (world, schedule)
                        },
                        |(mut world, schedule)| {
                            schedule.step(&mut world);
                        },
                        BatchSize::SmallInput,
                    );
                },
            );
        }
    }
    group.finish();
}

criterion_group!(benches, spawn_despawn_churn);
criterion_main!(benches);
