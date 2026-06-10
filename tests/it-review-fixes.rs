//! Regression tests for the bugs and contract fixes from the idea-4 codebase review
//! (`docs/idea/4-codebase-review/`): B1–B4, L2, L3, L4, and the P1 liveness guard.
//! Each test is the review's repro sketch, asserting the *fixed* behavior.

use esc::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Pos(i32, i32);

#[derive(Debug, Clone, Copy, PartialEq)]
struct Vel(i32, i32);

fn last_write_wins<C: Send + Sync + 'static>(_c: Option<&C>, changes: Changes<C>) -> Option<C> {
    let mut next = None;
    for change in changes {
        if let ComponentChange::Set(value) = change {
            next = Some(value);
        }
    }
    next
}

// --- B1: `added` / `changed` stay disjoint across phases within one tick ---

#[test]
fn added_then_set_again_in_a_later_phase_stays_added_only() {
    let mut world = World::new().with_component::<Pos>().with_tracked::<Pos>();
    let e = world.spawn(ComponentBundle::new());

    let set_a = move |_w: &World| Proposals::from_iter([Proposal::set(e, Pos(1, 1))]);
    let set_b = move |_w: &World| Proposals::from_iter([Proposal::set(e, Pos(2, 2))]);
    let schedule = Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_reducer(last_write_wins::<Pos>)
                .with_system(set_a),
        )
        .with_phase(
            Phase::new("b")
                .with_reducer(last_write_wins::<Pos>)
                .with_system(set_b),
        );

    schedule.step(&mut world);

    let added: Vec<_> = world
        .query()
        .pending()
        .added::<Pos>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    let changed: Vec<_> = world
        .query()
        .pending()
        .changed::<Pos>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert_eq!(added, vec![e], "the entity gained Pos this tick: added");
    assert!(
        changed.is_empty(),
        "a same-tick re-set must not also mark it changed"
    );

    // The published window after the flush is disjoint too.
    schedule.step(&mut world);
    let added: Vec<_> = world
        .query()
        .added::<Pos>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    let changed: Vec<_> = world
        .query()
        .changed::<Pos>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert!(added.contains(&e));
    assert!(!changed.contains(&e));
}

#[test]
fn changed_then_removed_then_reset_in_one_tick_stays_changed_only() {
    let mut world = World::new().with_component::<Pos>().with_tracked::<Pos>();
    let e = world.spawn(ComponentBundle::new().with(Pos(0, 0)));

    let set_a = move |_w: &World| Proposals::from_iter([Proposal::set(e, Pos(1, 1))]);
    let remove_b = move |_w: &World| Proposals::from_iter([Proposal::remove::<Pos>(e)]);
    let set_c = move |_w: &World| Proposals::from_iter([Proposal::set(e, Pos(2, 2))]);
    let schedule = Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_reducer(last_write_wins::<Pos>)
                .with_system(set_a),
        )
        .with_phase(
            Phase::new("b")
                .with_reducer(last_write_wins::<Pos>)
                .with_system(remove_b),
        )
        .with_phase(
            Phase::new("c")
                .with_reducer(last_write_wins::<Pos>)
                .with_system(set_c),
        );

    schedule.step(&mut world);

    let added: Vec<_> = world
        .query()
        .pending()
        .added::<Pos>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    let changed: Vec<_> = world
        .query()
        .pending()
        .changed::<Pos>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert!(
        added.is_empty(),
        "the entity had Pos before the tick: never added"
    );
    assert_eq!(changed, vec![e]);
    // The transient loss stays visible to `removed` readers (documented overlap).
    assert!(world.pending().removed::<Pos>().any(|id| id == e));
}

// --- B2 + L2: despawn proposals for non-live targets are dropped before events ---

#[test]
fn despawn_proposal_for_dead_entity_records_no_phantom_events() {
    let mut world = World::new().with_component::<Pos>().with_tracked::<Pos>();
    let dead = world.spawn(ComponentBundle::new().with(Pos(0, 0)));
    world.despawn(dead); // dead before the tick starts

    let propose = move |_w: &World| Proposals::from_iter([Proposal::despawn(dead)]);
    let schedule = Schedule::new().instrumented().with_phase(
        Phase::new("p")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(propose),
    );
    let report = schedule.step(&mut world);

    assert!(
        world.pending().despawned().next().is_none(),
        "a no-op despawn must not publish a despawned event"
    );
    assert!(
        world.pending().removed::<Pos>().next().is_none(),
        "a no-op despawn must not publish removed events"
    );
    assert_eq!(
        report.phase("p").unwrap().despawns(),
        0,
        "the report counts entities actually despawned, not proposals (L2)"
    );
}

#[test]
fn stale_despawn_proposal_does_not_borrow_the_recycled_occupants_signature() {
    let mut world = World::new().with_component::<Pos>().with_tracked::<Pos>();
    let stale = world.spawn(ComponentBundle::new().with(Pos(0, 0)));
    world.despawn(stale);
    // Reuses the index with a bumped generation and holds tracked Pos.
    let occupant = world.spawn(ComponentBundle::new().with(Pos(9, 9)));

    let propose = move |_w: &World| Proposals::from_iter([Proposal::despawn(stale)]);
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(propose),
    );
    schedule.step(&mut world);

    assert!(
        world.exists(occupant),
        "the live occupant must be untouched"
    );
    assert!(
        world.pending().removed::<Pos>().next().is_none(),
        "no phantom removed events derived from the occupant's signature"
    );
    assert!(world.pending().despawned().next().is_none());
}

