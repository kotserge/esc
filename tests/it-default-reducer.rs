//! Default strategies: resolving proposals for types without a per-type reducer, and per-type reducers taking precedence.

use esc::prelude::*;

fn world() -> World {
    World::default()
        .with_component::<Health>()
        .with_component::<Score>()
}

struct Health(i32);

#[derive(Debug, PartialEq)]
struct Score(i32);

fn set_health_to_five(world: &World) -> Proposals {
    world
        .entities()
        .map(|entity| Proposal::set(entity, Health(5)))
        .collect()
}

fn add_three_to_score(world: &World) -> Proposals {
    world
        .entities()
        .map(|entity| Proposal::set(entity, Score(3)))
        .collect()
}

fn add_four_to_score(world: &World) -> Proposals {
    world
        .entities()
        .map(|entity| Proposal::set(entity, Score(4)))
        .collect()
}

fn sum_score_changes(current: Option<&Score>, changes: Changes<Score>) -> Option<Score> {
    let start = current.map_or(0, |score| score.0);
    let total = changes.into_iter().fold(start, |acc, change| match change {
        ComponentChange::Set(score) => acc + score.0,
        ComponentChange::Remove => acc,
    });
    Some(Score(total))
}

#[test]
fn default_strategy_resolves_proposals_with_no_per_type_reducer() {
    let mut world = world();
    let entity = world.spawn(ComponentBundle::new());

    let schedule = Schedule::new().with_phase(
        Phase::new("tick")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(set_health_to_five),
    );

    schedule.step(&mut world);

    assert_eq!(world.get::<Health>(entity).map(|health| health.0), Some(5));
}

#[test]
fn per_type_reducer_takes_precedence_over_default_strategy() {
    let mut world = world();
    let entity = world.spawn(ComponentBundle::new().with(Score(0)));

    let schedule = Schedule::new().with_phase(
        Phase::new("tick")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_reducer::<Score, _>(sum_score_changes)
            .with_system(add_three_to_score)
            .with_system(add_four_to_score),
    );

    schedule.step(&mut world);

    assert_eq!(world.get::<Score>(entity), Some(&Score(7)));
}
