//! Type-erasure machinery: lets the [`Schedule`](crate::Schedule) store and invoke
//! reducers and mutable systems without naming concrete component or resource types.

use crate::component::{Component, ComponentChange};
use crate::proposal::Proposal;
use crate::reducer::Reducer;
use crate::resource::Resource;
use crate::world::World;
use std::any::{Any, TypeId};
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;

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

mod sealed {
    /// Sealing trait: prevents external impls of [`super::ErasedMutSystem`].
    pub trait Sealed {}
}

/// A mutable system callable without knowing the resource type(s) it declares.
///
/// Sealed: only the per-arity wrappers in this crate ([`ErasedMut1`]..[`ErasedMut4`])
/// implement it. Users obtain an `Arc<dyn ErasedMutSystem>` exclusively through
/// [`IntoErasedMutSystem::into_erased`].
#[allow(dead_code)] // methods are dispatched starting in step 3 (Phase::step)
pub trait ErasedMutSystem: sealed::Sealed + Send + Sync {
    /// Runs the system, taking each declared resource out of the world for the
    /// duration of the call and putting it back afterwards (panic-safe).
    fn run(&self, world: &mut World, phase_name: &str) -> Vec<Proposal>;

    /// The `TypeId`s of every resource the system declares `&mut` access to,
    /// in the order they appear in the system's signature.
    fn resource_type_ids(&self) -> &'static [TypeId];
}

#[allow(dead_code)] // called from ErasedMutN::run starting in step 3
fn take_or_panic<R: Resource>(world: &mut World, phase_name: &str) -> R {
    world.take_resource::<R>().unwrap_or_else(|| {
        panic!(
            "phase '{}' has a mutable system declaring &mut {} \
             but no such resource is inserted on the world",
            phase_name,
            std::any::type_name::<R>(),
        )
    })
}

#[allow(dead_code)] // `system` and `TYPE_IDS` are read by the ErasedMutSystem impl in step 3
pub(crate) struct ErasedMut1<R1, F> {
    system: F,
    _markers: PhantomData<fn() -> R1>,
}

impl<R1, F> ErasedMut1<R1, F> {
    pub(crate) fn new(system: F) -> Self {
        Self {
            system,
            _markers: PhantomData,
        }
    }
}

impl<R1, F> sealed::Sealed for ErasedMut1<R1, F> {}

#[allow(dead_code)] // read by the ErasedMutSystem impl in step 3
impl<R1: Resource, F> ErasedMut1<R1, F> {
    const TYPE_IDS: &'static [TypeId] = &[TypeId::of::<R1>()];
}

impl<R1, F> ErasedMutSystem for ErasedMut1<R1, F>
where
    R1: Resource,
    F: Fn(&World, &mut R1) -> Vec<Proposal> + Send + Sync + 'static,
{
    fn run(&self, world: &mut World, phase_name: &str) -> Vec<Proposal> {
        let mut s1: Option<R1> = None;
        let result = catch_unwind(AssertUnwindSafe(|| {
            s1 = Some(take_or_panic::<R1>(world, phase_name));
            let world_ref: &World = &*world;
            let r1 = s1.as_mut().unwrap();
            (self.system)(world_ref, r1)
        }));
        if let Some(r) = s1.take() {
            world.insert_resource(r);
        }
        match result {
            Ok(proposals) => proposals,
            Err(payload) => resume_unwind(payload),
        }
    }

    fn resource_type_ids(&self) -> &'static [TypeId] {
        Self::TYPE_IDS
    }
}

#[allow(dead_code)] // `system` and `TYPE_IDS` are read by the ErasedMutSystem impl in step 3
pub(crate) struct ErasedMut2<R1, R2, F> {
    system: F,
    _markers: PhantomData<fn() -> (R1, R2)>,
}

impl<R1, R2, F> ErasedMut2<R1, R2, F> {
    pub(crate) fn new(system: F) -> Self {
        Self {
            system,
            _markers: PhantomData,
        }
    }
}

impl<R1, R2, F> sealed::Sealed for ErasedMut2<R1, R2, F> {}

#[allow(dead_code)] // read by the ErasedMutSystem impl in step 3
impl<R1: Resource, R2: Resource, F> ErasedMut2<R1, R2, F> {
    const TYPE_IDS: &'static [TypeId] = &[TypeId::of::<R1>(), TypeId::of::<R2>()];
}

