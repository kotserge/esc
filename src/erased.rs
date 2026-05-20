//! Type-erasure machinery: lets the [`Schedule`](crate::Schedule) store and invoke
//! reducers without naming concrete component types.

use crate::component::{Component, ComponentChange};
use crate::reducer::Reducer;
use std::any::Any;
use std::marker::PhantomData;

/// A type-erased component value.
pub(crate) type AnyComponent = Box<dyn Any + Send + Sync>;
/// A type-erased resource value.
pub(crate) type AnyResource = Box<dyn Any + Send + Sync>;

/// A [`ComponentChange`] with its concrete type erased.
pub(crate) enum ErasedChange {
    Set(AnyComponent),
    Remove,
}

/// A [`Reducer`] callable without knowing the component type it reduces.
pub(crate) trait ErasedReducer: Send + Sync {
    fn reduce(
        &self,
        current: Option<&AnyComponent>,
        changes: Vec<ErasedChange>,
    ) -> Option<AnyComponent>;
}

/// Wraps a typed [`Reducer<C>`] as an [`ErasedReducer`], re-typing values at the boundary.
pub(crate) struct Erased<C, R> {
    reducer: R,
    _marker: PhantomData<C>,
}

impl<C, R> Erased<C, R> {
    pub(crate) fn new(reducer: R) -> Self {
        Self {
            reducer,
            _marker: PhantomData,
        }
    }
}

impl<C: Component, R: Reducer<C>> ErasedReducer for Erased<C, R> {
    fn reduce(
        &self,
        current: Option<&AnyComponent>,
        changes: Vec<ErasedChange>,
    ) -> Option<AnyComponent> {
        let current = current.and_then(|erased| erased.downcast_ref::<C>());
        let typed_changes = changes
            .into_iter()
            .map(|change| match change {
                ErasedChange::Set(value) => ComponentChange::Set(
                    *value
                        .downcast::<C>()
                        .expect("BUG: type-erased layer violated"),
                ),
                ErasedChange::Remove => ComponentChange::Remove,
            })
            .collect();
        self.reducer
            .reduce(current, typed_changes)
            .map(|value| Box::new(value) as _)
    }
}
