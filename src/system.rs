use crate::{
    bundle::ComponentBundle, component::Component, entity::EntityId, erased::AnyComponent,
    world::World,
};
use std::any::TypeId;

pub trait System: Send + Sync {
    fn run(&self, world: &World) -> Vec<Proposal>;
}

impl<F> System for F
where
    F: Fn(&World) -> Vec<Proposal> + Send + Sync,
{
    fn run(&self, w: &World) -> Vec<Proposal> {
        self(w)
    }
}

pub struct Proposal(pub(crate) ProposalKind);

pub(crate) enum ProposalKind {
    Set {
        entity: EntityId,
        type_id: TypeId,
        value: AnyComponent,
    },
    Remove {
        entity: EntityId,
        type_id: TypeId,
    },
    Spawn {
        bundle: ComponentBundle,
    },
    Despawn {
        entity: EntityId,
    },
}

impl Proposal {
    pub fn set<C: Component>(entity: EntityId, c: C) -> Self {
        Proposal(ProposalKind::Set {
            entity,
            type_id: TypeId::of::<C>(),
            value: Box::new(c),
        })
    }
    pub fn remove<C: Component>(entity: EntityId) -> Self {
        Proposal(ProposalKind::Remove {
            entity,
            type_id: TypeId::of::<C>(),
        })
    }
    pub fn despawn(entity: EntityId) -> Self {
        Proposal(ProposalKind::Despawn { entity })
    }
    pub fn spawn(bundle: ComponentBundle) -> Self {
        Proposal(ProposalKind::Spawn { bundle })
    }
}
