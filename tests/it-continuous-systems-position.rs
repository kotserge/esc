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
fn single_system_translation_accumulates() {
    let mut world = World::new();
    let id = world.spawn(Components::new().with(Position::default()));

    let schedule = Schedule::new().system(translate).reducer(position_reducer);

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
