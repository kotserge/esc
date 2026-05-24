# Idea - Motivation: Mutable resource access in the evolution simulation's food system

The `description.md` for this idea cites the evolution simulation's `FoodGrid` as the load-bearing example. This document is the concrete before / after: every file and signature that would change, and the specific improvements those changes produce.

The evolution simulation is the project under `evolution-simulation/`; the food code lives in `src/game/resources/food_grid.rs` and `src/game/systems/{microbe_eat,food_growth,spawn_food}.rs`. Read pointers, not the actual files, are what matters here — the line counts and code shapes are accurate as of writing.

## The resource itself

**Before** (`src/game/resources/food_grid.rs`):

```rust
pub struct FoodGrid {
    pub cells: Mutex<HashMap<(u32, u32), f32>>,
    pub cap: f32,
    pub growth_rate: f32,
}

pub fn deposit(cells: &mut HashMap<(u32, u32), f32>, key: (u32, u32),
               amount: f32, bounds: (u32, u32), cap: f32) { ... }
pub fn spill(cells: &mut HashMap<(u32, u32), f32>, origin: (u32, u32),
             surplus: f32, bounds: (u32, u32), cap: f32) { ... }
```

`Mutex` exists only because `Resource: Send + Sync` and `&World` doesn't expose mutable access. `deposit` and `spill` are free functions because they can't be methods — there is no `self` to call them on while the `Mutex` is locked elsewhere. `cap` is threaded through every signature because the helpers can't reach back into the resource.

**After**:

```rust
pub struct FoodGrid {
    pub cells: HashMap<(u32, u32), f32>,
    pub cap: f32,
    pub growth_rate: f32,
}

impl FoodGrid {
    pub fn deposit(&mut self, key: (u32, u32), amount: f32, bounds: (u32, u32)) { ... }
    pub fn spill(&mut self, origin: (u32, u32), surplus: f32, bounds: (u32, u32)) { ... }

    pub fn take_bite(&mut self, key: (u32, u32), bite_size: f32) -> f32 {
        let Some(value) = self.cells.get_mut(&key) else { return 0.0; };
        let bite = (*value).min(bite_size);
        if bite <= 0.0 { return 0.0; }
        *value -= bite;
        if *value <= 0.0 { self.cells.remove(&key); }
        bite
    }

    pub fn grow(&mut self, bounds: (u32, u32)) {
        let mut surpluses: Vec<((u32, u32), f32)> = Vec::new();
        for (key, value) in self.cells.iter_mut() {
            let grown = *value * self.growth_rate;
            *value = grown.min(self.cap);
            let surplus = grown - *value;
            if surplus > 0.0 { surpluses.push((*key, surplus)); }
        }
        for (key, surplus) in surpluses { self.spill(key, surplus, bounds); }
    }
}
```

`Mutex` is gone. `cap` is on `self`, never threaded again. Mutation logic that was sprawled across system bodies (`take_bite`, `grow`) moves *into* the resource as named methods.

## `microbe_eat`

**Before** (23 lines, dominated by a borrow-checker dance):

```rust
pub fn microbe_eat(world: &World) -> Vec<Proposal> {
    let grid = world.resource::<FoodGrid>().expect("food grid required");
    let mut cells = grid.cells.lock().unwrap();
    if cells.is_empty() { return Vec::new(); }

    let mut proposals = Vec::new();
    for entity in world.query().with::<Microbe>() {
        let position = entity.get::<Position>().unwrap();
        let key = (position.x, position.y);
        let bite_size = entity.get::<Bite>().unwrap().value;

        let (bite, remaining) = {
            let Some(value) = cells.get_mut(&key) else { continue; };
            let bite = (*value).min(bite_size);
            if bite <= 0.0 { continue; }
            *value -= bite;
            (bite, *value)
        };
        proposals.push(Proposal::set::<Energy>(entity.id(), Energy::with_value(bite as i32)));
        if remaining <= 0.0 { cells.remove(&key); }
    }
    proposals
}
```

