use esc_framework::prelude::*;
use std::collections::{HashMap, HashSet};

// Components

struct Position {
    x: i32,
    y: i32,
}

struct Alive;

// Resources

struct GridBounds2D {
    size: (i32, i32),
}

// Systems

fn life(world: &World) -> Vec<Proposal> {
    let by_position = get_entities_by_position(world);

    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|cell| {
            let living_neighbors =
                count_living_neighbors(world, &by_position, cell.get::<Position>().unwrap());
            match (cell.contains::<Alive>(), living_neighbors) {
                (true, 2) | (true, 3) | (false, 3) => Proposal::set(cell.id(), Alive),
                _ => Proposal::remove::<Alive>(cell.id()),
            }
        })
        .collect()
}

// Reducers

fn last_write_wins<C: Component>(
    _current: Option<&C>,
    mut changes: Vec<ComponentChange<C>>,
) -> Option<C> {
    match changes.pop()? {
        ComponentChange::Set(value) => Some(value),
        ComponentChange::Remove => None,
    }
}

#[test]
fn blinker_oscillates_with_period_two() {
    let mut world = World::new();
    world.insert_resource(GridBounds2D { size: (5, 5) });

    for y in 0..5 {
        for x in 0..5 {
            let id = world.spawn(ComponentBundle::new().with(Position { x, y }));
            if x == 2 && (1..=3).contains(&y) {
                world.insert(id, Alive);
            }
        }
    }

    let schedule = Schedule::new()
        .with_system(life)
        .with_reducer::<Alive, _>(last_write_wins);

    let vertical: HashSet<(i32, i32)> = [(2, 1), (2, 2), (2, 3)].into_iter().collect();
    let horizontal: HashSet<(i32, i32)> = [(1, 2), (2, 2), (3, 2)].into_iter().collect();

    assert_eq!(alive_cells(&world), vertical, "initial state");

    schedule.step(&mut world);
    assert_eq!(alive_cells(&world), horizontal, "after 1 tick");

    schedule.step(&mut world);
    assert_eq!(
        alive_cells(&world),
        vertical,
        "after 2 ticks (returned to start)"
    );
}

// Util

fn count_living_neighbors(
    world: &World,
    by_position: &HashMap<(i32, i32), EntityId>,
    position: &Position,
) -> i32 {
    let (width, height) = world
        .resource::<GridBounds2D>()
        .expect("grid bounds required")
        .size;

    let mut living_neighbors = 0;
    for delta_x in -1..=1 {
        for delta_y in -1..=1 {
            if delta_x == 0 && delta_y == 0 {
                continue;
            }
            let neighbor_x = ((position.x + delta_x) % width + width) % width;
            let neighbor_y = ((position.y + delta_y) % height + height) % height;
            if let Some(&neighbor) = by_position.get(&(neighbor_x, neighbor_y))
                && world.contains::<Alive>(neighbor)
            {
                living_neighbors += 1;
            }
        }
    }
    living_neighbors
}

fn get_entities_by_position(world: &World) -> HashMap<(i32, i32), EntityId> {
    let by_position: HashMap<(i32, i32), EntityId> = world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|cell| {
            let position = cell.get::<Position>().unwrap();
            ((position.x, position.y), cell.id())
        })
        .collect();
    by_position
}

fn alive_cells(world: &World) -> HashSet<(i32, i32)> {
    world
        .query()
        .with::<Position>()
        .with::<Alive>()
        .into_iter()
        .map(|cell| {
            let position = cell.get::<Position>().unwrap();
            (position.x, position.y)
        })
        .collect()
}
