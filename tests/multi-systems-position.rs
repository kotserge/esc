//! Several systems proposing position deltas for the same entity, summed by one reducer.

use esc::prelude::*;

fn world() -> World {
    World::default().with_component::<Position>()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Position {
    x: i32,
    y: i32,
}

fn move_east(world: &World) -> Proposals {
    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|view| Proposal::set(view.id(), Position { x: 1, y: 0 }))
        .collect()
}

fn move_north(world: &World) -> Proposals {
    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|view| Proposal::set(view.id(), Position { x: 0, y: 1 }))
        .collect()
}

fn move_north_east_east(world: &World) -> Proposals {
    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|view| Proposal::set(view.id(), Position { x: 2, y: 1 }))
        .collect()
}

fn position_reducer(current: Option<&Position>, changes: Changes<Position>) -> Option<Position> {
    let mut next = current.copied().unwrap_or_default();
    for change in changes {
        match change {
            ComponentChange::Set(position) => {
                next.x += position.x;
                next.y += position.y;
            }
            ComponentChange::Remove => return None,
        }
    }
    Some(next)
}

#[test]
fn three_systems_accumulate_position_deltas() {
    let mut world = world();
    let id = world.spawn(ComponentBundle::new().with(Position::default()));

    let schedule = Schedule::new().with_phase(
        Phase::new("tick")
            .with_system(move_east)
            .with_system(move_north)
            .with_system(move_north_east_east)
            .with_reducer::<Position, _>(position_reducer),
    );

    schedule.step(&mut world);
    assert_eq!(world.get::<Position>(id), Some(&Position { x: 3, y: 2 }));

    schedule.step(&mut world);
    assert_eq!(world.get::<Position>(id), Some(&Position { x: 6, y: 4 }));

    schedule.step(&mut world);
    assert_eq!(world.get::<Position>(id), Some(&Position { x: 9, y: 6 }));
}
