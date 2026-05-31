//! Behaviour gate for the ComponentId-bucketed, sparse-routed write pipeline
//! (`docs/migration/2-write-pipeline-bucketing/`, step 2). The rewrite replaced the
//! global `(TypeId, EntityId)` collection map with per-`ComponentId` buckets grouped
//! through each column's array-indexed sparse slot. These tests pin the semantics the
//! restructure must keep invisible: multi-system grouping, collection order under LWW,
//! the add-vs-update split, drop-against-despawn, the added-vs-changed lifecycle
//! classification (now derived from the grouping path), and serial/parallel_reduce parity.

use esc::prelude::*;
use std::collections::HashSet;

#[derive(Debug, PartialEq, Clone, Copy)]
struct Score(i32);

#[derive(Debug, PartialEq, Clone, Copy)]
struct Tag(i32);

/// Commutative sum reducer: folds every `Set` delta onto `current`. Order-independent, and
/// correct only if the reducer is handed *all* of a group's changes in one `Changes`.
fn sum_score(current: Option<&Score>, changes: Changes<Score>) -> Option<Score> {
    let start = current.map_or(0, |s| s.0);
    Some(Score(changes.into_iter().fold(start, |acc, c| match c {
        ComponentChange::Set(s) => acc + s.0,
        ComponentChange::Remove => acc,
    })))
}

fn sum_tag(current: Option<&Tag>, changes: Changes<Tag>) -> Option<Tag> {
    let start = current.map_or(0, |t| t.0);
    Some(Tag(changes.into_iter().fold(start, |acc, c| match c {
        ComponentChange::Set(t) => acc + t.0,
        ComponentChange::Remove => acc,
    })))
}

/// D2 — every system's contribution to one `(type, entity)` reaches the reducer in a
/// single `Changes`. A sum reducer over three systems must total all three deltas; a
/// dropped change would not sum to 12.
#[test]
fn multi_system_writes_to_one_pair_are_reduced_together() {
    let mut world = World::new().with_component::<Score>();
    let e = world.spawn(ComponentBundle::new().with(Score(0)));

    let add_three = move |_w: &World| Proposals::from_iter([Proposal::set(e, Score(3))]);
    let add_four = move |_w: &World| Proposals::from_iter([Proposal::set(e, Score(4))]);
    let add_five = move |_w: &World| Proposals::from_iter([Proposal::set(e, Score(5))]);

    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_reducer::<Score, _>(sum_score)
            .with_system(add_three)
            .with_system(add_four)
            .with_system(add_five),
    );
    schedule.step(&mut world);

    assert_eq!(world.get::<Score>(e), Some(&Score(12)));
}

/// D2 / LWW order — a single system's `Set`s are accumulated in push order, so
/// `LastWriteWins` keeps the last. The bucketing must not reorder within a batch.
#[test]
fn last_write_wins_keeps_collection_order_within_a_system() {
    let mut world = World::new().with_component::<Score>();
    let e = world.spawn(ComponentBundle::new().with(Score(0)));

    let writer = move |_w: &World| {
        Proposals::from_iter([
            Proposal::set(e, Score(1)),
            Proposal::set(e, Score(2)),
            Proposal::set(e, Score(9)),
        ])
    };
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(writer),
    );
    schedule.step(&mut world);

    assert_eq!(world.get::<Score>(e), Some(&Score(9)));
}

/// D3 — adds and updates mix within one step across types. An update folds onto the prior
/// value (the slot's `current`); an add starts from `None` (0). `e1` updates `Score` and
/// adds `Tag`; `e2` adds `Score` and updates `Tag` — the routing must split them per pair.
#[test]
fn add_and_update_mix_across_types_in_one_step() {
    let mut world = World::new()
        .with_component::<Score>()
        .with_component::<Tag>();
    let e1 = world.spawn(ComponentBundle::new().with(Score(10)));
    let e2 = world.spawn(ComponentBundle::new().with(Tag(20)));

    let writer = move |_w: &World| {
        Proposals::from_iter([
            Proposal::set(e1, Score(1)),
            Proposal::set(e1, Tag(1)),
            Proposal::set(e2, Score(1)),
            Proposal::set(e2, Tag(1)),
        ])
    };
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_reducer::<Score, _>(sum_score)
            .with_reducer::<Tag, _>(sum_tag)
            .with_system(writer),
    );
    schedule.step(&mut world);

    assert_eq!(world.get::<Score>(e1), Some(&Score(11))); // update: 10 + 1
    assert_eq!(world.get::<Tag>(e1), Some(&Tag(1))); // add: 0 + 1
    assert_eq!(world.get::<Score>(e2), Some(&Score(1))); // add: 0 + 1
    assert_eq!(world.get::<Tag>(e2), Some(&Tag(21))); // update: 20 + 1
}

