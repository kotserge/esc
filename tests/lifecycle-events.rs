//! Lifecycle events: `added`, `changed`, `removed`, `spawned`, `despawned`, their tick windows and `pending()` reads.

use esc::prelude::*;

fn world() -> World {
    World::default()
        .with_component::<Position>()
        .with_component::<Velocity>()
        .with_component::<Untracked>()
}
use std::collections::HashSet;

#[derive(Debug, PartialEq, Clone, Copy)]
struct Position(i32, i32);

#[derive(Debug, PartialEq, Clone, Copy)]
struct Velocity(i32, i32);

#[derive(Debug, PartialEq, Clone, Copy)]
struct Untracked(i32);

fn lww_position(_current: Option<&Position>, changes: Changes<Position>) -> Option<Position> {
    let mut next = None;
    for ch in changes {
        if let ComponentChange::Set(p) = ch {
            next = Some(p);
        }
    }
    next
}

fn lww_velocity(_current: Option<&Velocity>, changes: Changes<Velocity>) -> Option<Velocity> {
    let mut next = None;
    for ch in changes {
        if let ComponentChange::Set(v) = ch {
            next = Some(v);
        }
    }
    next
}

// Query::changed::<C>() returns (Some -> Some) entities

#[test]
fn changed_contains_some_to_some_transitions() {
    let mut world = world().with_tracked::<Position>();
    let e = world.spawn(ComponentBundle::new().with(Position(0, 0)));

    let set_to_one = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(1, 1))]);
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_reducer(lww_position)
            .with_system(set_to_one),
    );

    // Tick 1: writes; published is empty (no prior tick wrote anything).
    schedule.step(&mut world);
    // Tick 2: writes again; published now reflects tick 1's writes.
    schedule.step(&mut world);

    let changed: HashSet<EntityId> = world
        .query()
        .with::<Position>()
        .changed::<Position>()
        .into_iter()
        .map(|view| view.id())
        .collect();
    assert!(changed.contains(&e));
}

// Query::added::<C>() returns only first-time appearance + disjoint

#[test]
fn added_first_time_only_and_disjoint_from_changed() {
    let mut world = world().with_tracked::<Position>();
    let e = world.spawn(ComponentBundle::new());

    let set_pos = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(1, 1))]);
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_reducer(lww_position)
            .with_system(set_pos),
    );

    // Tick 1: first write; pending gets (None -> Some) -> added.
    schedule.step(&mut world);
    // Tick 2: published reflects tick 1; pending gets (Some -> Some) -> changed.
    schedule.step(&mut world);
    // In tick 2's published, e should be in added (from tick 1).
    let added2: HashSet<EntityId> = world
        .query()
        .added::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    let changed2: HashSet<EntityId> = world
        .query()
        .changed::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert!(added2.contains(&e));
    assert!(!changed2.contains(&e));
    assert!(added2.is_disjoint(&changed2));

    // Tick 3: published reflects tick 2 (which was Some -> Some).
    schedule.step(&mut world);
    let added3: HashSet<EntityId> = world
        .query()
        .added::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    let changed3: HashSet<EntityId> = world
        .query()
        .changed::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert!(!added3.contains(&e));
    assert!(changed3.contains(&e));
    assert!(added3.is_disjoint(&changed3));
}

// World::removed::<C>() covers both Remove proposal and Despawn-with-C

#[test]
fn removed_covers_remove_proposal_and_despawn() {
    // Sub-case 1: explicit Proposal::remove
    {
        let mut world = world().with_tracked::<Position>();
        let e = world.spawn(ComponentBundle::new().with(Position(0, 0)));

        let remove = move |_w: &World| Proposals::from_iter([Proposal::remove::<Position>(e)]);
        let schedule = Schedule::new().with_phase(
            Phase::new("p")
                .with_reducer(lww_position)
                .with_system(remove),
        );

        schedule.step(&mut world);
        schedule.step(&mut world); // publish tick 1's removal

        let removed: HashSet<EntityId> = world.removed::<Position>().collect();
        assert!(removed.contains(&e));
    }

    // Sub-case 2: Proposal::despawn of an entity that had C
    {
        let mut world = world().with_tracked::<Position>();
        let e = world.spawn(ComponentBundle::new().with(Position(0, 0)));

        let despawn = move |_w: &World| Proposals::from_iter([Proposal::despawn(e)]);
        let schedule = Schedule::new().with_phase(
            Phase::new("p")
                .with_reducer(lww_position)
                .with_system(despawn),
        );

        schedule.step(&mut world);
        schedule.step(&mut world);

        let removed: HashSet<EntityId> = world.removed::<Position>().collect();
        assert!(removed.contains(&e));
    }
}

