use esc_framework::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Position {
    x: i32,
    y: i32,
}

fn move_east(world: &World) -> Vec<Proposal> {
    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|view| Proposal::set(view.id(), Position { x: 1, y: 0 }))
        .collect()
}

fn move_north(world: &World) -> Vec<Proposal> {
    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|view| Proposal::set(view.id(), Position { x: 0, y: 1 }))
        .collect()
}

fn move_north_east_east(world: &World) -> Vec<Proposal> {
    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|view| Proposal::set(view.id(), Position { x: 2, y: 1 }))
        .collect()
}

fn position_reducer(
    current: Option<&Position>,
    changes: Vec<ComponentChange<Position>>,
) -> Option<Position> {
    let mut next = current.copied().unwrap_or_default();
    for change in changes {
        match change {
            ComponentChange::Set(p) => {
                next.x += p.x;
                next.y += p.y;
            }
            ComponentChange::Remove => return None,
        }
    }
    Some(next)
}

#[test]
fn two_systems_move_position_on_independent_axes() {
    let mut world = World::new();
    let id = world.spawn(ComponentBundle::new().with(Position::default()));

    let schedule = Schedule::new()
        .system(move_east)
        .system(move_north)
        .system(move_north_east_east)
        .reducer::<Position, _>(position_reducer);

    schedule.step(&mut world);
    assert_eq!(world.get::<Position>(id), Some(&Position { x: 3, y: 2 }));

    schedule.step(&mut world);
    assert_eq!(world.get::<Position>(id), Some(&Position { x: 6, y: 4 }));

    schedule.step(&mut world);
    assert_eq!(world.get::<Position>(id), Some(&Position { x: 9, y: 6 }));
}