/// D6 — a `Set` targeting an entity despawned the same step is dropped, not treated as an
/// add resurrecting the component. Despawn runs before grouping, so the victim's slot is
/// gone and the post-despawn `exists` check drops its change.
#[test]
fn set_to_entity_despawned_this_step_is_dropped() {
    let mut world = World::new().with_component::<Score>();
    let victim = world.spawn(ComponentBundle::new().with(Score(1)));
    let survivor = world.spawn(ComponentBundle::new().with(Score(1)));

    let killer = move |_w: &World| Proposals::from_iter([Proposal::despawn(victim)]);
    let writer = move |_w: &World| {
        Proposals::from_iter([
            Proposal::set(victim, Score(99)),
            Proposal::set(survivor, Score(99)),
        ])
    };
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(killer)
            .with_system(writer),
    );
    schedule.step(&mut world);

    assert!(!world.exists(victim));
    assert_eq!(world.get::<Score>(survivor), Some(&Score(99)));
    assert_eq!(world.query().with::<Score>().into_iter().count(), 1);
}

/// D6 — the added-vs-changed split follows from the grouping path (update ⟹ changed,
/// add ⟹ added), with no separate presence probe. `had` updates (changed), `gains` adds
/// (added), `loses` is removed.
#[test]
fn lifecycle_classifies_added_changed_removed_by_path() {
    let mut world = World::new()
        .with_component::<Score>()
        .with_tracked::<Score>();
    let had = world.spawn(ComponentBundle::new().with(Score(0)));
    let gains = world.spawn(ComponentBundle::new());
    let loses = world.spawn(ComponentBundle::new().with(Score(0)));

    let writer = move |_w: &World| {
        Proposals::from_iter([
            Proposal::set(had, Score(1)),
            Proposal::set(gains, Score(1)),
            Proposal::remove::<Score>(loses),
        ])
    };
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(writer),
    );
    schedule.step(&mut world); // events land in pending this tick

    let added: HashSet<EntityId> = world
        .query()
        .pending()
        .added::<Score>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    let changed: HashSet<EntityId> = world
        .query()
        .pending()
        .changed::<Score>()
        .into_iter()
        .map(|v| v.id())
        .collect();
    let removed: HashSet<EntityId> = world.pending().removed::<Score>().collect();

    assert_eq!(added, HashSet::from([gains]));
    assert_eq!(changed, HashSet::from([had]));
    assert_eq!(removed, HashSet::from([loses]));
}

/// D5 — `parallel_reduce` produces identical results to the serial reduce: two systems
/// add to every entity's `Score` and a sum reducer folds them, with grouping done the same
/// hash-free way in both modes.
#[test]
fn parallel_reduce_matches_serial() {
    fn run(parallel: bool) -> Vec<i32> {
        let mut world = World::new().with_component::<Score>();
        let ids: Vec<EntityId> = (0..100)
            .map(|i| world.spawn(ComponentBundle::new().with(Score(i))))
            .collect();
        let ids_b = ids.clone();

        let add_a = move |_w: &World| {
            ids.iter()
                .map(|&e| Proposal::set(e, Score(2)))
                .collect::<Proposals>()
        };
        let add_b = move |_w: &World| {
            ids_b
                .iter()
                .map(|&e| Proposal::set(e, Score(3)))
                .collect::<Proposals>()
        };

        let mut phase = Phase::new("p")
            .with_reducer::<Score, _>(sum_score)
            .with_system(add_a)
            .with_system(add_b);
        if parallel {
            phase = phase.parallel_reduce();
        }
        let schedule = Schedule::new().with_phase(phase);
        schedule.step(&mut world);

        let mut out: Vec<i32> = world
            .query()
            .with::<Score>()
            .into_iter()
            .map(|v| v.get::<Score>().unwrap().0)
            .collect();
        out.sort_unstable();
        out
    }

    let serial = run(false);
    let parallel = run(true);
    assert_eq!(serial, parallel);

    // Each entity's Score is i + 2 + 3 = i + 5.
    let mut expected: Vec<i32> = (0..100).map(|i| i + 5).collect();
    expected.sort_unstable();
    assert_eq!(parallel, expected);
}
