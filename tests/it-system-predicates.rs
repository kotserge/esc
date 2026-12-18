//! `SystemExt::when` predicates: gating, nesting, per-tick toggling and parallel phases.

use esc::prelude::*;

fn world() -> World {
    World::default().with_component::<Counter>()
}
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, PartialEq, Clone, Copy)]
struct Counter(i32);

struct Paused;

// 1 - predicate true: wrapped system runs and contributes proposals

#[test]
fn predicate_true_runs_inner_system() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new());

    let set_counter = move |_w: &World| Proposals::from_iter([Proposal::set(e, Counter(5))]);
    let always_true = |_w: &World| true;

    Schedule::new()
        .with_phase(
            Phase::new("tick")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(set_counter.when(always_true)),
        )
        .step(&mut world);

    assert_eq!(world.get::<Counter>(e), Some(&Counter(5)));
}

// 2 - predicate false: wrapped system's body is not called, no proposals

#[test]
fn predicate_false_skips_inner_system_body() {
    let mut world = world();
    world.insert_resource(Paused);
    let e = world.spawn(ComponentBundle::new());

    static CALLED: AtomicUsize = AtomicUsize::new(0);
    let set_counter = move |_w: &World| {
        CALLED.fetch_add(1, Ordering::Relaxed);
        Proposals::from_iter([Proposal::set(e, Counter(5))])
    };
    let unpaused = |w: &World| w.resource::<Paused>().is_none();

    Schedule::new()
        .with_phase(
            Phase::new("tick")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(set_counter.when(unpaused)),
        )
        .step(&mut world);

    assert_eq!(
        CALLED.load(Ordering::Relaxed),
        0,
        "inner body must not run when predicate is false"
    );
    assert!(world.get::<Counter>(e).is_none());
}

// 3 - composes: .when().when() runs only when both predicates pass

#[test]
fn nested_when_requires_all_predicates_true() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new());

    let set_counter = move |_w: &World| Proposals::from_iter([Proposal::set(e, Counter(7))]);
    let always_true = |_w: &World| true;
    let always_false = |_w: &World| false;

    Schedule::new()
        .with_phase(
            Phase::new("tick")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(set_counter.when(always_true).when(always_false)),
        )
        .step(&mut world);

    assert!(world.get::<Counter>(e).is_none(), "outer false must skip");

    Schedule::new()
        .with_phase(
            Phase::new("tick")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(set_counter.when(always_true).when(always_true)),
        )
        .step(&mut world);

    assert_eq!(world.get::<Counter>(e), Some(&Counter(7)));
}

// 4 - toggling the predicate between ticks alternates runs

#[test]
fn predicate_toggles_per_tick() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new().with(Counter(0)));

    let bump = move |w: &World| {
        let next = w.get::<Counter>(e).copied().unwrap_or(Counter(0)).0 + 1;
        Proposals::from_iter([Proposal::set(e, Counter(next))])
    };
    let when_even = move |w: &World| w.get::<Counter>(e).copied().unwrap_or(Counter(0)).0 % 2 == 0;
    let schedule = Schedule::new().with_phase(
        Phase::new("tick")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(bump.when(when_even)),
    );

    // Counter starts at 0 (even) -> bump runs -> 1.
    schedule.step(&mut world);
    assert_eq!(world.get::<Counter>(e), Some(&Counter(1)));

    // Counter is 1 (odd) -> bump skipped -> still 1.
    schedule.step(&mut world);
    assert_eq!(world.get::<Counter>(e), Some(&Counter(1)));

    // Counter is 1 (odd) again -> skipped.
    schedule.step(&mut world);
    assert_eq!(world.get::<Counter>(e), Some(&Counter(1)));
}

// 5 - composes with Phase::parallel(): predicate fires per-system in parallel mode

#[test]
fn composes_with_parallel() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new());

    let set_a = move |_w: &World| Proposals::from_iter([Proposal::set(e, Counter(1))]);
    let set_b = move |_w: &World| Proposals::from_iter([Proposal::set(e, Counter(2))]);
    let always_false = |_w: &World| false;

    // set_b is gated off, so set_a's write stands instead of LastWriteWins taking set_b's.
    Schedule::new()
        .with_phase(
            Phase::new("tick")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(set_a)
                .with_system(set_b.when(always_false))
                .parallel(),
        )
        .step(&mut world);

    assert_eq!(world.get::<Counter>(e), Some(&Counter(1)));
}
