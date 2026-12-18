//! Reducers - collapse every proposed change to a component into its next value.
//!
//! A `Reducer<C>` maps the current value and one step's `Changes<C>` for an entity to the
//! next value, `None` meaning absent. Any matching fn or closure is a reducer; the only
//! built-in fallback is `DefaultStrategy` on the phase. Changes arrive in no guaranteed
//! order, so a reducer must be order-independent.

use crate::component::{Changes, Component};

/// Resolves all proposed changes to a single component on a single entity.
///
/// Register one per component type with [`Phase::with_reducer`](crate::Phase::with_reducer).
/// Blanket-implemented for any matching closure or `fn`, so a plain function works as a
/// reducer.
pub trait Reducer<C: Component>: Send + Sync + 'static {
    /// Collapses `changes` against the `current` value.
    ///
    /// `changes` carries the proposed updates for this `(component, entity)` pair within
    /// the phase. The framework makes **no** ordering guarantees about iteration order -
    /// reducers must be order-independent (commutative). Returns the next value, or
    /// `None` to leave the component absent.
    fn reduce(&self, current: Option<&C>, changes: Changes<C>) -> Option<C>;
}

impl<C, F> Reducer<C> for F
where
    C: Component,
    F: Fn(Option<&C>, Changes<C>) -> Option<C> + Send + Sync + 'static,
{
    fn reduce(&self, current: Option<&C>, changes: Changes<C>) -> Option<C> {
        self(current, changes)
    }
}
