//! Proposals - the only output a system produces.
//!
//! A `Proposal` is built only through `set` / `remove` / `spawn` / `despawn`; its kind
//! stays closed and only `Phase::step` matches it. `Proposals` is an unordered bag: no
//! indexing, sorting or `Deref`.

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
            type_name: std::any::type_name::<C>(),
            value: Box::new(component),
        })
    }
    /// Proposes removing component `C` from `entity`.
    pub fn remove<C: Component>(entity: EntityId) -> Self {
        Proposal(ProposalKind::Remove {
            entity,
            type_id: TypeId::of::<C>(),
            type_name: std::any::type_name::<C>(),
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

/// Unordered bag of [`Proposal`]s returned from a [`System`](crate::System).
///
/// Carries **no** contract about iteration order. Two systems' proposals may interleave
/// in any order before they reach a reducer; reducers must therefore be order-independent
/// (commutative) - see [`Reducer`](crate::Reducer). The container exposes builder-style
/// `push` / `extend` and iteration, but no indexing, no `sort`, no `Deref<Target = Vec>`:
/// the shape is the contract.
///
/// Build one with [`Proposals::new`] + [`push`](Proposals::push) / [`extend`](Proposals::extend),
/// or via `FromIterator` / `.collect()`.
///
/// ```
/// use esc::prelude::*;
///
/// struct Tile;
///
/// fn no_op(_world: &World) -> Proposals {
///     Proposals::new()
/// }
///
/// fn explicit(world: &World) -> Proposals {
///     let mut out = Proposals::new();
///     for entity in world.entities() {
///         out.push(Proposal::remove::<Tile>(entity));
///     }
///     out
/// }
/// ```
pub struct Proposals {
    items: Vec<Proposal>,
}

impl Proposals {
    /// Creates an empty `Proposals`.
    pub fn new() -> Self {
        Self { items: Vec::new() }
    }

    /// Appends one proposal.
    pub fn push(&mut self, proposal: Proposal) {
        self.items.push(proposal);
    }

    /// Appends every proposal from `iter`.
    pub fn extend<I: IntoIterator<Item = Proposal>>(&mut self, iter: I) {
        self.items.extend(iter);
    }

    /// Number of proposals carried.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether no proposals are carried.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Iterates the proposals in some unspecified order.
    pub fn iter(&self) -> impl Iterator<Item = &Proposal> {
        self.items.iter()
    }
}

impl Default for Proposals {
    fn default() -> Self {
        Self::new()
    }
}

impl IntoIterator for Proposals {
    type Item = Proposal;
    type IntoIter = std::vec::IntoIter<Proposal>;
    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

impl<'a> IntoIterator for &'a Proposals {
    type Item = &'a Proposal;
    type IntoIter = std::slice::Iter<'a, Proposal>;
    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

impl FromIterator<Proposal> for Proposals {
    fn from_iter<I: IntoIterator<Item = Proposal>>(iter: I) -> Self {
        Self {
            items: iter.into_iter().collect(),
        }
    }
}

/// The interpreted body of a [`Proposal`]; matched only by [`Phase::step`](crate::Phase::step).
/// `Set` / `Remove` carry the component's type name alongside its `TypeId` so step-time
/// panics can name the type (a `&'static str`, zero cost to carry).
pub(crate) enum ProposalKind {
    Set {
        entity: EntityId,
        type_id: TypeId,
        type_name: &'static str,
        value: AnyComponent,
    },
    Remove {
        entity: EntityId,
        type_id: TypeId,
        type_name: &'static str,
    },
    Spawn {
        bundle: ComponentBundle,
    },
    Despawn {
        entity: EntityId,
    },
}
