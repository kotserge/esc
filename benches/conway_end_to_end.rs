use criterion::{Criterion, criterion_group, criterion_main};
use esc::prelude::*;
use std::collections::HashMap;

struct Position {
    x: i32,
    y: i32,
}

struct Alive;

struct GridBounds2D {
    size: (i32, i32),
}

fn life(world: &World) -> Proposals {
    let by_position = get_entities_by_position(world);
    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|cell| {
            let pos = cell.get::<Position>().unwrap();
            let living_neighbors = count_living_neighbors(world, &by_position, pos);
            match (cell.contains::<Alive>(), living_neighbors) {
                (true, 2) | (true, 3) | (false, 3) => Proposal::set(cell.id(), Alive),
                _ => Proposal::remove::<Alive>(cell.id()),
            }
        })
        .collect()
}

fn count_living_neighbors(
    world: &World,
    by_position: &HashMap<(i32, i32), EntityId>,
    position: &Position,
) -> i32 {
    let (w, h) = world.resource::<GridBounds2D>().unwrap().size;
    let mut n = 0;
    for dx in -1..=1 {
        for dy in -1..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let nx = ((position.x + dx) % w + w) % w;
            let ny = ((position.y + dy) % h + h) % h;
            if let Some(&neighbor) = by_position.get(&(nx, ny))
                && world.contains::<Alive>(neighbor)
            {
                n += 1;
            }
        }
    }
    n
}

fn get_entities_by_position(world: &World) -> HashMap<(i32, i32), EntityId> {
    world
        .query()
        .with::<Position>()
        .into_iter()
        .map(|view| {
            let p = view.get::<Position>().unwrap();
            ((p.x, p.y), view.id())
        })
        .collect()
}

fn build_world(side: i32) -> World {
    let mut world = World::new()
        .with_component::<Position>()
        .with_component::<Alive>();
    world.insert_resource(GridBounds2D { size: (side, side) });
    for y in 0..side {
        for x in 0..side {
            let id = world.spawn(ComponentBundle::new().with(Position { x, y }));
            // Seed a sparse stable pattern so the bench isn't a degenerate all-dead state.
            if (x + y) % 7 == 0 {
                world.insert(id, Alive);
            }
        }
    }
    world
}

fn conway_end_to_end(c: &mut Criterion) {
    let schedule = Schedule::new().with_phase(
        Phase::new("tick")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(life),
    );
    c.bench_function("conway_end_to_end/100x100", |b| {
        let mut world = build_world(100);
        b.iter(|| schedule.step(&mut world));
    });
}

criterion_group!(benches, conway_end_to_end);
criterion_main!(benches);
