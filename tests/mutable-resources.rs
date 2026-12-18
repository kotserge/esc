//! Mut systems with `&mut R` resources: mutation, arity, the phase lock, duplicate declarations and panic consistency.

use esc::prelude::*;

fn world() -> World {
    World::default().with_component::<Marker>()
}

#[derive(Debug, PartialEq)]
struct Counter(i32);

#[derive(Debug, PartialEq)]
struct Tag(&'static str);

#[derive(Debug, PartialEq)]
struct R1(i32);
#[derive(Debug, PartialEq)]
struct R2(i32);
#[derive(Debug, PartialEq)]
struct R3(i32);
#[derive(Debug, PartialEq)]
struct R4(i32);

#[derive(Debug, PartialEq)]
struct Marker;

// Mut system mutates and reads back via world.resource

#[test]
fn mut_system_mutates_resource() {
    let mut world = world();
    world.insert_resource(Counter(0));

    let bump = |_w: &World, c: &mut Counter| {
        c.0 += 5;
        Proposals::new()
    };

    Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(bump))
        .step(&mut world);

    assert_eq!(world.resource::<Counter>(), Some(&Counter(5)));
}

// Mut system reads OTHER resources via &World

#[test]
fn mut_system_reads_other_resource_via_world() {
    let mut world = world();
    world.insert_resource(Counter(0));
    world.insert_resource(Tag("hello"));

    let copy_tag_len = |w: &World, c: &mut Counter| {
        c.0 = w.resource::<Tag>().unwrap().0.len() as i32;
        Proposals::new()
    };

    Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(copy_tag_len))
        .step(&mut world);

    assert_eq!(world.resource::<Counter>(), Some(&Counter(5)));
}

// Cross-phase: phase B sees phase A's mutation

#[test]
fn phase_b_sees_phase_a_resource_mutation() {
    let mut world = world();
    world.insert_resource(Counter(1));

    let double = |_w: &World, c: &mut Counter| {
        c.0 *= 2;
        Proposals::new()
    };
    let add_ten = |_w: &World, c: &mut Counter| {
        c.0 += 10;
        Proposals::new()
    };

    Schedule::new()
        .with_phase(Phase::new("a").with_mut_system(double))
        .with_phase(Phase::new("b").with_mut_system(add_ten))
        .step(&mut world);

    assert_eq!(world.resource::<Counter>(), Some(&Counter(12)));
}

// Mut system's emitted proposals apply at the phase's apply pass

#[test]
fn mut_system_proposals_apply_at_phase_end() {
    let mut world = world();
    world.insert_resource(Counter(0));
    let entity = world.spawn(ComponentBundle::new());

    let mutate_and_propose = move |_w: &World, c: &mut Counter| {
        c.0 = 42;
        Proposals::from_iter([Proposal::set(entity, Marker)])
    };

    Schedule::new()
        .with_phase(
            Phase::new("tick")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_mut_system(mutate_and_propose),
        )
        .step(&mut world);

    assert_eq!(world.resource::<Counter>(), Some(&Counter(42)));
    assert!(world.contains::<Marker>(entity));
}

// Duplicate &mut R on the same phase panics at registration

#[test]
#[should_panic(expected = "already has a mutable system declaring &mut")]
fn duplicate_mut_registration_panics() {
    let a = |_w: &World, c: &mut Counter| {
        c.0 += 1;
        Proposals::new()
    };
    let b = |_w: &World, c: &mut Counter| {
        c.0 += 1;
        Proposals::new()
    };

    let _ = Phase::new("dup").with_mut_system(a).with_mut_system(b);
}

// Read-only system reading a phase-locked resource panics

#[test]
#[should_panic(expected = "mutably borrowed by phase 'tick'")]
fn read_of_locked_resource_panics() {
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

    Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(bump).with_system(read))
        .step(&mut world);
}

// Two-arity mut system

#[test]
fn two_arity_mut_system() {
    let mut world = world();
    world.insert_resource(R1(0));
    world.insert_resource(R2(0));

    let pair = |_w: &World, a: &mut R1, b: &mut R2| {
        a.0 = 7;
        b.0 = 9;
        Proposals::new()
    };

    Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(pair))
        .step(&mut world);

    assert_eq!(world.resource::<R1>(), Some(&R1(7)));
    assert_eq!(world.resource::<R2>(), Some(&R2(9)));
}

// Four-arity mut system

#[test]
fn four_arity_mut_system() {
    let mut world = world();
    world.insert_resource(R1(0));
    world.insert_resource(R2(0));
    world.insert_resource(R3(0));
    world.insert_resource(R4(0));

    let quad = |_w: &World, a: &mut R1, b: &mut R2, c: &mut R3, d: &mut R4| {
        a.0 = 1;
        b.0 = 2;
        c.0 = 3;
        d.0 = 4;
        Proposals::new()
    };

    Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(quad))
        .step(&mut world);

    assert_eq!(world.resource::<R1>(), Some(&R1(1)));
    assert_eq!(world.resource::<R2>(), Some(&R2(2)));
    assert_eq!(world.resource::<R3>(), Some(&R3(3)));
    assert_eq!(world.resource::<R4>(), Some(&R4(4)));
}

