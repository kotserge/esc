//! The schedule — runs systems, reduces their proposals, and applies the result.

use crate::{
    component::{Component, ComponentBundle},
    entity::EntityId,
    erased::{AnyComponent, Erased, ErasedChange, ErasedReducer},
    proposal::{Proposal, ProposalKind},
    reducer::Reducer,
    system::System,
    world::World,
};
use std::{
    any::TypeId,
    collections::{HashMap, HashSet},
};

/// A built-in fallback strategy for proposals targeting a component type with no
/// per-type [`Reducer`] registered. See [`Schedule::with_default_strategy`].
#[derive(Debug, Clone, Copy)]
pub enum DefaultStrategy {
    /// Keep the value from the last `Set` change in system order; a final
    /// `Remove` leaves the component absent.
    LastWriteWins,
}

impl DefaultStrategy {
    fn reduce(
        self,
        _current: Option<&AnyComponent>,
        mut changes: Vec<ErasedChange>,
    ) -> Option<AnyComponent> {
        match self {
            DefaultStrategy::LastWriteWins => match changes.pop()? {
                ErasedChange::Set(value) => Some(value),
                ErasedChange::Remove => None,
            },
        }
    }
}

/// A fixed set of systems and per-component reducers, run together by [`step`](Schedule::step).
#[derive(Default)]
pub struct Schedule {
    systems: Vec<Box<dyn System>>,
    reducers: HashMap<TypeId, Box<dyn ErasedReducer>>,
    default_strategy: Option<DefaultStrategy>,
}

impl Schedule {
    /// Creates an empty schedule.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a system. Systems run order is not guaranteed.
    #[must_use]
    pub fn with_system<S: System + 'static>(mut self, system: S) -> Self {
        self.systems.push(Box::new(system));
        self
    }

    /// Registers the [`Reducer`] for component type `C`, replacing any previous one.
    #[must_use]
    pub fn with_reducer<C: Component, R: Reducer<C>>(mut self, reducer: R) -> Self {
        self.reducers
            .insert(TypeId::of::<C>(), Box::new(Erased::<C, R>::new(reducer)));
        self
    }

    /// Registers the [`DefaultStrategy`] used when a proposal targets a component
    /// type with no per-type [`Reducer`] registered. Per-type registrations always
    /// take precedence.
    #[must_use]
    pub fn with_default_strategy(mut self, strategy: DefaultStrategy) -> Self {
        self.default_strategy = Some(strategy);
        self
    }

    /// Runs one step over `world`.
    ///
    /// Collects proposals from every system, drops those targeting despawned or missing
    /// entities, reduces the rest per `(component, entity)`, then applies despawns,
    /// reductions, and spawns — in that order.
    ///
    /// # Panics
    /// Panics if a `Set` or `Remove` proposal targets a component type with no
    /// registered reducer and the schedule has no default strategy set.
    pub fn step(&self, world: &mut World) {
        let batches: Vec<Vec<Proposal>> = self
            .systems
            .iter()
            .map(|system| system.run(world))
            .collect();

        let mut by_component: HashMap<(TypeId, EntityId), Vec<ErasedChange>> = HashMap::new();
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
                            .push(ErasedChange::Set(value));
                    }
                    ProposalKind::Remove { entity, type_id } => {
                        by_component
                            .entry((type_id, entity))
                            .or_default()
                            .push(ErasedChange::Remove);
                    }
                    ProposalKind::Spawn { bundle } => spawns.push(bundle),
                    ProposalKind::Despawn { entity } => {
                        despawns.insert(entity);
                    }
                }
            }
        }

        by_component.retain(|(_, entity), _| !despawns.contains(entity) && world.exists(*entity));
        for entity in &despawns {
            world.despawn(*entity);
        }

        let resolved: Vec<_> = by_component
            .into_iter()
            .map(|((type_id, entity), changes)| {
                let current = world.raw_get_component(&type_id, entity);
                let next = match self.reducers.get(&type_id) {
                    Some(reducer) => reducer.reduce(current, changes),
                    None => match self.default_strategy {
                        Some(strategy) => strategy.reduce(current, changes),
                        None => panic!(
                            "schedule has no reducer registered for {:?} and no default strategy set",
                            type_id
                        ),
                    },
                };
                (type_id, entity, next)
            })
            .collect();

        for (type_id, entity, next) in resolved {
            match next {
                Some(value) => world.raw_insert_component(type_id, entity, value),
                None => {
                    world.raw_remove_component(type_id, entity);
                }
            }
        }
        for bundle in spawns {
            world.spawn(bundle);
        }
    }
}
