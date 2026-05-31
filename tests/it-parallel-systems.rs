use esc::prelude::*;

fn world() -> World {
    World::default()
        .with_component::<A>()
        .with_component::<B>()
        .with_component::<C>()
        .with_component::<D>()
        .with_component::<Sum>()
        .with_component::<Counter>()
        .with_component::<Other>()
}
use std::panic::{AssertUnwindSafe, catch_unwind};

#[derive(Debug, PartialEq, Clone, Copy)]
struct A(i32);
#[derive(Debug, PartialEq, Clone, Copy)]
struct B(i32);
#[derive(Debug, PartialEq, Clone, Copy)]
struct C(i32);
#[derive(Debug, PartialEq, Clone, Copy)]
struct D(i32);

#[derive(Debug, PartialEq, Clone, Copy)]
struct Sum(i32);

#[derive(Debug, PartialEq)]
struct Counter(i32);
#[derive(Debug, PartialEq)]
struct Other(i32);

fn sum_reducer(current: Option<&Sum>, changes: Changes<Sum>) -> Option<Sum> {
    let base = current.copied().unwrap_or(Sum(0)).0;
    let total = changes.into_iter().fold(base, |acc, change| match change {
        ComponentChange::Set(s) => acc + s.0,
        ComponentChange::Remove => acc,
    });
    Some(Sum(total))
}

// 1 — Cross-mode equivalence (systems-only parallel)

#[test]
fn parallel_systems_match_serial_end_state() {
    fn build_world() -> (World, [EntityId; 4]) {
        let mut world = world();
        let e0 = world.spawn(ComponentBundle::new());
        let e1 = world.spawn(ComponentBundle::new());
        let e2 = world.spawn(ComponentBundle::new());
        let e3 = world.spawn(ComponentBundle::new());
        (world, [e0, e1, e2, e3])
    }

    let (mut serial_world, ids) = build_world();
    let [e0, e1, e2, e3] = ids;

    let set_a = move |_w: &World| Proposals::from_iter([Proposal::set(e0, A(7))]);
    let set_b = move |_w: &World| Proposals::from_iter([Proposal::set(e1, B(11))]);
    let set_c = move |_w: &World| Proposals::from_iter([Proposal::set(e2, C(13))]);
    let set_d = move |_w: &World| Proposals::from_iter([Proposal::set(e3, D(17))]);

    Phase::new("p")
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_system(set_a)
        .with_system(set_b)
        .with_system(set_c)
        .with_system(set_d)
        .step(&mut serial_world);

    let (mut parallel_world, _) = build_world();
    Phase::new("p")
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_system(set_a)
        .with_system(set_b)
        .with_system(set_c)
        .with_system(set_d)
        .parallel()
        .step(&mut parallel_world);

    assert_eq!(serial_world.get::<A>(e0), parallel_world.get::<A>(e0));
    assert_eq!(serial_world.get::<B>(e1), parallel_world.get::<B>(e1));
    assert_eq!(serial_world.get::<C>(e2), parallel_world.get::<C>(e2));
    assert_eq!(serial_world.get::<D>(e3), parallel_world.get::<D>(e3));
}

// 2 — Parallel with mut system (Path X: mut runs concurrently with reads)

#[test]
fn parallel_mut_and_reads_both_apply() {
    let mut world = world();
    world.insert_resource(Counter(0));
    let e = world.spawn(ComponentBundle::new());

    let bump = |_w: &World, c: &mut Counter| {
        c.0 += 1;
        Proposals::new()
    };
    let set_a = move |_w: &World| Proposals::from_iter([Proposal::set(e, A(42))]);
    let set_b = move |_w: &World| Proposals::from_iter([Proposal::set(e, B(99))]);

    Phase::new("p")
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_mut_system(bump)
        .with_system(set_a)
        .with_system(set_b)
        .parallel()
        .step(&mut world);

    assert_eq!(world.resource::<Counter>(), Some(&Counter(1)));
    assert_eq!(world.get::<A>(e), Some(&A(42)));
    assert_eq!(world.get::<B>(e), Some(&B(99)));
}

// 3 — Lock fires in parallel mode the same way it fires in serial mode

#[test]
#[should_panic(expected = "mutably borrowed by phase 'tick'")]
fn parallel_mode_lock_still_panics_on_locked_resource_read() {
    let mut world = world();
    world.insert_resource(Counter(0));

    let bump = |_w: &World, c: &mut Counter| {
        c.0 += 1;
        Proposals::new()
    };
    let read = |w: &World| {
        let _ = w.resource::<Counter>().unwrap();
        Proposals::new()
    };

    Phase::new("tick")
        .with_mut_system(bump)
        .with_system(read)
        .parallel()
        .step(&mut world);
}

// 4 — Order-independent reducer: serial and parallel give the same result; parallel is
//     stable across many runs.

