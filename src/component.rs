//! Components — the typed data attached to entities.

use crate::erased::AnyComponent;
use std::any::{Any, TypeId};

/// Marker trait for any type usable as a component.
///
/// Blanket-implemented for every `'static` type that is `Send + Sync`; it is never
/// implemented by hand.
pub trait Component: Any + Send + Sync {}
impl<T: Any + Send + Sync> Component for T {}

/// A set of components gathered for one entity.
///
/// Built fluently with [`with`](ComponentBundle::with) and consumed by
/// [`World::spawn`](crate::World::spawn) and [`Proposal::spawn`](crate::Proposal::spawn).
#[derive(Default)]
pub struct ComponentBundle {
    pub(crate) parts: Vec<(TypeId, AnyComponent)>,
}

impl ComponentBundle {
    /// Creates an empty bundle.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `component` to the bundle.
    #[must_use]
    pub fn with<C: Component>(mut self, component: C) -> Self {
        self.parts.push((TypeId::of::<C>(), Box::new(component)));
        self
    }
}

/// A single proposed change to one component, as handed to a [`Reducer`](crate::Reducer).
pub enum ComponentChange<C> {
    /// Set the component to this value.
    Set(C),
    /// Remove the component from the entity.
    Remove,
}