// Duplicate detection covers multi-arity overlap

#[test]
#[should_panic(expected = "already has a mutable system declaring &mut")]
fn multi_arity_overlap_panics() {
    let first = |_w: &World, _a: &mut R1, _b: &mut R2| Proposals::new();
    let second = |_w: &World, _b: &mut R2, _c: &mut R3| Proposals::new();

    let _ = Phase::new("p")
        .with_mut_system(first)
        .with_mut_system(second);
}

// World::resource_mut from outside the schedule

#[test]
fn world_resource_mut_outside_schedule() {
    let mut world = world();
    world.insert_resource(Counter(10));

    let counter = world.resource_mut::<Counter>().unwrap();
    counter.0 = 99;

    assert_eq!(world.resource::<Counter>(), Some(&Counter(99)));
}

// Phase::step in isolation with a mut system

#[test]
fn phase_step_in_isolation_with_mut_system() {
    let mut world = world();
    world.insert_resource(Counter(0));

    let bump = |_w: &World, c: &mut Counter| {
        c.0 += 3;
        Proposals::new()
    };

    Phase::new("solo").with_mut_system(bump).step(&mut world);

    assert_eq!(world.resource::<Counter>(), Some(&Counter(3)));
}

// Missing-resource panic message

#[test]
#[should_panic(expected = "but no such resource is inserted on the world")]
fn missing_resource_panic_message() {
    let mut world = world();
    // intentionally no Counter inserted

    let bump = |_w: &World, c: &mut Counter| {
        c.0 += 1;
        Proposals::new()
    };

    Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(bump))
        .step(&mut world);
}

// Consistency on mut-system panic: resource restored

#[test]
fn consistency_on_mut_system_panic() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let mut world = world();
    world.insert_resource(Counter(7));

    let boom = |_w: &World, _c: &mut Counter| -> Proposals {
        panic!("intentional");
    };

    let schedule = Schedule::new().with_phase(Phase::new("tick").with_mut_system(boom));

    let result = catch_unwind(AssertUnwindSafe(|| schedule.step(&mut world)));
    assert!(result.is_err(), "panic should propagate");
    assert!(
        world.resource::<Counter>().is_some(),
        "Counter must be back on the world after the mut-system panic"
    );
}

// Consistency on read-system panic: lock released

#[test]
fn consistency_on_read_system_panic_releases_lock() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let mut world = world();
    world.insert_resource(R1(0));
    world.insert_resource(R2(0));

    let touch_r1 = |_w: &World, r: &mut R1| {
        r.0 = 1;
        Proposals::new()
    };
    let panicking_read = |_w: &World| -> Proposals { panic!("boom") };

    let first = Schedule::new().with_phase(
        Phase::new("first")
            .with_mut_system(touch_r1)
            .with_system(panicking_read),
    );

    let result = catch_unwind(AssertUnwindSafe(|| first.step(&mut world)));
    assert!(result.is_err());
    assert!(world.resource::<R1>().is_some(), "R1 must be restored");

    // Lock was released - a fresh step on a different mut resource succeeds.
    let touch_r2 = |_w: &World, r: &mut R2| {
        r.0 = 99;
        Proposals::new()
    };
    Schedule::new()
        .with_phase(Phase::new("second").with_mut_system(touch_r2))
        .step(&mut world);
    assert_eq!(world.resource::<R2>(), Some(&R2(99)));
}

// A missing-resource panic restores every resource already taken
#[test]
fn parallel_phase_missing_resource_panic_restores_taken_resources() {
    let mut world = world().with_resource(R1(7));
    // R2 is never inserted.
    let use_r1 = |_w: &World, r1: &mut R1| {
        r1.0 += 1;
        Proposals::new()
    };
    let use_r2 = |_w: &World, _r2: &mut R2| Proposals::new();
    let phase = Phase::new("par")
        .parallel()
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_mut_system(use_r1)
        .with_mut_system(use_r2);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        phase.step(&mut world);
    }));
    assert!(result.is_err(), "the missing R2 must still panic");
    assert!(
        world.resource::<R1>().is_some(),
        "R1 was taken for the first system and must be back on the world"
    );
}

#[test]
fn serial_multi_resource_take_validates_before_removing_any() {
    let mut world = world().with_resource(R1(7));
    // One system declaring both; R2 missing. A partial take would lose R1.
    let use_both = |_w: &World, _r1: &mut R1, _r2: &mut R2| Proposals::new();
    let phase = Phase::new("serial")
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_mut_system(use_both);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        phase.step(&mut world);
    }));
    assert!(result.is_err());
    assert!(
        world.resource::<R1>().is_some(),
        "validation must run before any resource is removed"
    );
}
