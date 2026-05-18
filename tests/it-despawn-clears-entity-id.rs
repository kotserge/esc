use esc_framework::prelude::*;

#[derive(Clone, Copy)]
struct Marker;

struct LastWriteWins;
impl<C: Component> Reducer<C> for LastWriteWins {
    fn reduce(&self, _: Option<&C>, mut cs: Vec<ComponentChange<C>>) -> Option<C> {
        match cs.pop()? {
            ComponentChange::Set(v) => Some(v),
            ComponentChange::Remove => None,
        }
    }
}

#[test]
fn despawn_clears_contains() {
    let mut world = World::new();
    let e = world.spawn(ComponentBundle::new());
    assert!(world.contains(e));

    world.despawn(e);
    assert!(!world.contains(e));
}

#[test]
fn despawn_removes_entity_from_unfiltered_query() {
    let mut world = World::new();
    let a = world.spawn(ComponentBundle::new());
    let b = world.spawn(ComponentBundle::new());
    let c = world.spawn(ComponentBundle::new());

    world.despawn(b);

    let remaining: Vec<EntityId> = world.query().into_iter().map(|v| v.id()).collect();
    assert_eq!(remaining.len(), 2);
    assert!(remaining.contains(&a));
    assert!(remaining.contains(&c));
    assert!(!remaining.contains(&b));
}

#[test]
fn set_proposal_targeting_prior_tick_despawn_is_dropped() {
    let mut world = World::new();
    let target = world.spawn(ComponentBundle::new());

    let despawn_target = move |_: &World| vec![Proposal::despawn(target)];
    Schedule::new()
        .system(despawn_target)
        .reducer::<Marker, _>(LastWriteWins)
        .step(&mut world);

    assert!(!world.contains(target), "despawned this tick");

    let revive_target = move |_: &World| vec![Proposal::set(target, Marker)];
    Schedule::new()
        .system(revive_target)
        .reducer::<Marker, _>(LastWriteWins)
        .step(&mut world);

    assert!(
        !world.contains(target),
        "Set against an entity despawned in a previous tick must be dropped, not resurrect it"
    );
    assert!(world.get::<Marker>(target).is_none());
}
