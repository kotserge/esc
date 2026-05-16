use crate::{
    component::Component,
    entity::EntityId,
    reducer::{ComponentChange, Reducer},
    system::{Proposal, System},
    world::World,
};
use std::{
    any::Any,
    any::TypeId,
    collections::{HashMap, HashSet},
    marker::PhantomData,
};

pub struct Schedule {
    systems: Vec<Box<dyn System>>,
    reducers: HashMap<TypeId, Box<dyn ErasedReducer>>,
}

impl Schedule {
    pub fn new() -> Self {
        Self {
            systems: vec![],
            reducers: HashMap::new(),
        }
    }

    pub fn system<S: System + 'static>(mut self, s: S) -> Self {
        self.systems.push(Box::new(s));
        self
    }

    pub fn reducer<C: Component, R: Reducer<C>>(mut self, r: R) -> Self {
        self.reducers
            .insert(TypeId::of::<C>(), Box::new(Erased::<C, R>(r, PhantomData)));
        self
    }

    fn reducer_for(&self, tid: &TypeId) -> Option<&dyn ErasedReducer> {
        self.reducers.get(tid).map(|b| &**b)
    }
}

impl Schedule {
    pub fn tick(&self, world: &mut World) {
        // Phase 1: systems → proposals (parallel over systems)
        let batches: Vec<Vec<Proposal>> = self.systems.iter().map(|s| s.run(world)).collect();

        // Bucket
        let mut by_component: HashMap<(TypeId, EntityId), Vec<ChangeErased>> = HashMap::new();
        let mut spawns: Vec<Vec<(TypeId, Box<dyn Any + Send + Sync>)>> = Vec::new();
        let mut despawns: HashSet<EntityId> = HashSet::new();

        for batch in batches {
            for p in batch {
                match p {
                    Proposal::Set {
                        entity,
                        type_id,
                        value,
                    } => {
                        by_component
                            .entry((type_id, entity))
                            .or_default()
                            .push(ChangeErased::Set(value));
                    }
                    Proposal::Remove { entity, type_id } => {
                        by_component
                            .entry((type_id, entity))
                            .or_default()
                            .push(ChangeErased::Remove);
                    }
                    Proposal::Spawn { components } => spawns.push(components),
                    Proposal::Despawn { entity } => {
                        despawns.insert(entity);
                    }
                }
            }
        }

        by_component.retain(|(_, e), _| !despawns.contains(e) && world.contains(*e));
        for e in &despawns {
            world.despawn(*e);
        }

        // Phase 2: per-(component, entity) reduce (parallel over groups)
        let resolved: Vec<_> = by_component
            .into_iter()
            .map(|((tid, e), changes)| {
                let reducer = self
                    .reducer_for(&tid)
                    .unwrap_or_else(|| panic!("schedule has no reducer registered for {:?}", tid));
                let current = world.raw_get(&tid, e);
                (tid, e, reducer.reduce(current, changes))
            })
            .collect();

        // Sequential apply
        for (tid, e, next) in resolved {
            match next {
                Some(v) => world.raw_insert(tid, e, v),
                None => {
                    world.raw_remove(tid, e);
                }
            }
        }
        for components in spawns {
            let id = world.allocate_id();
            for (tid, v) in components {
                world.raw_insert(tid, id, v);
            }
        }
    }
}

enum ChangeErased {
    Set(Box<dyn Any + Send + Sync>),
    Remove,
}

trait ErasedReducer: Send + Sync {
    fn reduce(
        &self,
        current: Option<&(dyn Any + Send + Sync)>,
        changes: Vec<ChangeErased>,
    ) -> Option<Box<dyn Any + Send + Sync>>;
}

struct Erased<C, R>(R, PhantomData<C>);
impl<C: Component, R: Reducer<C>> ErasedReducer for Erased<C, R> {
    fn reduce(
        &self,
        current: Option<&(dyn Any + Send + Sync)>,
        changes: Vec<ChangeErased>,
    ) -> Option<Box<dyn Any + Send + Sync>> {
        let current = current.and_then(|a| a.downcast_ref::<C>());
        let typed = changes
            .into_iter()
            .map(|c| match c {
                ChangeErased::Set(v) => {
                    ComponentChange::Set(*v.downcast::<C>().expect("type mismatch"))
                }
                ChangeErased::Remove => ComponentChange::Remove,
            })
            .collect();
        self.0.reduce(current, typed).map(|v| Box::new(v) as _)
    }
}
