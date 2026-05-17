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
    let mut world = World::new(None);
    let e = world.spawn().id();
    assert!(world.contains(e));

    world.despawn(e);
    assert!(!world.contains(e));
}

#[test]
fn despawn_removes_entity_from_unfiltered_query() {
    let mut world = World::new(None);
    let a = world.spawn().id();
    let b = world.spawn().id();
    let c = world.spawn().id();

    world.despawn(b);

    let remaining: Vec<EntityId> = world.query().iter().map(|v| v.id).collect();
    assert_eq!(remaining.len(), 2);
    assert!(remaining.contains(&a));
    assert!(remaining.contains(&c));
    assert!(!remaining.contains(&b));
}

#[test]
fn set_proposal_targeting_prior_tick_despawn_is_dropped() {
    let mut world = World::new(None);
    let target = world.spawn().id();

    let despawn_target = move |_: &World| vec![Proposal::despawn(target)];
    Schedule::new()
        .system(despawn_target)
        .reducer::<Marker, _>(LastWriteWins)
        .tick(&mut world);

    assert!(!world.contains(target), "despawned this tick");

    let revive_target = move |_: &World| vec![Proposal::set(target, Marker)];
    Schedule::new()
        .system(revive_target)
        .reducer::<Marker, _>(LastWriteWins)
        .tick(&mut world);

    assert!(
        !world.contains(target),
        "Set against an entity despawned in a previous tick must be dropped, not resurrect it"
    );
    assert!(world.get::<Marker>(target).is_none());
}
