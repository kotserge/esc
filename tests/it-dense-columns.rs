//! Storage-edge coverage for the dense component columns (idea-3 D2).
//!
//! These exercise, through the public API, the behaviours the previous boxed
//! map-of-maps never had to get right and the dense `TypedColumn<C>` now must:
//! dropping an emptied column, `swap_remove` keeping survivors addressable,
//! multi-column churn, the reducer seeing the inline stored `current`, and
//! lifecycle events surviving a `swap_remove`-driven despawn. The internal storage
//! is `pub(crate)`; everything here is observed via `World` / `Query` / `Schedule`.

use esc::prelude::*;

fn world() -> World {
    World::default()
        .with_component::<Position>()
        .with_component::<Velocity>()
        .with_component::<Counter>()
}
use std::collections::HashSet;

#[derive(Debug, PartialEq)]
struct Position(i64);

#[derive(Debug, PartialEq)]
struct Velocity(i64);

#[derive(Debug, PartialEq)]
struct Counter(i64);

fn lww_position(_current: Option<&Position>, changes: Changes<Position>) -> Option<Position> {
    let mut next = None;
    for change in changes {
        if let ComponentChange::Set(value) = change {
            next = Some(value);
        }
    }
    next
}

#[test]
fn despawn_empties_column_then_respawn_recreates_it() {
    let mut world = world();
    let e1 = world.spawn(ComponentBundle::new().with(Position(1)));
    let e2 = world.spawn(ComponentBundle::new().with(Position(2)));

    world.despawn(e1);
    world.despawn(e2);

    // The last holder gone, the whole column is dropped; queries find nothing.
    assert_eq!(world.query().with::<Position>().into_iter().count(), 0);
    assert_eq!(world.get::<Position>(e1), None);

    // Re-inserting the type mints a fresh column and is fully usable again.
    let e3 = world.spawn(ComponentBundle::new().with(Position(3)));
    assert_eq!(world.get::<Position>(e3), Some(&Position(3)));
    assert_eq!(world.query().with::<Position>().into_iter().count(), 1);
}

#[test]
fn swap_remove_through_schedule_keeps_survivors_addressable() {
    let mut world = world();
    let e1 = world.spawn(ComponentBundle::new().with(Position(10)));
    let e2 = world.spawn(ComponentBundle::new().with(Position(20)));
    let e3 = world.spawn(ComponentBundle::new().with(Position(30)));

    // Remove the *middle* entity's component: the dense column must swap the last
    // element into the freed slot and repoint its index.
    let remove_middle = move |_w: &World| Proposals::from_iter([Proposal::remove::<Position>(e2)]);
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_reducer(lww_position)
            .with_system(remove_middle),
    );

    schedule.step(&mut world);

    assert_eq!(world.get::<Position>(e2), None);
    // Survivors stay readable at their (now possibly moved) dense slots.
    assert_eq!(world.get::<Position>(e1), Some(&Position(10)));
    assert_eq!(world.get::<Position>(e3), Some(&Position(30)));

    let matched: HashSet<EntityId> = world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|view| view.id())
        .collect();
    assert_eq!(matched, HashSet::from([e1, e3]));
}

#[test]
fn interleaved_churn_then_two_component_query_returns_survivors() {
    let mut world = world();
    let keep_a = world.spawn(ComponentBundle::new().with(Position(1)).with(Velocity(1)));
    let drop_it = world.spawn(ComponentBundle::new().with(Position(2)).with(Velocity(2)));
    let keep_b = world.spawn(ComponentBundle::new().with(Position(3)).with(Velocity(3)));
    // Has Position but no Velocity: must never match the two-component query.
    let pos_only = world.spawn(ComponentBundle::new().with(Position(4)));

    // One step despawns `drop_it` (swap_remove across both columns) and spawns a
    // fresh two-component entity. No Set/Remove proposals, so no reducer needed.
    let churn = move |_w: &World| {
        Proposals::from_iter([
            Proposal::despawn(drop_it),
            Proposal::spawn(ComponentBundle::new().with(Position(99)).with(Velocity(99))),
        ])
    };
    let schedule = Schedule::new().with_phase(Phase::new("p").with_system(churn));
    schedule.step(&mut world);

    let matched: Vec<EntityId> = world
        .query()
        .with::<Position>()
        .with::<Velocity>()
        .into_iter()
        .map(|view| view.id())
        .collect();

    assert!(matched.contains(&keep_a));
    assert!(matched.contains(&keep_b));
    assert!(!matched.contains(&drop_it));
    assert!(!matched.contains(&pos_only));
    // keep_a, keep_b, and the newly spawned entity.
    assert_eq!(matched.len(), 3);
    assert!(!world.exists(drop_it));
}

#[test]
fn reducer_sees_inline_current_across_ticks() {
    // Accumulating reducer: next = current + the set value. If the reducer did not
    // receive the inline stored `current`, the counter would never exceed the
    // per-tick increment.
    fn accumulate(current: Option<&Counter>, changes: Changes<Counter>) -> Option<Counter> {
        let mut total = current.map_or(0, |c| c.0);
        for change in changes {
            if let ComponentChange::Set(delta) = change {
                total += delta.0;
            }
        }
        Some(Counter(total))
    }

    let mut world = world();
    let e = world.spawn(ComponentBundle::new());
    let increment = move |_w: &World| Proposals::from_iter([Proposal::set(e, Counter(1))]);
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_reducer(accumulate)
            .with_system(increment),
    );

    schedule.step(&mut world); // current None -> 0 + 1 = 1
    schedule.step(&mut world); // current 1    -> 1 + 1 = 2
    schedule.step(&mut world); // current 2    -> 2 + 1 = 3

    assert_eq!(world.get::<Counter>(e), Some(&Counter(3)));
}

