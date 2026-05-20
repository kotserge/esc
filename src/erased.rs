use crate::component::{Component, ComponentChange};
use crate::reducer::Reducer;
use std::any::Any;
use std::marker::PhantomData;

pub(crate) type AnyComponent = Box<dyn Any + Send + Sync>;
pub(crate) type AnyResource = Box<dyn Any + Send + Sync>;

pub(crate) enum ChangeErased {
    Set(AnyComponent),
    Remove,
}

pub(crate) trait ErasedReducer: Send + Sync {
    fn reduce(
        &self,
        current: Option<&AnyComponent>,
        changes: Vec<ChangeErased>,
    ) -> Option<AnyComponent>;
}

pub(crate) struct Erased<C, R>(R, PhantomData<C>);

impl<C, R> Erased<C, R> {
    pub(crate) fn new(r: R) -> Self {
        Self(r, PhantomData)
    }
}

impl<C: Component, R: Reducer<C>> ErasedReducer for Erased<C, R> {
    fn reduce(
        &self,
        current: Option<&AnyComponent>,
        changes: Vec<ChangeErased>,
    ) -> Option<AnyComponent> {
        let current = current.and_then(|a| a.downcast_ref::<C>());
        let typed = changes
            .into_iter()
            .map(|c| match c {
                ChangeErased::Set(v) => ComponentChange::Set(
                    *v.downcast::<C>().expect("BUG: type-erased layer violated"),
                ),
                ChangeErased::Remove => ComponentChange::Remove,
            })
            .collect();
        self.0.reduce(current, typed).map(|v| Box::new(v) as _)
    }
}