impl<R1, R2, F> ErasedMutSystem for ErasedMut2<R1, R2, F>
where
    R1: Resource,
    R2: Resource,
    F: Fn(&World, &mut R1, &mut R2) -> Vec<Proposal> + Send + Sync + 'static,
{
    fn run(&self, world: &mut World, phase_name: &str) -> Vec<Proposal> {
        let mut s1: Option<R1> = None;
        let mut s2: Option<R2> = None;
        let result = catch_unwind(AssertUnwindSafe(|| {
            s1 = Some(take_or_panic::<R1>(world, phase_name));
            s2 = Some(take_or_panic::<R2>(world, phase_name));
            let world_ref: &World = &*world;
            let r1 = s1.as_mut().unwrap();
            let r2 = s2.as_mut().unwrap();
            (self.system)(world_ref, r1, r2)
        }));
        if let Some(r) = s1.take() {
            world.insert_resource(r);
        }
        if let Some(r) = s2.take() {
            world.insert_resource(r);
        }
        match result {
            Ok(proposals) => proposals,
            Err(payload) => resume_unwind(payload),
        }
    }

    fn resource_type_ids(&self) -> &'static [TypeId] {
        Self::TYPE_IDS
    }
}

#[allow(dead_code)] // `system` and `TYPE_IDS` are read by the ErasedMutSystem impl in step 3
pub(crate) struct ErasedMut3<R1, R2, R3, F> {
    system: F,
    #[allow(clippy::type_complexity)]
    _markers: PhantomData<fn() -> (R1, R2, R3)>,
}

impl<R1, R2, R3, F> ErasedMut3<R1, R2, R3, F> {
    pub(crate) fn new(system: F) -> Self {
        Self {
            system,
            _markers: PhantomData,
        }
    }
}

impl<R1, R2, R3, F> sealed::Sealed for ErasedMut3<R1, R2, R3, F> {}

#[allow(dead_code)] // read by the ErasedMutSystem impl in step 3
impl<R1: Resource, R2: Resource, R3: Resource, F> ErasedMut3<R1, R2, R3, F> {
    const TYPE_IDS: &'static [TypeId] =
        &[TypeId::of::<R1>(), TypeId::of::<R2>(), TypeId::of::<R3>()];
}

impl<R1, R2, R3, F> ErasedMutSystem for ErasedMut3<R1, R2, R3, F>
where
    R1: Resource,
    R2: Resource,
    R3: Resource,
    F: Fn(&World, &mut R1, &mut R2, &mut R3) -> Vec<Proposal> + Send + Sync + 'static,
{
    fn run(&self, world: &mut World, phase_name: &str) -> Vec<Proposal> {
        let mut s1: Option<R1> = None;
        let mut s2: Option<R2> = None;
        let mut s3: Option<R3> = None;
        let result = catch_unwind(AssertUnwindSafe(|| {
            s1 = Some(take_or_panic::<R1>(world, phase_name));
            s2 = Some(take_or_panic::<R2>(world, phase_name));
            s3 = Some(take_or_panic::<R3>(world, phase_name));
            let world_ref: &World = &*world;
            let r1 = s1.as_mut().unwrap();
            let r2 = s2.as_mut().unwrap();
            let r3 = s3.as_mut().unwrap();
            (self.system)(world_ref, r1, r2, r3)
        }));
        if let Some(r) = s1.take() {
            world.insert_resource(r);
        }
        if let Some(r) = s2.take() {
            world.insert_resource(r);
        }
        if let Some(r) = s3.take() {
            world.insert_resource(r);
        }
        match result {
            Ok(proposals) => proposals,
            Err(payload) => resume_unwind(payload),
        }
    }

    fn resource_type_ids(&self) -> &'static [TypeId] {
        Self::TYPE_IDS
    }
}

#[allow(dead_code)] // `system` and `TYPE_IDS` are read by the ErasedMutSystem impl in step 3
pub(crate) struct ErasedMut4<R1, R2, R3, R4, F> {
    system: F,
    #[allow(clippy::type_complexity)]
    _markers: PhantomData<fn() -> (R1, R2, R3, R4)>,
}

impl<R1, R2, R3, R4, F> ErasedMut4<R1, R2, R3, R4, F> {
    pub(crate) fn new(system: F) -> Self {
        Self {
            system,
            _markers: PhantomData,
        }
    }
}

impl<R1, R2, R3, R4, F> sealed::Sealed for ErasedMut4<R1, R2, R3, R4, F> {}

#[allow(dead_code)] // read by the ErasedMutSystem impl in step 3
impl<R1: Resource, R2: Resource, R3: Resource, R4: Resource, F> ErasedMut4<R1, R2, R3, R4, F> {
    const TYPE_IDS: &'static [TypeId] = &[
        TypeId::of::<R1>(),
        TypeId::of::<R2>(),
        TypeId::of::<R3>(),
        TypeId::of::<R4>(),
    ];
}

