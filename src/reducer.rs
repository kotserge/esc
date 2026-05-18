use crate::component::Component;

pub enum ComponentChange<C: Component> {
    Set(C),
    Remove,
}

pub trait Reducer<C: Component>: Send + Sync + 'static {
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
