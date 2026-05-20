//! Proposals — the only output a system produces.

use crate::{
    component::{Component, ComponentBundle},
    entity::EntityId,
    erased::AnyComponent,
};
use std::any::TypeId;

/// A change a [`System`](crate::System) wants applied to the [`World`](crate::World).
///
/// Systems never mutate the world; they return proposals and the
/// [`Schedule`](crate::Schedule) interprets them. Build one with [`set`](Proposal::set),
/// [`remove`](Proposal::remove), [`spawn`](Proposal::spawn), or [`despawn`](Proposal::despawn).
pub struct Proposal(pub(crate) ProposalKind);

impl Proposal {
    /// Proposes setting component `C` on `entity` to `component`.
    pub fn set<C: Component>(entity: EntityId, component: C) -> Self {
        Proposal(ProposalKind::Set {
            entity,
            type_id: TypeId::of::<C>(),
            value: Box::new(component),
        })
    }
    /// Proposes removing component `C` from `entity`.
    pub fn remove<C: Component>(entity: EntityId) -> Self {
        Proposal(ProposalKind::Remove {
            entity,
            type_id: TypeId::of::<C>(),
        })
    }
    /// Proposes despawning `entity` and all of its components.
    pub fn despawn(entity: EntityId) -> Self {
        Proposal(ProposalKind::Despawn { entity })
    }
    /// Proposes spawning a new entity carrying `bundle`.
    pub fn spawn(bundle: ComponentBundle) -> Self {
        Proposal(ProposalKind::Spawn { bundle })
    }
}

/// The interpreted body of a [`Proposal`]; matched only by the [`Schedule`](crate::Schedule).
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