impl<R1, R2, R3, R4, F> ErasedMutSystem for ErasedMut4<R1, R2, R3, R4, F>
where
    R1: Resource,
    R2: Resource,
    R3: Resource,
    R4: Resource,
    F: Fn(&World, &mut R1, &mut R2, &mut R3, &mut R4) -> Vec<Proposal> + Send + Sync + 'static,
{
    fn run(&self, world: &mut World, phase_name: &str) -> Vec<Proposal> {
        let mut s1: Option<R1> = None;
        let mut s2: Option<R2> = None;
        let mut s3: Option<R3> = None;
        let mut s4: Option<R4> = None;
        let result = catch_unwind(AssertUnwindSafe(|| {
            s1 = Some(take_or_panic::<R1>(world, phase_name));
            s2 = Some(take_or_panic::<R2>(world, phase_name));
            s3 = Some(take_or_panic::<R3>(world, phase_name));
            s4 = Some(take_or_panic::<R4>(world, phase_name));
            let world_ref: &World = &*world;
            let r1 = s1.as_mut().unwrap();
            let r2 = s2.as_mut().unwrap();
            let r3 = s3.as_mut().unwrap();
            let r4 = s4.as_mut().unwrap();
            (self.system)(world_ref, r1, r2, r3, r4)
        }));
        if let Some(r) = s1.take() {
            world.insert_resource(r);
        }
        if let Some(r) = s2.take() {
            world.insert_resource(r);
        }
        if let Some(r) = s3.take() {
            world.insert_resource(r);
        }
        if let Some(r) = s4.take() {
            world.insert_resource(r);
        }
        match result {
            Ok(proposals) => proposals,
            Err(payload) => resume_unwind(payload),
        }
    }

    fn resource_type_ids(&self) -> &'static [TypeId] {
        Self::TYPE_IDS
    }
}

/// Converts a user mutable-system function into the type-erased form a [`Phase`](crate::Phase)
/// stores.
///
/// Blanket-implemented for plain functions and closures with 1–4 `&mut R` parameters:
/// `Fn(&World, &mut R1) -> Vec<Proposal>`, `Fn(&World, &mut R1, &mut R2) -> Vec<Proposal>`,
/// `Fn(&World, &mut R1, &mut R2, &mut R3) -> Vec<Proposal>`, and four. The `Marker` type
/// parameter exists only to disambiguate the per-arity impls; users never name it.
///
/// Users hand a function to the per-phase mutable-system builder; this trait is what makes
/// that builder accept any of the four shapes.
pub trait IntoErasedMutSystem<Marker> {
    /// Erases the system into the trait-object form the phase stores.
    fn into_erased(self) -> Arc<dyn ErasedMutSystem>;
}

impl<R1, F> IntoErasedMutSystem<(R1,)> for F
where
    R1: Resource,
    F: Fn(&World, &mut R1) -> Vec<Proposal> + Send + Sync + 'static,
{
    fn into_erased(self) -> Arc<dyn ErasedMutSystem> {
        Arc::new(ErasedMut1::<R1, F>::new(self))
    }
}

impl<R1, R2, F> IntoErasedMutSystem<(R1, R2)> for F
where
    R1: Resource,
    R2: Resource,
    F: Fn(&World, &mut R1, &mut R2) -> Vec<Proposal> + Send + Sync + 'static,
{
    fn into_erased(self) -> Arc<dyn ErasedMutSystem> {
        Arc::new(ErasedMut2::<R1, R2, F>::new(self))
    }
}

impl<R1, R2, R3, F> IntoErasedMutSystem<(R1, R2, R3)> for F
where
    R1: Resource,
    R2: Resource,
    R3: Resource,
    F: Fn(&World, &mut R1, &mut R2, &mut R3) -> Vec<Proposal> + Send + Sync + 'static,
{
    fn into_erased(self) -> Arc<dyn ErasedMutSystem> {
        Arc::new(ErasedMut3::<R1, R2, R3, F>::new(self))
    }
}

impl<R1, R2, R3, R4, F> IntoErasedMutSystem<(R1, R2, R3, R4)> for F
where
    R1: Resource,
    R2: Resource,
    R3: Resource,
    R4: Resource,
    F: Fn(&World, &mut R1, &mut R2, &mut R3, &mut R4) -> Vec<Proposal> + Send + Sync + 'static,
{
    fn into_erased(self) -> Arc<dyn ErasedMutSystem> {
        Arc::new(ErasedMut4::<R1, R2, R3, R4, F>::new(self))
    }
}