// World::despawned() only via Proposal::despawn

#[test]
fn despawned_only_via_proposal() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new());

    let despawn = move |_w: &World| Proposals::from_iter([Proposal::despawn(e)]);
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(despawn),
    );

    schedule.step(&mut world);
    schedule.step(&mut world);

    let despawned: HashSet<EntityId> = world.despawned().collect();
    assert!(despawned.contains(&e));
}

// Direct world mutations outside Phase::step are silent

#[test]
fn direct_world_mutations_are_silent() {
    let mut world = world().with_tracked::<Position>();

    // Direct mutations between flush boundaries.
    let e1 = world.spawn(ComponentBundle::new().with(Position(0, 0)));
    let e2 = world.spawn(ComponentBundle::new().with(Position(0, 0)));
    world.insert(e1, Position(2, 2));
    world.remove::<Position>(e2);
    world.despawn(e2);

    world.flush_events();

    assert_eq!(world.spawned().count(), 0);
    assert_eq!(world.despawned().count(), 0);
    assert_eq!(world.removed::<Position>().count(), 0);
    assert_eq!(world.query().added::<Position>().into_iter().count(), 0);
    assert_eq!(world.query().changed::<Position>().into_iter().count(), 0);
}

// World::spawned() + per-component added on spawn

#[test]
fn spawned_emits_entity_and_per_component_added() {
    let mut world = world()
        .with_tracked::<Position>()
        .with_tracked::<Velocity>();

    let spawn = |_w: &World| {
        Proposals::from_iter([Proposal::spawn(
            ComponentBundle::new()
                .with(Position(0, 0))
                .with(Velocity(0, 0)),
        )])
    };
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_reducer(lww_position)
            .with_reducer(lww_velocity)
            .with_system(spawn),
    );

    schedule.step(&mut world);
    schedule.step(&mut world); // publish tick 1's spawn

    let spawned: Vec<EntityId> = world.spawned().collect();
    assert_eq!(spawned.len(), 1);
    let e = spawned[0];

    let added_pos: HashSet<EntityId> = world
        .query()
        .added::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    let added_vel: HashSet<EntityId> = world
        .query()
        .added::<Velocity>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert!(added_pos.contains(&e));
    assert!(added_vel.contains(&e));
}

// Despawn fires `removed` for each tracked component the entity has, and only those

#[test]
fn despawn_emits_removed_for_each_tracked_component_only() {
    let mut world = world()
        .with_tracked::<Position>()
        .with_tracked::<Velocity>();
    // Untracked is registered but never tracked, so it must not produce a removed event.
    let e = world.spawn(
        ComponentBundle::new()
            .with(Position(1, 1))
            .with(Velocity(2, 2))
            .with(Untracked(3)),
    );

    let despawn = move |_w: &World| Proposals::from_iter([Proposal::despawn(e)]);
    let schedule = Schedule::new().with_phase(Phase::new("p").with_system(despawn));
    schedule.step(&mut world); // events land in pending this tick

    let removed_pos: HashSet<EntityId> = world.pending().removed::<Position>().collect();
    let removed_vel: HashSet<EntityId> = world.pending().removed::<Velocity>().collect();
    let despawned: HashSet<EntityId> = world.pending().despawned().collect();

    assert_eq!(removed_pos, HashSet::from([e]));
    assert_eq!(removed_vel, HashSet::from([e]));
    assert_eq!(despawned, HashSet::from([e]));
    // Reading `removed::<Untracked>` would panic; the exact tracked sets cover it.
}

// Same-tick consistent snapshot across phases