**After** (12 lines, flat):

```rust
pub fn microbe_eat(world: &World, food: &mut FoodGrid) -> Vec<Proposal> {
    let mut proposals = Vec::new();
    for entity in world.query().with::<Microbe>() {
        let position = entity.get::<Position>().unwrap();
        let bite_size = entity.get::<Bite>().unwrap().value;

        let bite = food.take_bite((position.x, position.y), bite_size);
        if bite > 0.0 {
            proposals.push(Proposal::set::<Energy>(entity.id(), Energy::with_value(bite as i32)));
        }
    }
    proposals
}
```

The block expression dance — present in the original to scope the borrow on `cells` away from the later `cells.remove(&key)` — collapses entirely because the lifetime escape lives inside `FoodGrid::take_bite` now, behind one clean signature.

## `food_growth`

**Before** (18 lines, including the cap/growth_rate hoist):

```rust
pub fn food_growth(world: &World) -> Vec<Proposal> {
    let bounds = world.resource::<GridBounds2D>().expect("grid bounds required").size;
    let grid = world.resource::<FoodGrid>().expect("food grid required");
    let cap = grid.cap;
    let growth_rate = grid.growth_rate;
    let mut cells = grid.cells.lock().unwrap();

    let mut surpluses: Vec<((u32, u32), f32)> = Vec::new();
    for (key, value) in cells.iter_mut() {
        let grown = *value * growth_rate;
        *value = grown.min(cap);
        let surplus = grown - *value;
        if surplus > 0.0 { surpluses.push((*key, surplus)); }
    }
    for (key, surplus) in surpluses { spill(&mut cells, key, surplus, bounds, cap); }
    Vec::new()
}
```

**After** (4 lines):

```rust
pub fn food_growth(world: &World, food: &mut FoodGrid) -> Vec<Proposal> {
    let bounds = world.resource::<GridBounds2D>().expect("grid bounds required").size;
    food.grow(bounds);
    Vec::new()
}
```

## `spawn_food`

**Before** (16 lines):

```rust
pub fn spawn_food(world: &World) -> Vec<Proposal> {
    let bounds = world.resource::<GridBounds2D>().expect("grid bounds required").size;
    let spawner = world.resource::<FoodSpawner>().expect("food spawner required");
    let grid = world.resource::<FoodGrid>().expect("food grid required");
    let cap = grid.cap;
    let mut cells = grid.cells.lock().unwrap();

    for _ in 0..spawner.spawn_rate {
        let key = (rand::random::<u32>() % bounds.0, rand::random::<u32>() % bounds.1);
        deposit(&mut cells, key, spawner.food_energy, bounds, cap);
    }
    Vec::new()
}
```

**After** (10 lines):

```rust
pub fn spawn_food(world: &World, food: &mut FoodGrid) -> Vec<Proposal> {
    let bounds = world.resource::<GridBounds2D>().expect("grid bounds required").size;
    let spawner = world.resource::<FoodSpawner>().expect("food spawner required");

    for _ in 0..spawner.spawn_rate {
        let key = (rand::random::<u32>() % bounds.0, rand::random::<u32>() % bounds.1);
        food.deposit(key, spawner.food_energy, bounds);
    }
    Vec::new()
}
```

The system needs both `&mut FoodGrid` and read access to `FoodSpawner`. Read-only access continues to flow through `world.resource::<R>()`; mutable access is the typed parameter. This is one of the open design questions in `description.md` (D3) — assume "yes, both work" for this motivation.

## `randomize` and `clear` (outside systems, on `&mut World`)

`Game::randomize` and `Game::clear` are called from input handlers, not from the schedule. They already have `&mut self.world`, so they need a `World::resource_mut::<R>()` accessor:

