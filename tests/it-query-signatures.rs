//! Bitset-signature query coverage (feature 10, step 2).
//!
//! `with` / `without` filters now reduce to `u64` mask tests against each entity's
//! component signature. These pin that the mask path returns the same entity sets the
//! per-column probe did — including multi-`with`, mixed `with`/`without`, the
//! lenient handling of unregistered types — and that the 64-type signature cap is
//! enforced on registration.

use esc::prelude::*;
use std::collections::HashSet;

#[derive(Clone, Copy)]
struct A;
#[derive(Clone, Copy)]
struct B;
#[derive(Clone, Copy)]
struct C;
// Deliberately never registered — exercises the lenient-read path.
struct Unregistered;

fn world() -> World {
    World::default()
        .with_component::<A>()
        .with_component::<B>()
        .with_component::<C>()
}

fn ids(query: esc::Query<'_>) -> HashSet<EntityId> {
    query.into_iter().map(|v| v.id()).collect()
}

#[test]
fn multi_with_requires_every_listed_component() {
    let mut world = world();
    let ab = world.spawn(ComponentBundle::new().with(A).with(B));
    let abc = world.spawn(ComponentBundle::new().with(A).with(B).with(C));
    let a_only = world.spawn(ComponentBundle::new().with(A));
    let _b_only = world.spawn(ComponentBundle::new().with(B));

    assert_eq!(
        ids(world.query().with::<A>().with::<B>()),
        HashSet::from([ab, abc])
    );
    assert_eq!(
        ids(world.query().with::<A>().with::<B>().with::<C>()),
        HashSet::from([abc])
    );
    assert_eq!(
        ids(world.query().with::<A>()),
        HashSet::from([ab, abc, a_only])
    );
}

#[test]
fn mixed_with_and_without() {
    let mut world = world();
    let a_only = world.spawn(ComponentBundle::new().with(A));
    let _ab = world.spawn(ComponentBundle::new().with(A).with(B));
    let ac = world.spawn(ComponentBundle::new().with(A).with(C));

    // Has A, lacks B.
    assert_eq!(
        ids(world.query().with::<A>().without::<B>()),
        HashSet::from([a_only, ac])
    );
    // Has A and C, lacks B.
    assert_eq!(
        ids(world.query().with::<A>().with::<C>().without::<B>()),
        HashSet::from([ac])
    );
}

#[test]
fn without_only_includes_componentless_entities() {
    let mut world = world();
    let empty = world.spawn(ComponentBundle::new());
    let a_only = world.spawn(ComponentBundle::new().with(A));
    let _b_only = world.spawn(ComponentBundle::new().with(B));

    // Everything that lacks B — including the entity with no components at all.
    assert_eq!(
        ids(world.query().without::<B>()),
        HashSet::from([empty, a_only])
    );
}

#[test]
fn unregistered_with_type_matches_nothing() {
    let mut world = world();
    world.spawn(ComponentBundle::new().with(A));
    world.spawn(ComponentBundle::new().with(A).with(B));

    // Nothing can ever carry an unregistered type, so requiring it is empty…
    assert_eq!(world.query().with::<Unregistered>().into_iter().count(), 0);
    // …and it makes any combined `with` empty too.
    assert_eq!(
        world
            .query()
            .with::<A>()
            .with::<Unregistered>()
            .into_iter()
            .count(),
        0
    );
}

#[test]
fn unregistered_without_type_is_a_noop_constraint() {
    let mut world = world();
    let a = world.spawn(ComponentBundle::new().with(A));
    let b = world.spawn(ComponentBundle::new().with(B));

    // Nothing carries the unregistered type, so excluding it excludes nobody.
    assert_eq!(
        ids(world.query().without::<Unregistered>()),
        HashSet::from([a, b])
    );
    assert_eq!(
        ids(world.query().with::<A>().without::<Unregistered>()),
        HashSet::from([a])
    );
}

// --- The 64-type signature cap ---

struct Marker<const N: usize>;

/// Registers `Marker<n>` for each listed `n`.
macro_rules! register_markers {
    ($world:expr; $($n:literal)*) => {
        $( $world.register::<Marker<$n>>(); )*
    };
}

/// Registers `Marker<0>..=Marker<63>` — exactly fills the 64-bit signature.
fn register_all_64(world: &mut World) {
    register_markers!(world;
        0  1  2  3  4  5  6  7  8  9
        10 11 12 13 14 15 16 17 18 19
        20 21 22 23 24 25 26 27 28 29
        30 31 32 33 34 35 36 37 38 39
        40 41 42 43 44 45 46 47 48 49
        50 51 52 53 54 55 56 57 58 59
        60 61 62 63);
}

#[test]
fn sixty_four_types_register_and_the_top_bit_queries() {
    let mut world = World::new();
    register_all_64(&mut world);

    // The highest id (bit 63) must still set and match through the u64 mask.
    let e = world.spawn(ComponentBundle::new().with(Marker::<63>));
    world.spawn(ComponentBundle::new().with(Marker::<0>));

    assert_eq!(ids(world.query().with::<Marker<63>>()), HashSet::from([e]));
}

#[test]
#[should_panic(expected = "cannot register more than 64 component types")]
fn registering_a_sixty_fifth_type_panics() {
    let mut world = World::new();
    register_all_64(&mut world); // ids 0..=63 fill the mask
    world.register::<Marker<64>>(); // the 65th has no bit to occupy
}
