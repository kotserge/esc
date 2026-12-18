//! Resources - type-keyed singletons stored on the world.
//!
//! Systems read them through `World::resource`; a mut system on a phase gets `&mut R`
//! for the declared types during that phase's step, and other reads of them panic.

use crate::erased::AnyResource;
use std::any::{Any, TypeId};
use std::collections::HashMap;

/// Marker trait for any type usable as a resource.
///
/// Blanket-implemented for every `'static` type that is `Send + Sync`.
pub trait Resource: Any + Send + Sync {}
impl<T: Any + Send + Sync> Resource for T {}

/// Holds at most one value per resource type, keyed by [`TypeId`].
#[derive(Default)]
pub(crate) struct Resources {
    by_type: HashMap<TypeId, AnyResource>,
}

impl Resources {
    /// Inserts a resource, returning the previous value if one was present.
    pub(crate) fn insert<R: Resource>(&mut self, resource: R) -> Option<R> {
        self.by_type
            .insert(TypeId::of::<R>(), Box::new(resource))
            .map(|previous| {
                *previous
                    .downcast::<R>()
                    .expect("BUG: resource type mismatch")
            })
    }

    /// Borrows the resource of type `R`, if present.
    pub(crate) fn get<R: Resource>(&self) -> Option<&R> {
        self.by_type.get(&TypeId::of::<R>())?.downcast_ref::<R>()
    }

    /// Mutably borrows the resource of type `R`, if present.
    pub(crate) fn get_mut<R: Resource>(&mut self) -> Option<&mut R> {
        self.by_type
            .get_mut(&TypeId::of::<R>())?
            .downcast_mut::<R>()
    }

    /// Removes and returns the resource of type `R`, if present.
    pub(crate) fn remove<R: Resource>(&mut self) -> Option<R> {
        self.by_type
            .remove(&TypeId::of::<R>())
            .map(|boxed| *boxed.downcast::<R>().expect("BUG: resource type mismatch"))
    }
}
