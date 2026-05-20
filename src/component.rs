use crate::erased::AnyComponent;
use std::any::{Any, TypeId};

pub trait Component: Any + Send + Sync + 'static {}
impl<T: Any + Send + Sync + 'static> Component for T {}

#[derive(Default)]
pub struct Components {
    pub(crate) parts: Vec<(TypeId, AnyComponent)>,
}

impl Components {
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with<C: Component>(mut self, c: C) -> Self {
        self.parts.push((TypeId::of::<C>(), Box::new(c)));
        self
    }
}

pub enum ComponentChange<C: Component> {
    Set(C),
    Remove,
}
