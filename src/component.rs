use std::any::Any;

pub trait Component: Any + Send + Sync + Clone + 'static {}
impl<T: Any + Send + Sync + Clone + 'static> Component for T {}
