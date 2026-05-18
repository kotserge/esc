use crate::erased::AnyResource;
use std::any::{Any, TypeId};
use std::collections::HashMap;

pub trait Resource: Any + Send + Sync + 'static {}
impl<T: Any + Send + Sync + 'static> Resource for T {}

#[derive(Default)]
pub(crate) struct Resources {
    map: HashMap<TypeId, AnyResource>,
}

impl Resources {
    pub(crate) fn insert<R: Resource>(&mut self, r: R) {
        self.map.insert(TypeId::of::<R>(), Box::new(r));
    }

    pub(crate) fn get<R: Resource>(&self) -> Option<&R> {
        self.map.get(&TypeId::of::<R>())?.downcast_ref::<R>()
    }
}
