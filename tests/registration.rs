//! Component-registration policy.
//!
//! A component type must be registered before it is used in any way, and
//! registration is per-world. An unregistered type is assumed not to exist in the
//! simulation, so every path that names it - reads, checks, writes, proposals, and
//! tracking - panics rather than silently treating the type as absent.

use esc::prelude::*;

struct Registered(i32);
// Never registered on any world below.
struct Never;

fn world() -> World {
    World::new().with_component::<Registered>()
}

// --- reads / checks on an unregistered type panic ---

#[test]
#[should_panic(expected = "used before World::register")]
fn get_unregistered_panics() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new().with(Registered(1)));
    let _ = world.get::<Never>(e);
}

#[test]
#[should_panic(expected = "used before World::register")]
fn contains_unregistered_panics() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new().with(Registered(1)));
    let _ = world.contains::<Never>(e);
}

#[test]
#[should_panic(expected = "used before World::register")]
fn remove_unregistered_panics() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new().with(Registered(1)));
    let _ = world.remove::<Never>(e);
}

#[test]
#[should_panic(expected = "used before World::register")]
fn track_unregistered_panics() {
    let mut world = world();
    world.track::<Never>();
}

// --- writes on an unregistered type panic ---

#[test]
#[should_panic(expected = "used before World::register")]
fn insert_unregistered_panics() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new().with(Registered(1)));
    world.insert(e, Never);
}

// --- proposals targeting an unregistered type panic at apply, naming the TypeId ---

#[test]
#[should_panic(expected = "unregistered component type")]
fn spawn_proposal_unregistered_panics() {
    let mut world = world();
    let spawn =
        |_w: &World| Proposals::from_iter([Proposal::spawn(ComponentBundle::new().with(Never))]);
    let schedule = Schedule::new().with_phase(Phase::new("p").with_system(spawn));
    schedule.step(&mut world);
}

#[test]
#[should_panic(expected = "unregistered component type")]
fn set_proposal_unregistered_panics() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new().with(Registered(1)));
    let set = move |_w: &World| Proposals::from_iter([Proposal::set(e, Never)]);
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(set),
    );
    schedule.step(&mut world);
}

#[test]
#[should_panic(expected = "unregistered component type")]
fn remove_proposal_unregistered_panics() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new().with(Registered(1)));
    let remove = move |_w: &World| Proposals::from_iter([Proposal::remove::<Never>(e)]);
    let schedule = Schedule::new().with_phase(
        Phase::new("p")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(remove),
    );
    schedule.step(&mut world);
}

// --- positive: registration is idempotent and per-world ---

#[test]
fn registration_is_idempotent() {
    let mut world = World::new();
    world.register::<Registered>();
    world.register::<Registered>(); // second call is a no-op, not a panic
    let e = world.spawn(ComponentBundle::new().with(Registered(7)));
    assert_eq!(world.get::<Registered>(e).map(|r| r.0), Some(7));
}

#[test]
#[should_panic(expected = "used before World::register")]
fn registration_is_per_world() {
    let mut a = World::new();
    a.register::<Registered>();
    // A second world that never registers `Registered`.
    let mut b = World::new();
    let e = b.spawn(ComponentBundle::new());
    let _ = b.get::<Registered>(e); // panics: `Registered` is unknown to world `b`
}

// --- a reducer for an unregistered type panics at step ---

fn drop_never(_current: Option<&Never>, _changes: Changes<Never>) -> Option<Never> {
    None
}

#[test]
#[should_panic(expected = "not registered on the world")]
fn reducer_for_unregistered_type_panics_at_step() {
    let mut world = world();
    world.spawn(ComponentBundle::new().with(Registered(0)));
    let phase = Phase::new("p")
        .with_reducer(drop_never)
        .with_system(|_w: &World| Proposals::new());
    phase.step(&mut world);
}
