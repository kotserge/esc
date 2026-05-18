use crate::component::Component;
use crate::erased::AnyComponent;
use std::any::TypeId;

#[derive(Default)]
pub struct ComponentBundle {
    pub(crate) parts: Vec<(TypeId, AnyComponent)>,
}

impl ComponentBundle {
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with<C: Component>(mut self, c: C) -> Self {
        self.parts.push((TypeId::of::<C>(), Box::new(c)));
        self
    }
}