#[test]
fn order_independent_reducer_equivalence() {
    fn build_world() -> (World, EntityId) {
        let mut world = world();
        let e = world.spawn(ComponentBundle::new().with(Sum(0)));
        (world, e)
    }

    let add_one = |w: &World| {
        Proposals::from_iter(
            w.query()
                .with::<Sum>()
                .into_iter()
                .map(|view| Proposal::set(view.id(), Sum(1))),
        )
    };
    let add_two = |w: &World| {
        Proposals::from_iter(
            w.query()
                .with::<Sum>()
                .into_iter()
                .map(|view| Proposal::set(view.id(), Sum(2))),
        )
    };
    let add_three = |w: &World| {
        Proposals::from_iter(
            w.query()
                .with::<Sum>()
                .into_iter()
                .map(|view| Proposal::set(view.id(), Sum(3))),
        )
    };

    let (mut serial_world, serial_e) = build_world();
    Phase::new("p")
        .with_reducer(sum_reducer)
        .with_system(add_one)
        .with_system(add_two)
        .with_system(add_three)
        .step(&mut serial_world);
    let serial_total = serial_world.get::<Sum>(serial_e).copied().unwrap();
    assert_eq!(serial_total, Sum(6));

    for _ in 0..50 {
        let (mut parallel_world, parallel_e) = build_world();
        Phase::new("p")
            .with_reducer(sum_reducer)
            .with_system(add_one)
            .with_system(add_two)
            .with_system(add_three)
            .parallel()
            .step(&mut parallel_world);
        assert_eq!(parallel_world.get::<Sum>(parallel_e).copied(), Some(Sum(6)));
    }
}

// 5 — Path-X panic safety: one of two mut systems panics; both resources are restored.

#[test]
fn parallel_mut_panic_restores_all_resources_and_releases_lock() {
    let mut world = world();
    world.insert_resource(Counter(0));
    world.insert_resource(Other(0));

    let touch_counter = |_w: &World, c: &mut Counter| {
        c.0 = 1;
        Proposals::new()
    };
    let boom = |_w: &World, _o: &mut Other| -> Proposals { panic!("intentional") };

    let phase = Phase::new("crash")
        .with_mut_system(touch_counter)
        .with_mut_system(boom)
        .parallel();

    let result = catch_unwind(AssertUnwindSafe(|| phase.step(&mut world)));
    assert!(result.is_err(), "panic should propagate");

    // Both resources are back on the world (values may reflect partial mutation; we
    // only assert structural restoration per the D16 invariant).
    assert!(world.resource::<Counter>().is_some());
    assert!(world.resource::<Other>().is_some());

    // Lock released — a fresh step on a non-conflicting resource works.
    let bump_counter = |_w: &World, c: &mut Counter| {
        c.0 = 99;
        Proposals::new()
    };
    Phase::new("after")
        .with_mut_system(bump_counter)
        .step(&mut world);
    assert_eq!(world.resource::<Counter>(), Some(&Counter(99)));
}

// 6 — Phase::parallel() is idempotent.

#[test]
fn parallel_is_idempotent() {
    let mut world_a = world();
    let mut world_b = world();
    let ea = world_a.spawn(ComponentBundle::new());
    let eb = world_b.spawn(ComponentBundle::new());

    let set_a = move |_w: &World| Proposals::from_iter([Proposal::set(ea, A(5))]);
    let set_b = move |_w: &World| Proposals::from_iter([Proposal::set(eb, A(5))]);

    Phase::new("once")
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_system(set_a)
        .parallel()
        .step(&mut world_a);

    Phase::new("twice")
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_system(set_b)
        .parallel()
        .parallel()
        .step(&mut world_b);

    assert_eq!(world_a.get::<A>(ea), world_b.get::<A>(eb));
    assert_eq!(world_a.get::<A>(ea), Some(&A(5)));
}

// 7 — All four combinations of parallel / parallel_reduce produce the same end state.

#[test]
fn parallel_reduce_combinations_equivalence() {
    fn run(parallel: bool, parallel_reduce: bool) -> Option<Sum> {
        let mut world = world();
        let e = world.spawn(ComponentBundle::new().with(Sum(0)));

        let s1 = move |_w: &World| Proposals::from_iter([Proposal::set(e, Sum(1))]);
        let s2 = move |_w: &World| Proposals::from_iter([Proposal::set(e, Sum(10))]);
        let s3 = move |_w: &World| Proposals::from_iter([Proposal::set(e, Sum(100))]);

        let mut phase = Phase::new("p")
            .with_reducer(sum_reducer)
            .with_system(s1)
            .with_system(s2)
            .with_system(s3);
        if parallel {
            phase = phase.parallel();
        }
        if parallel_reduce {
            phase = phase.parallel_reduce();
        }
        phase.step(&mut world);
        world.get::<Sum>(e).copied()
    }

    let baseline = run(false, false);
    assert_eq!(baseline, Some(Sum(111)));
    assert_eq!(run(true, false), baseline);
    assert_eq!(run(false, true), baseline);
    assert_eq!(run(true, true), baseline);
}

// 8 — Phase::parallel_reduce() is idempotent.

#[test]
fn parallel_reduce_is_idempotent() {
    fn end_state(extra: bool) -> Option<Sum> {
        let mut world = world();
        let e = world.spawn(ComponentBundle::new().with(Sum(0)));
        let add = move |_w: &World| Proposals::from_iter([Proposal::set(e, Sum(3))]);
        let mut phase = Phase::new("p")
            .with_reducer(sum_reducer)
            .with_system(add)
            .parallel_reduce();
        if extra {
            phase = phase.parallel_reduce();
        }
        phase.step(&mut world);
        world.get::<Sum>(e).copied()
    }

    assert_eq!(end_state(false), end_state(true));
    assert_eq!(end_state(false), Some(Sum(3)));
}
