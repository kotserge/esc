use esc_framework::prelude::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Pos {
    x: i32,
    y: i32,
}

#[derive(Clone, Copy)]
struct Alive;

/// Game of Life rule on a periodic grid.
fn life(world: &World) -> Vec<Proposal> {
    // Build a (x, y) -> entity lookup once per tick so neighbor queries are O(1).
    let by_pos: HashMap<(i32, i32), EntityId> = world
        .query()
        .with::<Pos>()
        .iter()
        .map(|c| {
            let p = c.get::<Pos>().unwrap();
            ((p.x, p.y), c.id)
        })
        .collect();

    let (w, h) = world.bounds.as_ref().expect("grid bounds required").size;
    let (w, h) = (w as i32, h as i32);

    world
        .query()
        .with::<Pos>()
        .iter()
        .map(|cell| {
            let p = cell.get::<Pos>().unwrap();
            let mut live = 0;
            for dx in -1..=1 {
                for dy in -1..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = ((p.x + dx) % w + w) % w; // periodic wrap
                    let ny = ((p.y + dy) % h + h) % h;
                    if let Some(&n) = by_pos.get(&(nx, ny)) {
                        if world.has::<Alive>(n) {
                            live += 1;
                        }
                    }
                }
            }
            match (cell.has::<Alive>(), live) {
                (true, 2) | (true, 3) | (false, 3) => Proposal::set(cell.id, Alive),
                _ => Proposal::remove::<Alive>(cell.id),
            }
        })
        .collect()
}

fn alive_cells(world: &World) -> HashSet<(i32, i32)> {
    world
        .query()
        .with::<Pos>()
        .with::<Alive>()
        .iter()
        .map(|c| {
            let p = c.get::<Pos>().unwrap();
            (p.x, p.y)
        })
        .collect()
}

pub struct LastWriteWins;
impl<C: Component> Reducer<C> for LastWriteWins {
    fn reduce(&self, _: Option<&C>, mut cs: Vec<ComponentChange<C>>) -> Option<C> {
        match cs.pop()? {
            ComponentChange::Set(v) => Some(v),
            ComponentChange::Remove => None,
        }
    }
}

#[test]
fn blinker_oscillates_with_period_two() {
    let mut world = World::new(Some(Bounds {
        size: (5, 5),
        boundary: BoundaryConditions::Periodic,
    }));

    // Spawn an entity at every grid coordinate.
    // Mark a vertical 3-cell line as alive — this is the blinker.
    //
    //   . . . . .
    //   . . # . .
    //   . . # . .
    //   . . # . .
    //   . . . . .
    for y in 0..5 {
        for x in 0..5 {
            let id = world.spawn().with(Pos { x, y }).id();
            if x == 2 && (1..=3).contains(&y) {
                world.insert(id, Alive);
            }
        }
    }

    let schedule = Schedule::new()
        .system(life)
        .reducer::<Alive, _>(LastWriteWins);

    let vertical: HashSet<(i32, i32)> = [(2, 1), (2, 2), (2, 3)].into_iter().collect();
    let horizontal: HashSet<(i32, i32)> = [(1, 2), (2, 2), (3, 2)].into_iter().collect();

    assert_eq!(alive_cells(&world), vertical, "initial state");

    schedule.tick(&mut world);
    assert_eq!(alive_cells(&world), horizontal, "after 1 tick");

    schedule.tick(&mut world);
    assert_eq!(
        alive_cells(&world),
        vertical,
        "after 2 ticks (returned to start)"
    );
}