```rust
// In randomize:
let food = self.world.resource_mut::<FoodGrid>().expect("food grid required");
for x in 0..bounds.0 {
    for y in 0..bounds.1 {
        if rand::random::<f32>() < food_density {
            food.deposit((x, y), food_energy, bounds);
        }
    }
}

// In clear:
self.world.resource_mut::<FoodGrid>().expect("food grid required").cells.clear();
```

Same `food.deposit(...)` shape as inside systems — no lock dance, methods on the resource. The `World` API gets one new entry point (`resource_mut`); everything else is the existing call site, minus the `Mutex`.

## Concrete improvements, ranked

1. **`Mutex` deleted.** No `.lock().unwrap()` boilerplate; no `Mutex` import; one fewer thing to forget. Drops the per-call lock cost (small, but real).
2. **Methods on `FoodGrid`, not free functions.** `food.deposit(key, amount, bounds)` reads like English; `deposit(&mut cells, key, amount, bounds, cap)` reads like five threaded arguments. `cap` lives on `self` and is never passed explicitly again.
3. **Mutation logic encapsulated where it belongs.** `microbe_eat`'s `get_mut`-then-`remove` borrow dance moves *inside* `FoodGrid::take_bite` behind a clean `fn(&mut self, key, bite_size) -> f32`. System bodies become flat orchestration: "for each microbe, bite, propose energy."
4. **System signatures match reality.** `microbe_eat`, `food_growth`, and `spawn_food` *do* mutate; the signature now says so. The current "read-only system that's actually a writer via interior mutability" pattern is a small lie the type system never catches — gone post-feature.
5. **Line count.** System bodies go from ~57 lines total to ~26. The deleted lines are all framework-workaround noise — domain logic moves to `FoodGrid` methods where it's reusable from `randomize` and `clear` too (and was, but only via the same awkward path).
6. **Scheduler can prove disjoint access.** Today the scheduler must assume any system might mutate any resource through interior mutability; after this feature, only systems declaring `&mut FoodGrid` write to it, and everything else (`microbe_direction`, `microbe_movement`, `microbe_hunger`, `microbe_die`, `microbe_reproduction`) is provably read-only with respect to the grid. That's the foundation `docs/feature/3-parallel-systems` stands on — without declared write access, parallel scheduling is unsafe by construction.

## What does NOT improve

- **Cascading spillover** still lives inside `FoodGrid::spill` doing iterative mutation. It's just cleaner (method on `self` instead of free function over a bare `HashMap`); not architecturally different. The semantics are unchanged.
- **Per-tick growth cost** is still O(F') — every non-empty cell. Lifecycle events / lazy growth would be needed to change that; this feature doesn't touch it.
- **Render path** still iterates all food positions. Unchanged.

The wins are clarity, architectural honesty, and forward-compatibility with parallel scheduling — not raw per-tick performance.

## Implications for `description.md`'s open questions

The before/after above implicitly takes a position on several of the open questions in `description.md`:

- **D1 (signature shape)**: the "extra positional parameter" form (`fn(world: &World, food: &mut FoodGrid) -> Vec<Proposal>`) is what reads cleanest here. The bevy-style `SystemParam` machinery would also work, but isn't needed to land the food cleanup.
- **D2 (multiple mut resources per system)**: not needed for this consumer. None of the food systems write to two resources.
- **D3 (read-only access from mutable systems)**: needed. `spawn_food` writes `FoodGrid`, reads `FoodSpawner` and `GridBounds2D`. The read path stays `world.resource::<R>()`.
- **D6 (spawn/despawn from a mutable system)**: not needed. The food systems are pure grid-mutation; entity spawn/despawn stays proposal-driven.
- **D7 (proposal pipeline interaction)**: the food systems emit Energy proposals after mutating the grid. The natural read is "mutation applied during `system.run`; proposals applied at reduce phase, against post-mutation world state." That ordering is what the before/after assumes.

These aren't binding decisions for the framework — just the path of least resistance from the food consumer's side. Other consumers might push different defaults.
