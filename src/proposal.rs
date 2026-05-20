use crate::{
    component::{Component, Components},
    entity::EntityId,
    erased::AnyComponent,
};
use std::any::TypeId;

pub struct Proposal(pub(crate) ProposalKind);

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
    pub fn spawn(components: Components) -> Self {
        Proposal(ProposalKind::Spawn { components })
    }
}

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
        components: Components,
    },
    Despawn {
        entity: EntityId,
    },
}
