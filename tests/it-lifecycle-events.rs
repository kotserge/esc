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

// ---------------------------------------------------------------------------
// Test 2 — Query::changed::<C>() returns (Some -> Some) entities
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 3 — Query::added::<C>() returns only first-time appearance + disjoint
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 4 — World::removed::<C>() covers both Remove proposal and Despawn-with-C
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 5 — World::despawned() only via Proposal::despawn
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 5b — Direct world mutations outside Phase::step are silent
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 6 — World::spawned() + per-component added on spawn
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 6b — despawn fires `removed` for every tracked component the entity has,
// and only the tracked ones (the signature & tracked_mask derivation, feature 10
// step 3). The entity carries two tracked components plus an untracked one.
// ---------------------------------------------------------------------------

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
    // Untracked is never tracked, so it has no `removed` set to read — reading it
    // would panic; its absence is asserted by the two tracked sets being exactly {e}.
}

// ---------------------------------------------------------------------------
// Test 7 — Same-tick consistent snapshot across phases
// ---------------------------------------------------------------------------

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
            "phase B (tick 1) should see EMPTY published — phase A's writes are pending only"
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

    // Tick 2: phase B should now see tick 1's writes via published.
    // Replace the schedule with one that asserts the e is present.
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

// ---------------------------------------------------------------------------
// Test 8 — Visibility cleared on next Schedule::step
// ---------------------------------------------------------------------------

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

    // Now (between Schedule::step calls) published holds tick 2's view, which contains e1 only
    // (it was Some -> Some in tick 2 because nothing wrote e1).
    // Wait — actually tick 2 only writes e2. So published in the "after tick 2" snapshot holds
    // the events from tick 2 (e2 only). Let's verify.
    // But the published view only updates at the next flush_events. Currently the *pending* of
    // tick 2 has e2 (Some -> Some). After tick 3's flush, published has e2 only.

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

// ---------------------------------------------------------------------------
// Test 9 — flush_events is the explicit boundary
// ---------------------------------------------------------------------------

#[test]
fn flush_events_is_explicit_boundary() {
    let mut world = world().with_tracked::<Position>();

    let spawn_pos = |_w: &World| {
        Proposals::from_iter([Proposal::spawn(ComponentBundle::new().with(Position(0, 0)))])
    };
    let phase = Phase::new("p")
        .with_reducer(lww_position)
        .with_system(spawn_pos);

    // Direct phase.step — no schedule, no automatic flush.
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

// ---------------------------------------------------------------------------
// Test 10 — Untracked type panics on Query::changed / Query::added
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 11 — Untracked type panics on World::removed
// ---------------------------------------------------------------------------

#[test]
#[should_panic(expected = "World::track")]
fn untracked_world_removed_panics() {
    let world = world();
    let _ = world.removed::<Untracked>();
}

// ---------------------------------------------------------------------------
// Test 12 — (Some -> Some) reducer no-op still fires changed (not added)
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 13 — Cost-proportional to change
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 14 — Composes with Phase::parallel()
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 15 — Composes with Phase::parallel_reduce()
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 16 — pending() reads see this-tick writes
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 17 — Bare reads and pending reads are disjoint
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 18 — pending() reads share the same panic semantics
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Test 19 — Composes with Phase::parallel() for pending reads
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Late track::<C> retroactively indexes existing entities so subsequent
// despawns still fire `removed::<C>`. Locks in feature 8 D3.
// ---------------------------------------------------------------------------

#[test]
fn track_after_spawn_emits_removed_event_for_existing_entity() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new().with(Position(1, 1)));

    // Enable tracking AFTER the entity exists with Position.
    world.track::<Position>();

    // Flush so the published view starts clean.
    world.flush_events();

    // Despawn via a proposal-driven schedule step; second step's flush publishes the
    // first step's events so they're visible via the bare reads.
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
