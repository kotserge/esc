//! Phases within a schedule: ordering, cross-phase visibility, per-phase reducers and direct `Phase::step`.

use esc::prelude::*;

fn world() -> World {
    World::default()
        .with_component::<Marker>()
        .with_component::<Value>()
}
use std::sync::{Arc, Mutex};

#[derive(Debug, PartialEq)]
struct Value(i32);

struct Marker;

#[test]
fn within_phase_systems_run_in_registration_order() {
    let mut world = world();
    let entity = world.spawn(ComponentBundle::new());

    let set_to_one = move |_w: &World| Proposals::from_iter([Proposal::set(entity, Value(1))]);
    let set_to_two = move |_w: &World| Proposals::from_iter([Proposal::set(entity, Value(2))]);

    Schedule::new()
        .with_phase(
            Phase::new("write")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(set_to_one)
                .with_system(set_to_two),
        )
        .step(&mut world);

    assert_eq!(world.get::<Value>(entity), Some(&Value(2)));
}

#[test]
fn phase_b_sees_phase_a_writes() {
    let mut world = world();
    let entity = world.spawn(ComponentBundle::new());

    let write_in_a = move |_w: &World| Proposals::from_iter([Proposal::set(entity, Value(10))]);
    let read_in_b = move |w: &World| {
        let v = w.get::<Value>(entity).unwrap().0;
        Proposals::from_iter([Proposal::set(entity, Value(v * 2))])
    };

    Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(write_in_a),
        )
        .with_phase(
            Phase::new("b")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(read_in_b),
        )
        .step(&mut world);

    assert_eq!(world.get::<Value>(entity), Some(&Value(20)));
}

#[test]
fn phase_b_sees_phase_a_spawn() {
    let mut world = world();
    let observed = Arc::new(Mutex::new(usize::MAX));

    let spawn_in_a =
        |_w: &World| Proposals::from_iter([Proposal::spawn(ComponentBundle::new().with(Marker))]);
    let count_in_b = {
        let observed = Arc::clone(&observed);
        move |w: &World| {
            *observed.lock().unwrap() = w.query().with::<Marker>().into_iter().count();
            Proposals::new()
        }
    };

    Schedule::new()
        .with_phase(Phase::new("a").with_system(spawn_in_a))
        .with_phase(Phase::new("b").with_system(count_in_b))
        .step(&mut world);

    assert_eq!(*observed.lock().unwrap(), 1);
}

#[test]
fn phase_b_sees_phase_a_despawn() {
    let mut world = world();
    let entity = world.spawn(ComponentBundle::new().with(Marker));
    let observed = Arc::new(Mutex::new(usize::MAX));

    let despawn_in_a = move |_w: &World| Proposals::from_iter([Proposal::despawn(entity)]);
    let count_in_b = {
        let observed = Arc::clone(&observed);
        move |w: &World| {
            *observed.lock().unwrap() = w.query().with::<Marker>().into_iter().count();
            Proposals::new()
        }
    };

    Schedule::new()
        .with_phase(Phase::new("a").with_system(despawn_in_a))
        .with_phase(Phase::new("b").with_system(count_in_b))
        .step(&mut world);

    assert_eq!(*observed.lock().unwrap(), 0);
}

fn sum_sets(current: Option<&Value>, changes: Changes<Value>) -> Option<Value> {
    let mut total = current.map(|v| v.0).unwrap_or(0);
    for change in changes {
        match change {
            ComponentChange::Set(v) => total += v.0,
            ComponentChange::Remove => return None,
        }
    }
    Some(Value(total))
}

#[test]
fn per_phase_reducers_are_independent() {
    let mut world = world();
    let entity = world.spawn(ComponentBundle::new());

    let set_in_a = move |_w: &World| {
        Proposals::from_iter([
            Proposal::set(entity, Value(1)),
            Proposal::set(entity, Value(2)),
        ])
    };
    let set_in_b = move |_w: &World| {
        Proposals::from_iter([
            Proposal::set(entity, Value(10)),
            Proposal::set(entity, Value(20)),
        ])
    };

    Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(set_in_a),
        )
        .with_phase(
            Phase::new("b")
                .with_reducer::<Value, _>(sum_sets)
                .with_system(set_in_b),
        )
        .step(&mut world);

    // Phase A resolves to Value(2) under LastWriteWins; phase B sums 2 + 10 + 20 = 32.
    assert_eq!(world.get::<Value>(entity), Some(&Value(32)));
}

#[test]
#[should_panic(expected = "phase 'a'")]
fn missing_reducer_on_phase_a_panics_even_if_phase_b_has_one() {
    let mut world = world();
    let entity = world.spawn(ComponentBundle::new());

    let set_in_a = move |_w: &World| Proposals::from_iter([Proposal::set(entity, Value(1))]);

    Schedule::new()
        .with_phase(Phase::new("a").with_system(set_in_a))
        .with_phase(Phase::new("b").with_default_strategy(DefaultStrategy::LastWriteWins))
        .step(&mut world);
}

#[test]
fn empty_phase_is_a_noop() {
    let mut world = world();
    let entity = world.spawn(ComponentBundle::new());

    let write_in_a = move |_w: &World| Proposals::from_iter([Proposal::set(entity, Value(7))]);
    let double_in_b = move |w: &World| {
        let v = w.get::<Value>(entity).unwrap().0;
        Proposals::from_iter([Proposal::set(entity, Value(v * 2))])
    };

    Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(write_in_a),
        )
        .with_phase(Phase::new("empty"))
        .with_phase(
            Phase::new("b")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(double_in_b),
        )
        .step(&mut world);

    assert_eq!(world.get::<Value>(entity), Some(&Value(14)));
}

#[test]
fn cloned_phase_executes_each_registration() {
    let mut world = world();
    let entity = world.spawn(ComponentBundle::new().with(Value(0)));

    let increment = move |w: &World| {
        let v = w.get::<Value>(entity).unwrap().0;
        Proposals::from_iter([Proposal::set(entity, Value(v + 1))])
    };

    let inc_phase = Phase::new("inc")
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_system(increment);

    Schedule::new()
        .with_phase(inc_phase.clone())
        .with_phase(inc_phase)
        .step(&mut world);

    assert_eq!(world.get::<Value>(entity), Some(&Value(2)));
}

#[test]
fn phase_step_can_be_called_without_a_schedule() {
    let mut world = world();
    let entity = world.spawn(ComponentBundle::new());

    let write = move |_w: &World| Proposals::from_iter([Proposal::set(entity, Value(42))]);

    let phase = Phase::new("solo")
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_system(write);

    phase.step(&mut world);

    assert_eq!(world.get::<Value>(entity), Some(&Value(42)));
}

// The missing-reducer panic fires before any despawn or write applies
#[test]
fn missing_reducer_panics_before_despawns_or_writes_apply() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new().with(Value(0)));
    let victim = world.spawn(ComponentBundle::new());

    // Value has a reducer; Marker does not, and there is no default strategy.
    let propose = move |_w: &World| {
        Proposals::from_iter([
            Proposal::set(e, Value(5)),
            Proposal::set(e, Marker),
            Proposal::despawn(victim),
        ])
    };
    let phase = Phase::new("p").with_reducer(sum_sets).with_system(propose);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        phase.step(&mut world);
    }));
    assert!(
        result.is_err(),
        "Marker has no reducer and no default: panic"
    );
    assert_eq!(
        world.get::<Value>(e),
        Some(&Value(0)),
        "no component write may have been applied"
    );
    assert!(
        world.exists(victim),
        "no despawn may have been applied before the panic"
    );
}
