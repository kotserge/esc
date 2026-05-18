use crate::{
    bundle::ComponentBundle,
    component::Component,
    entity::EntityId,
    erased::{ChangeErased, Erased, ErasedReducer},
    reducer::Reducer,
    system::{Proposal, ProposalKind, System},
    world::World,
};
use std::{
    any::TypeId,
    collections::{HashMap, HashSet},
};

#[derive(Default)]
pub struct Schedule {
    systems: Vec<Box<dyn System>>,
    reducers: HashMap<TypeId, Box<dyn ErasedReducer>>,
}

impl Schedule {
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn system<S: System + 'static>(mut self, s: S) -> Self {
        self.systems.push(Box::new(s));
        self
    }

    #[must_use]
    pub fn reducer<C: Component, R: Reducer<C>>(mut self, r: R) -> Self {
        self.reducers
            .insert(TypeId::of::<C>(), Box::new(Erased::<C, R>::new(r)));
        self
    }

    pub fn step(&self, world: &mut World) {
        // Scheduling is sequential today; the Send + Sync bounds on System / Component / Reducer
        // are kept so introducing parallel execution later is a non-breaking change.
        let batches: Vec<Vec<Proposal>> = self.systems.iter().map(|s| s.run(world)).collect();

        // Bucket
        let mut by_component: HashMap<(TypeId, EntityId), Vec<ChangeErased>> = HashMap::new();
        let mut spawns: Vec<ComponentBundle> = Vec::new();
        let mut despawns: HashSet<EntityId> = HashSet::new();

        for batch in batches {
            for Proposal(kind) in batch {
                match kind {
                    ProposalKind::Set {
                        entity,
                        type_id,
                        value,
                    } => {
                        by_component
                            .entry((type_id, entity))
                            .or_default()
                            .push(ChangeErased::Set(value));
                    }
                    ProposalKind::Remove { entity, type_id } => {
                        by_component
                            .entry((type_id, entity))
                            .or_default()
                            .push(ChangeErased::Remove);
                    }
                    ProposalKind::Spawn { bundle } => spawns.push(bundle),
                    ProposalKind::Despawn { entity } => {
                        despawns.insert(entity);
                    }
                }
            }
        }

        by_component.retain(|(_, e), _| !despawns.contains(e) && world.contains(*e));
        for e in &despawns {
            world.despawn(*e);
        }

        let resolved: Vec<_> = by_component
            .into_iter()
            .map(|((tid, e), changes)| {
                let reducer = self
                    .reducers
                    .get(&tid)
                    .unwrap_or_else(|| panic!("schedule has no reducer registered for {:?}", tid));
                let current = world.raw_get(&tid, e);
                (tid, e, reducer.reduce(current, changes))
            })
            .collect();

        for (tid, e, next) in resolved {
            match next {
                Some(v) => world.raw_insert(tid, e, v),
                None => {
                    world.raw_remove(tid, e);
                }
            }
        }
        for bundle in spawns {
            world.spawn(bundle);
        }
    }
}
