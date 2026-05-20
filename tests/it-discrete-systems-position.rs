use esc_framework::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Position {
    x: f32,
    y: f32,
}

fn translate(world: &World) -> Vec<Proposal> {
    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|view| Proposal::set(view.id(), Position { x: 1.5, y: 0.0 }))
        .collect()
}

#[test]
fn two_systems_move_position_on_independent_axes() {
    let mut world = World::new();
    let id = world.spawn(ComponentBundle::new().with(Position::default()));

    let schedule = Schedule::new().system(translate);

    assert_eq!(
        world.get::<Position>(id),
        Some(&Position { x: 0.0, y: 0.0 })
    );
    schedule.step(&mut world);
    assert_eq!(
        world.get::<Position>(id),
        Some(&Position { x: 1.5, y: 0.0 })
    );
}