#[test]
fn lifecycle_events_survive_swap_remove_despawn() {
    let mut world = world().with_tracked::<Position>();
    let a = world.spawn(ComponentBundle::new().with(Position(1)));
    let b = world.spawn(ComponentBundle::new().with(Position(2)));
    let c = world.spawn(ComponentBundle::new().with(Position(3)));

    // Despawn the middle entity, forcing a swap_remove inside the Position column
    // while the despawn also records `despawned` + tracked-type `removed`.
    let despawn_b = move |_w: &World| Proposals::from_iter([Proposal::despawn(b)]);
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_reducer(lww_position)
            .with_system(despawn_b),
    );
    schedule.step(&mut world);

    // Events for this tick live in the pending buffer until the next flush.
    let despawned: HashSet<EntityId> = world.pending().despawned().collect();
    let removed: HashSet<EntityId> = world.pending().removed::<Position>().collect();
    assert_eq!(despawned, HashSet::from([b]));
    assert_eq!(removed, HashSet::from([b]));

    // The swap_remove left the survivors intact and addressable.
    assert!(!world.exists(b));
    assert_eq!(world.get::<Position>(a), Some(&Position(1)));
    assert_eq!(world.get::<Position>(c), Some(&Position(3)));
}

// --- D2b: dense-iteration query fast path ---
// `EntityView::get::<C>()` reads the candidate column's value from the known dense
// slot instead of hashing. These pin that the fast path is invisible.

#[test]
fn dense_iteration_fast_path_matches_world_get_after_churn() {
    let mut world = world();
    let ids: Vec<EntityId> = (0i64..6)
        .map(|i| world.spawn(ComponentBundle::new().with(Position(i * 10))))
        .collect();

    // Despawn two non-last entities to shuffle the dense order via swap_remove.
    let (drop_a, drop_b) = (ids[1], ids[3]);
    let despawn = move |_w: &World| {
        Proposals::from_iter([Proposal::despawn(drop_a), Proposal::despawn(drop_b)])
    };
    let schedule = Schedule::new().with_phase(Phase::new("p").with_system(despawn));
    schedule.step(&mut world);

    let mut seen = 0;
    for view in world.query().with::<Position>() {
        // Fast path (candidate type, dense slot) must equal the hash path and be present.
        let fast = view.get::<Position>();
        let slow = world.get::<Position>(view.id());
        assert!(fast.is_some());
        assert_eq!(fast, slow);
        seen += 1;
    }
    assert_eq!(seen, 4); // 6 spawned − 2 despawned
}

#[test]
fn two_component_query_reads_candidate_and_noncandidate() {
    let mut world = world();
    for i in 0i64..4 {
        world.spawn(
            ComponentBundle::new()
                .with(Position(i * 10))
                .with(Velocity(i + 1)),
        );
    }
    // One of Position/Velocity is the candidate (fast dense read); the other goes
    // through the fallback hash path. Both must be correct.
    for view in world.query().with::<Position>().with::<Velocity>() {
        let p = view.get::<Position>().expect("has Position");
        let v = view.get::<Velocity>().expect("has Velocity");
        assert_eq!(Some(p), world.get::<Position>(view.id()));
        assert_eq!(Some(v), world.get::<Velocity>(view.id()));
    }
}

#[test]
fn no_with_query_get_uses_fallback() {
    let mut world = world();
    let a = world.spawn(ComponentBundle::new().with(Position(7)));
    world.spawn(ComponentBundle::new().with(Velocity(9)));

    // A `without`-only query has no candidate column, so the view's hint is `None`
    // and `get` must still resolve via the fallback hash path.
    let mut found_a = false;
    for view in world.query().without::<Velocity>() {
        if view.id() == a {
            assert_eq!(view.get::<Position>(), Some(&Position(7)));
            found_a = true;
        }
    }
    assert!(found_a);
}

// --- D3: generational entity ids + index recycling ---

#[test]
fn despawned_index_is_reused_with_a_distinct_generation() {
    let mut world = world();
    let a = world.spawn(ComponentBundle::new().with(Position(1)));
    world.despawn(a);
    // The freed index is reused by the next spawn, but with a bumped generation, so
    // the ids differ and the stale `a` is rejected everywhere.
    let b = world.spawn(ComponentBundle::new().with(Position(2)));

    assert_ne!(a, b);
    assert!(!world.exists(a), "stale id is not live");
    assert!(world.exists(b));
    assert_eq!(world.get::<Position>(a), None, "stale id reads nothing");
    assert_eq!(
        world.get::<Position>(b),
        Some(&Position(2)),
        "reused entity is intact, not aliased by the stale id"
    );

    // The stale id never matches a query, the reused one does.
    let matched: Vec<EntityId> = world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    assert_eq!(matched, vec![b]);
}

#[test]
fn double_despawn_is_a_noop_and_does_not_corrupt_reuse() {
    let mut world = world();
    let a = world.spawn(ComponentBundle::new().with(Position(1)));
    world.despawn(a);
    world.despawn(a); // second despawn of a stale id must not re-free the index

    // If the index had been freed twice, the next two spawns could collide on it.
    let b = world.spawn(ComponentBundle::new().with(Position(2)));
    let c = world.spawn(ComponentBundle::new().with(Position(3)));
    assert_ne!(b, c);
    assert_eq!(world.get::<Position>(b), Some(&Position(2)));
    assert_eq!(world.get::<Position>(c), Some(&Position(3)));
    assert_eq!(world.entities().count(), 2);
}
