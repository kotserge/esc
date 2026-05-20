//! Reducers — collapse every proposed change to a component into its next value.

use crate::component::{Component, ComponentChange};

/// Resolves all proposed changes to a single component on a single entity.
///
/// Register one per component type with [`Schedule::with_reducer`](crate::Schedule::with_reducer).
/// Blanket-implemented for any matching closure or `fn`, so a plain function works as a
/// reducer.
pub trait Reducer<C: Component>: Send + Sync + 'static {
    /// Collapses `changes` — given in system order — against the `current` value.
    ///
    /// Returns the next value, or `None` to leave the component absent.
    fn reduce(&self, current: Option<&C>, changes: Vec<ComponentChange<C>>) -> Option<C>;
}

impl<C, F> Reducer<C> for F
where
    C: Component,
    F: Fn(Option<&C>, Vec<ComponentChange<C>>) -> Option<C> + Send + Sync + 'static,
{
    fn reduce(&self, current: Option<&C>, changes: Vec<ComponentChange<C>>) -> Option<C> {
        self(current, changes)
    }
}