#[test]
fn same_tick_consistent_snapshot_across_phases() {
    let mut world = world().with_tracked::<Position>();
    let e = world.spawn(ComponentBundle::new().with(Position(0, 0)));

    let write_pos = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(1, 1))]);
    let assert_empty_changed = |w: &World| {
        let changed: HashSet<EntityId> = w
            .query()
            .changed::<Position>()
            .into_iter()
            .map(|v| v.id())
            .collect();
        assert!(
            changed.is_empty(),
            "phase B (tick 1) should see EMPTY published - phase A's writes are pending only"
        );
        Proposals::new()
    };
    let schedule = Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_reducer(lww_position)
                .with_system(write_pos),
        )
        .with_phase(Phase::new("b").with_system(assert_empty_changed));

    // Tick 1: phase A writes; phase B reads published which is empty (first tick).
    schedule.step(&mut world);

    // Tick 2: phase B now sees tick 1's writes via published.
    let assert_has_changed = move |w: &World| {
        let changed: HashSet<EntityId> = w
            .query()
            .changed::<Position>()
            .into_iter()
            .map(|v| v.id())
            .collect();
        assert!(
            changed.contains(&e),
            "phase in tick 2 should see tick 1's writes"
        );
        Proposals::new()
    };
    let schedule2 = Schedule::new()
        .with_phase(Phase::new("a2").with_system(assert_has_changed))
        .with_phase(Phase::new("b2").with_system(assert_has_changed));
    schedule2.step(&mut world);
}

// Visibility cleared on next Schedule::step

#[test]
fn visibility_cleared_on_next_schedule_step() {
    let mut world = world().with_tracked::<Position>();
    let e1 = world.spawn(ComponentBundle::new().with(Position(0, 0)));
    let e2 = world.spawn(ComponentBundle::new().with(Position(0, 0)));

    let set_e1 = move |_w: &World| Proposals::from_iter([Proposal::set(e1, Position(1, 1))]);
    let set_e2 = move |_w: &World| Proposals::from_iter([Proposal::set(e2, Position(2, 2))]);

    // Tick 1: write e1.
    Schedule::new()
        .with_phase(
            Phase::new("p")
                .with_reducer(lww_position)
                .with_system(set_e1),
        )
        .step(&mut world);
    // Tick 2: write e2. In this tick's systems, published has e1.
    Schedule::new()
        .with_phase(
            Phase::new("p")
                .with_reducer(lww_position)
                .with_system(set_e2),
        )
        .step(&mut world);

    // Tick 3: no writes.
    Schedule::new()
        .with_phase(
            Phase::new("noop")
                .with_reducer(lww_position)
                .with_system(|_w: &World| Proposals::new()),
        )
        .step(&mut world);

    // After tick 3's flush, published holds tick 2's events (only e2 changed).
    let changed: HashSet<EntityId> = world
        .query()
        .changed::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert!(changed.contains(&e2));
    assert!(
        !changed.contains(&e1),
        "e1's tick-1 events were swapped out"
    );
}

// `flush_events` is the explicit boundary

#[test]
fn flush_events_is_explicit_boundary() {
    let mut world = world().with_tracked::<Position>();

    let spawn_pos = |_w: &World| {
        Proposals::from_iter([Proposal::spawn(ComponentBundle::new().with(Position(0, 0)))])
    };
    let phase = Phase::new("p")
        .with_reducer(lww_position)
        .with_system(spawn_pos);

    // Direct phase.step - no schedule, no automatic flush.
    phase.step(&mut world);

    // Before flush: published is empty.
    assert_eq!(world.spawned().count(), 0);
    assert_eq!(world.query().added::<Position>().into_iter().count(), 0);

    world.flush_events();

    // After flush: published has the writes.
    assert_eq!(world.spawned().count(), 1);
    assert_eq!(world.query().added::<Position>().into_iter().count(), 1);

    // Run a second cycle to confirm the boundary works repeatedly.
    phase.step(&mut world);
    world.flush_events();
    assert_eq!(world.spawned().count(), 1);
}

// Untracked type panics on Query::changed / Query::added

#[test]
#[should_panic(expected = "World::track")]
fn untracked_query_changed_panics() {
    let world = world();
    let _ = world.query().changed::<Untracked>();
}

#[test]
#[should_panic(expected = "World::track")]
fn untracked_query_added_panics() {
    let world = world();
    let _ = world.query().added::<Untracked>();
}

// Untracked type panics on World::removed

#[test]
#[should_panic(expected = "World::track")]
fn untracked_world_removed_panics() {
    let world = world();
    let _ = world.removed::<Untracked>();
}