// --- B3: a missing-resource panic must not lose other resources ---

struct ResA(u32);
struct ResB;

#[test]
fn parallel_phase_missing_resource_panic_restores_taken_resources() {
    let mut world = World::new().with_resource(ResA(7));
    // ResB is never inserted.
    let use_a = |_w: &World, a: &mut ResA| {
        a.0 += 1;
        Proposals::new()
    };
    let use_b = |_w: &World, _b: &mut ResB| Proposals::new();
    let phase = Phase::new("par")
        .parallel()
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_mut_system(use_a)
        .with_mut_system(use_b);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        phase.step(&mut world);
    }));
    assert!(result.is_err(), "the missing ResB must still panic");
    assert!(
        world.resource::<ResA>().is_some(),
        "ResA was taken for the first system and must be back on the world"
    );
}

#[test]
fn serial_multi_resource_take_validates_before_removing_any() {
    let mut world = World::new().with_resource(ResA(7));
    // One system declaring both; ResB missing. A partial take would lose ResA.
    let use_both = |_w: &World, _a: &mut ResA, _b: &mut ResB| Proposals::new();
    let phase = Phase::new("serial")
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_mut_system(use_both);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        phase.step(&mut world);
    }));
    assert!(result.is_err());
    assert!(
        world.resource::<ResA>().is_some(),
        "validation must run before any resource is removed"
    );
}

// --- B4: `World::insert` rejects stale ids instead of corrupting the occupant ---

#[test]
#[should_panic(expected = "despawned or never-spawned entity")]
fn insert_with_stale_id_panics() {
    let mut world = World::new().with_component::<Pos>();
    let e0 = world.spawn(ComponentBundle::new().with(Pos(0, 0)));
    world.despawn(e0);
    let _e1 = world.spawn(ComponentBundle::new().with(Pos(1, 1))); // index reuse
    world.insert(e0, Pos(99, 99)); // must panic, not corrupt e1's storage
}

// --- L3: the missing-reducer panic fires before any mutation ---

#[test]
fn missing_reducer_panics_before_despawns_or_writes_apply() {
    let mut world = World::new().with_component::<Pos>().with_component::<Vel>();
    let e = world.spawn(ComponentBundle::new().with(Pos(0, 0)));
    let victim = world.spawn(ComponentBundle::new());

    // Pos has a reducer; Vel does not, and there is no default strategy.
    let propose = move |_w: &World| {
        Proposals::from_iter([
            Proposal::set(e, Pos(5, 5)),
            Proposal::set(e, Vel(1, 1)),
            Proposal::despawn(victim),
        ])
    };
    let phase = Phase::new("p")
        .with_reducer(last_write_wins::<Pos>)
        .with_system(propose);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        phase.step(&mut world);
    }));
    assert!(result.is_err(), "Vel has no reducer and no default: panic");
    assert_eq!(
        world.get::<Pos>(e),
        Some(&Pos(0, 0)),
        "no component write may have been applied"
    );
    assert!(
        world.exists(victim),
        "no despawn may have been applied before the panic"
    );
}

// --- L4: a reducer for a type the world never registered is a programming error ---

#[test]
#[should_panic(expected = "not registered on the world")]
fn reducer_for_unregistered_type_panics_at_step() {
    let mut world = World::new().with_component::<Pos>();
    world.spawn(ComponentBundle::new().with(Pos(0, 0)));
    // Vel is never registered on this world.
    let phase = Phase::new("p")
        .with_reducer(last_write_wins::<Vel>)
        .with_system(|_w: &World| Proposals::new());
    phase.step(&mut world);
}

// --- P1: event-sourced query candidates are filtered for liveness ---

#[test]
fn event_query_skips_entities_despawned_after_the_event() {
    let mut world = World::new().with_component::<Pos>().with_tracked::<Pos>();
    let e1 = world.spawn(ComponentBundle::new());
    let e2 = world.spawn(ComponentBundle::new());

    let set_both = move |_w: &World| {
        Proposals::from_iter([Proposal::set(e1, Pos(1, 1)), Proposal::set(e2, Pos(2, 2))])
    };
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_reducer(last_write_wins::<Pos>)
            .with_system(set_both),
    );
    schedule.step(&mut world); // records `added` for both
    world.flush_events(); // publish

    let added: Vec<_> = world
        .query()
        .added::<Pos>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert_eq!(added.len(), 2);

    // Despawn one after the events were published; the event set still holds its id.
    world.despawn(e1);
    let added: Vec<_> = world
        .query()
        .added::<Pos>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert_eq!(added, vec![e2], "dead ids in the event set must not match");
}

// --- P9: spawn-proposal lifecycle events are intact after the no-collect rework ---

#[test]
fn spawn_proposal_records_spawned_and_tracked_added_events() {
    let mut world = World::new()
        .with_component::<Pos>()
        .with_component::<Vel>()
        .with_tracked::<Pos>();

    let spawn = |_w: &World| {
        Proposals::from_iter([Proposal::spawn(
            ComponentBundle::new().with(Pos(1, 1)).with(Vel(0, 0)),
        )])
    };
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(spawn),
    );
    schedule.step(&mut world);

    let spawned: Vec<_> = world.pending().spawned().collect();
    assert_eq!(spawned.len(), 1);
    let newborn = spawned[0];
    assert!(
        world
            .query()
            .pending()
            .added::<Pos>()
            .into_iter()
            .any(|v| v.id() == newborn),
        "tracked bundle component must record an added event"
    );
    assert_eq!(world.get::<Vel>(newborn), Some(&Vel(0, 0)));
}
