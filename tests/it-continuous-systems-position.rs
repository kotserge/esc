//! A single system translating a position across steps.

use esc::prelude::*;

fn world() -> World {
    World::default().with_component::<Position>()
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Position {
    x: f32,
    y: f32,
}

fn translate(world: &World) -> Proposals {
    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|view| Proposal::set(view.id(), Position { x: 1.5, y: 0.0 }))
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
fn single_system_translation_accumulates() {
    let mut world = world();
    let id = world.spawn(ComponentBundle::new().with(Position::default()));

    let schedule = Schedule::new().with_phase(
        Phase::new("tick")
            .with_system(translate)
            .with_reducer(position_reducer),
    );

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