// (Some -> Some) reducer no-op still fires changed (not added)

#[test]
fn some_to_some_no_op_fires_changed_only() {
    let mut world = world().with_tracked::<Position>();
    let e = world.spawn(ComponentBundle::new().with(Position(7, 7)));

    // Reducer that always returns the same value the world has.
    let constant = |_current: Option<&Position>, _changes: Changes<Position>| Some(Position(7, 7));

    let set_same = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(7, 7))]);
    let schedule =
        Schedule::new().with_phase(Phase::new("p").with_reducer(constant).with_system(set_same));

    schedule.step(&mut world);
    schedule.step(&mut world); // publish tick 1's writes

    let changed: HashSet<EntityId> = world
        .query()
        .changed::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    let added: HashSet<EntityId> = world
        .query()
        .added::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert!(changed.contains(&e));
    assert!(!added.contains(&e));
}

// Cost-proportional to change

#[test]
fn cost_proportional_to_change() {
    let mut world = world().with_tracked::<Position>();
    let mut ids: Vec<EntityId> = Vec::with_capacity(1000);
    for _ in 0..1000 {
        ids.push(world.spawn(ComponentBundle::new().with(Position(0, 0))));
    }

    let target = ids[0];
    let touch_one = move |_w: &World| Proposals::from_iter([Proposal::set(target, Position(1, 1))]);
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_reducer(lww_position)
            .with_system(touch_one),
    );

    schedule.step(&mut world);
    schedule.step(&mut world);

    assert_eq!(world.query().changed::<Position>().into_iter().count(), 1);
}

// Composes with Phase::parallel()

#[test]
fn composes_with_parallel() {
    fn run(parallel: bool) -> HashSet<EntityId> {
        let mut world = world().with_tracked::<Position>();
        let e = world.spawn(ComponentBundle::new());
        let set_e = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(1, 1))]);

        let mut phase = Phase::new("p")
            .with_reducer(lww_position)
            .with_system(set_e);
        if parallel {
            phase = phase.parallel();
        }
        Schedule::new().with_phase(phase).step(&mut world);
        Schedule::new()
            .with_phase(
                Phase::new("noop")
                    .with_reducer(lww_position)
                    .with_system(|_w: &World| Proposals::new()),
            )
            .step(&mut world);

        world
            .query()
            .added::<Position>()
            .into_iter()
            .map(|v| v.id())
            .collect()
    }

    assert_eq!(run(false), run(true));
}

// Composes with Phase::parallel_reduce()

#[test]
fn composes_with_parallel_reduce() {
    fn run(parallel_reduce: bool) -> HashSet<EntityId> {
        let mut world = world().with_tracked::<Position>();
        let e = world.spawn(ComponentBundle::new());
        let set_e = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(1, 1))]);

        let mut phase = Phase::new("p")
            .with_reducer(lww_position)
            .with_system(set_e);
        if parallel_reduce {
            phase = phase.parallel_reduce();
        }
        Schedule::new().with_phase(phase).step(&mut world);
        Schedule::new()
            .with_phase(
                Phase::new("noop")
                    .with_reducer(lww_position)
                    .with_system(|_w: &World| Proposals::new()),
            )
            .step(&mut world);

        world
            .query()
            .added::<Position>()
            .into_iter()
            .map(|v| v.id())
            .collect()
    }

    assert_eq!(run(false), run(true));
}

// `pending()` reads see this-tick writes

#[test]
fn pending_reads_see_this_tick_writes() {
    let mut world = world().with_tracked::<Position>();
    let e = world.spawn(ComponentBundle::new());

    let write_pos = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(1, 1))]);
    let assert_pending_sees_write = move |w: &World| {
        let pending_added: HashSet<EntityId> = w
            .query()
            .pending()
            .added::<Position>()
            .into_iter()
            .map(|v| v.id())
            .collect();
        assert!(
            pending_added.contains(&e),
            "phase B should see phase A's this-tick write via pending()"
        );
        Proposals::new()
    };
    Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_reducer(lww_position)
                .with_system(write_pos),
        )
        .with_phase(Phase::new("b").with_system(assert_pending_sees_write))
        .step(&mut world);
}

// Bare reads and pending reads are disjoint

#[test]
fn bare_and_pending_reads_are_disjoint() {
    let mut world = world().with_tracked::<Position>();
    let e = world.spawn(ComponentBundle::new());

    let write_pos = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(1, 1))]);
    let assert_disjoint = move |w: &World| {
        let bare: HashSet<EntityId> = w
            .query()
            .added::<Position>()
            .into_iter()
            .map(|v| v.id())
            .collect();
        let pending: HashSet<EntityId> = w
            .query()
            .pending()
            .added::<Position>()
            .into_iter()
            .map(|v| v.id())
            .collect();
        assert!(
            !bare.contains(&e),
            "bare added reads from published, should NOT contain this-tick write"
        );
        assert!(
            pending.contains(&e),
            "pending().added reads from pending, SHOULD contain this-tick write"
        );
        Proposals::new()
    };
    Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_reducer(lww_position)
                .with_system(write_pos),
        )
        .with_phase(Phase::new("b").with_system(assert_disjoint))
        .step(&mut world);
}

// `pending()` reads share the same panic semantics

#[test]
#[should_panic(expected = "World::track")]
fn pending_untracked_world_removed_panics() {
    let world = world();
    let _ = world.pending().removed::<Untracked>();
}

#[test]
#[should_panic(expected = "World::track")]
fn pending_untracked_query_changed_panics() {
    let world = world();
    let _ = world.query().pending().changed::<Untracked>();
}

// Composes with Phase::parallel() for pending reads

#[test]
fn pending_reads_compose_with_parallel() {
    fn run(parallel: bool) -> HashSet<EntityId> {
        let mut world = world().with_tracked::<Position>();
        let e = world.spawn(ComponentBundle::new());
        let captured: std::sync::Arc<std::sync::Mutex<HashSet<EntityId>>> =
            std::sync::Arc::new(std::sync::Mutex::new(HashSet::new()));

        let write_pos = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(1, 1))]);
        let cap = captured.clone();
        let capture = move |w: &World| {
            let mut guard = cap.lock().unwrap();
            for v in w.query().pending().added::<Position>() {
                guard.insert(v.id());
            }
            Proposals::new()
        };

        let mut phase_b = Phase::new("b").with_system(capture);
        if parallel {
            phase_b = phase_b.parallel();
        }
        Schedule::new()
            .with_phase(
                Phase::new("a")
                    .with_reducer(lww_position)
                    .with_system(write_pos),
            )
            .with_phase(phase_b)
            .step(&mut world);

        let guard = captured.lock().unwrap();
        guard.clone()
    }

    let serial = run(false);
    let parallel = run(true);
    assert_eq!(serial, parallel);
    assert!(
        !serial.is_empty(),
        "phase B should have captured phase A's write"
    );
}

// A late `track::<C>` still fires `removed::<C>` when an earlier entity despawns

#[test]
fn track_after_spawn_emits_removed_event_for_existing_entity() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new().with(Position(1, 1)));

    // Enable tracking AFTER the entity exists with Position.
    world.track::<Position>();

    // Flush so the published view starts clean.
    world.flush_events();

    // The second step's flush publishes the first step's despawn events.
    let despawn = move |_w: &World| Proposals::from_iter([Proposal::despawn(e)]);
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(despawn),
    );
    schedule.step(&mut world);
    schedule.step(&mut world);

    let removed: HashSet<EntityId> = world.removed::<Position>().collect();
    assert!(
        removed.contains(&e),
        "late track::<Position> must still fire removed event for an entity that had \
         Position before tracking was enabled"
    );
}

// `added` and `changed` stay disjoint across phases within one tick
#[test]
fn added_then_set_again_in_a_later_phase_stays_added_only() {
    let mut world = world().with_tracked::<Position>();
    let e = world.spawn(ComponentBundle::new());

    let set_a = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(1, 1))]);
    let set_b = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(2, 2))]);
    let schedule = Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_reducer(lww_position)
                .with_system(set_a),
        )
        .with_phase(
            Phase::new("b")
                .with_reducer(lww_position)
                .with_system(set_b),
        );

    schedule.step(&mut world);

    let added: Vec<_> = world
        .query()
        .pending()
        .added::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    let changed: Vec<_> = world
        .query()
        .pending()
        .changed::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert_eq!(
        added,
        vec![e],
        "the entity gained Position this tick: added"
    );
    assert!(
        changed.is_empty(),
        "a same-tick re-set must not also mark it changed"
    );

    // The published window after the flush is disjoint too.
    schedule.step(&mut world);
    let added: Vec<_> = world
        .query()
        .added::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    let changed: Vec<_> = world
        .query()
        .changed::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert!(added.contains(&e));
    assert!(!changed.contains(&e));
}

#[test]
fn changed_then_removed_then_reset_in_one_tick_stays_changed_only() {
    let mut world = world().with_tracked::<Position>();
    let e = world.spawn(ComponentBundle::new().with(Position(0, 0)));

    let set_a = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(1, 1))]);
    let remove_b = move |_w: &World| Proposals::from_iter([Proposal::remove::<Position>(e)]);
    let set_c = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(2, 2))]);
    let schedule = Schedule::new()
        .with_phase(
            Phase::new("a")
                .with_reducer(lww_position)
                .with_system(set_a),
        )
        .with_phase(
            Phase::new("b")
                .with_reducer(lww_position)
                .with_system(remove_b),
        )
        .with_phase(
            Phase::new("c")
                .with_reducer(lww_position)
                .with_system(set_c),
        );

    schedule.step(&mut world);

    let added: Vec<_> = world
        .query()
        .pending()
        .added::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    let changed: Vec<_> = world
        .query()
        .pending()
        .changed::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert!(
        added.is_empty(),
        "the entity had Position before the tick: never added"
    );
    assert_eq!(changed, vec![e]);
    // The transient loss stays visible to `removed` readers (documented overlap).
    assert!(world.pending().removed::<Position>().any(|id| id == e));
}

// Despawn proposals for non-live targets are dropped before events
#[test]
fn despawn_proposal_for_dead_entity_records_no_phantom_events() {
    let mut world = world().with_tracked::<Position>();
    let dead = world.spawn(ComponentBundle::new().with(Position(0, 0)));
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
        world.pending().removed::<Position>().next().is_none(),
        "a no-op despawn must not publish removed events"
    );
    assert_eq!(
        report.phase("p").unwrap().despawns(),
        0,
        "the report counts entities actually despawned, not proposals"
    );
}

#[test]
fn stale_despawn_proposal_does_not_borrow_the_recycled_occupants_signature() {
    let mut world = world().with_tracked::<Position>();
    let stale = world.spawn(ComponentBundle::new().with(Position(0, 0)));
    world.despawn(stale);
    // Reuses the index with a bumped generation and holds tracked Position.
    let occupant = world.spawn(ComponentBundle::new().with(Position(9, 9)));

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
        world.pending().removed::<Position>().next().is_none(),
        "no phantom removed events derived from the occupant's signature"
    );
    assert!(world.pending().despawned().next().is_none());
}

// Event-sourced query candidates are filtered for liveness
#[test]
fn event_query_skips_entities_despawned_after_the_event() {
    let mut world = world().with_tracked::<Position>();
    let e1 = world.spawn(ComponentBundle::new());
    let e2 = world.spawn(ComponentBundle::new());

    let set_both = move |_w: &World| {
        Proposals::from_iter([
            Proposal::set(e1, Position(1, 1)),
            Proposal::set(e2, Position(2, 2)),
        ])
    };
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_reducer(lww_position)
            .with_system(set_both),
    );
    schedule.step(&mut world); // records `added` for both
    world.flush_events(); // publish

    let added: Vec<_> = world
        .query()
        .added::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert_eq!(added.len(), 2);

    // Despawn one after the events were published; the event set still holds its id.
    world.despawn(e1);
    let added: Vec<_> = world
        .query()
        .added::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert_eq!(added, vec![e2], "dead ids in the event set must not match");
}

// A spawn proposal records `spawned` and `added` for its tracked components
#[test]
fn spawn_proposal_records_spawned_and_tracked_added_events() {
    let mut world = world().with_tracked::<Position>();

    let spawn = |_w: &World| {
        Proposals::from_iter([Proposal::spawn(
            ComponentBundle::new()
                .with(Position(1, 1))
                .with(Velocity(0, 0)),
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
            .added::<Position>()
            .into_iter()
            .any(|v| v.id() == newborn),
        "tracked bundle component must record an added event"
    );
    assert_eq!(world.get::<Velocity>(newborn), Some(&Velocity(0, 0)));
}
