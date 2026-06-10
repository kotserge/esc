//! Type-erasure machinery: lets the [`Schedule`](crate::Schedule) store and invoke
//! reducers and mutable systems without naming concrete component or resource types.

use crate::component::{Changes, Component, ComponentChange};
use crate::proposal::Proposals;
use crate::reducer::Reducer;
use crate::resource::Resource;
use crate::world::World;
use std::any::{Any, TypeId};
use std::marker::PhantomData;
use std::sync::Arc;

/// A type-erased component value. With component registration (feature 10) columns
/// are created at `register::<C>()`, so the apply path no longer needs the value to
/// carry a column constructor — a plain `Box<dyn Any>` suffices again.
pub(crate) type AnyComponent = Box<dyn Any + Send + Sync>;
/// A type-erased resource value.
pub(crate) type AnyResource = Box<dyn Any + Send + Sync>;

/// A [`ComponentChange`] with its concrete type erased.
pub(crate) enum ErasedChange {
    Set(AnyComponent),
    Remove,
}

/// The erased changes bucketed for one `(component, entity)` group, with the common
/// single-change case stored inline (idea-3 D4): a group almost always holds exactly
/// one change, so a `Vec` per group is one needless heap allocation. Spills to a
/// `Vec` only at 2+ changes (multiple systems writing the same pair). Push order is
/// preserved so `LastWriteWins` (via [`into_last`](Self::into_last)) and any
/// order-sensitive-but-commutative reducer see the same sequence a `Vec` would.
#[derive(Default)]
pub(crate) enum ErasedChanges {
    #[default]
    Empty,
    One(ErasedChange),
    Many(Vec<ErasedChange>),
}

impl ErasedChanges {
    /// Appends a change, preserving order and spilling to a `Vec` at 2+.
    pub(crate) fn push(&mut self, change: ErasedChange) {
        *self = match std::mem::replace(self, ErasedChanges::Empty) {
            ErasedChanges::Empty => ErasedChanges::One(change),
            ErasedChanges::One(prev) => ErasedChanges::Many(vec![prev, change]),
            ErasedChanges::Many(mut v) => {
                v.push(change);
                ErasedChanges::Many(v)
            }
        };
    }

    /// The last-pushed change (the `LastWriteWins` pick), consuming the bag.
    pub(crate) fn into_last(self) -> Option<ErasedChange> {
        match self {
            ErasedChanges::Empty => None,
            ErasedChanges::One(c) => Some(c),
            ErasedChanges::Many(mut v) => v.pop(),
        }
    }
}

/// Owned iterator over [`ErasedChanges`], in push order, allocation-free for the
/// `Empty` / `One` cases.
pub(crate) enum ErasedChangesIter {
    Empty,
    One(Option<ErasedChange>),
    Many(std::vec::IntoIter<ErasedChange>),
}

impl Iterator for ErasedChangesIter {
    type Item = ErasedChange;
    fn next(&mut self) -> Option<ErasedChange> {
        match self {
            ErasedChangesIter::Empty => None,
            ErasedChangesIter::One(slot) => slot.take(),
            ErasedChangesIter::Many(it) => it.next(),
        }
    }
}

impl IntoIterator for ErasedChanges {
    type Item = ErasedChange;
    type IntoIter = ErasedChangesIter;
    fn into_iter(self) -> ErasedChangesIter {
        match self {
            ErasedChanges::Empty => ErasedChangesIter::Empty,
            ErasedChanges::One(c) => ErasedChangesIter::One(Some(c)),
            ErasedChanges::Many(v) => ErasedChangesIter::Many(v.into_iter()),
        }
    }
}

/// A [`Reducer`] callable without knowing the component type it reduces.
pub(crate) trait ErasedReducer: Send + Sync {
    fn reduce(
        &self,
        current: Option<&(dyn Any + Send + Sync)>,
        changes: ErasedChanges,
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
        current: Option<&(dyn Any + Send + Sync)>,
        changes: ErasedChanges,
    ) -> Option<AnyComponent> {
        let current = current.and_then(|erased| erased.downcast_ref::<C>());
        let typed_changes: Changes<C> = changes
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
///
/// The three-method shape — `take_resources`, `run_taken`, `put_back` — lets the caller
/// drive the take/run/put-back cycle from the outside. That separation is what makes
/// running mut systems concurrently with read-only systems possible: the executor takes
/// every mut system's declared resources up front, fans every system out, and walks the
/// slots calling `put_back` after join. Callers are responsible for `catch_unwind` around
/// `run_taken` and for invoking `put_back` unconditionally so the consistency invariant
/// holds on panic.
pub trait ErasedMutSystem: sealed::Sealed + Send + Sync {
    /// Removes this system's declared resources from `world` and returns them in an
    /// opaque owned bag.
    ///
    /// # Panics
    /// Panics if any declared resource is absent (the message names the phase and the
    /// missing type). The panic fires **before any resource is removed** — every
    /// declared type is validated first, so the world is untouched on unwind (a
    /// partial take would drop the already-removed resources; idea-4 B3).
    fn take_resources(&self, world: &mut World, phase_name: &str) -> Box<dyn Any + Send>;

    /// Runs the user's closure with `&World` and the `&mut R` references unpacked from
    /// `taken`. The caller wraps this in `catch_unwind` and is responsible for calling
    /// [`put_back`](Self::put_back) afterwards.
    fn run_taken(&self, world: &World, taken: &mut dyn Any) -> Proposals;

    /// Returns the resources in `taken` to `world`. Must be called for every bag produced
    /// by [`take_resources`](Self::take_resources) — including on panic during
    /// [`run_taken`](Self::run_taken) — so the consistency invariant holds.
    fn put_back(&self, world: &mut World, taken: Box<dyn Any + Send>);

    /// The `TypeId`s of every resource the system declares `&mut` access to,
    /// in the order they appear in the system's signature.
    fn resource_type_ids(&self) -> &'static [TypeId];

    /// The type names matching [`resource_type_ids`](Self::resource_type_ids),
    /// index for index — so registration-time panics can name the colliding type.
    /// Allocates; only called from the phase builder, never on the step path.
    fn resource_type_names(&self) -> Vec<&'static str>;
}

/// Panics naming the phase and the missing resource type. Shared by the pre-take
/// validation and the (now unreachable in practice) take itself.
fn missing_resource_panic<R: Resource>(phase_name: &str) -> ! {
    panic!(
        "phase '{}' has a mutable system declaring &mut {} \
         but no such resource is inserted on the world",
        phase_name,
        std::any::type_name::<R>(),
    )
}

fn assert_resource_present<R: Resource>(world: &World, phase_name: &str) {
    if !world.has_resource::<R>() {
        missing_resource_panic::<R>(phase_name);
    }
}

fn take_or_panic<R: Resource>(world: &mut World, phase_name: &str) -> R {
    world
        .take_resource::<R>()
        .unwrap_or_else(|| missing_resource_panic::<R>(phase_name))
}

/// Generates an `ErasedMut`*N* wrapper plus its `ErasedMutSystem` and `IntoErasedMutSystem`
/// impls for an arity of 1–4 declared `&mut R` resources. Each invocation lists the resource
/// type parameters paired with the binding used for the taken value, e.g.
/// `impl_erased_mut!(ErasedMut2, R1 r1, R2 r2)`. The arities differ only in that list, so the
/// take → run → put-back cycle, the `TYPE_IDS` table, and the blanket `into_erased` are
/// written once here.
macro_rules! impl_erased_mut {
    ($name:ident, $($R:ident $r:ident),+) => {
        pub(crate) struct $name<$($R,)+ F> {
            system: F,
            #[allow(clippy::type_complexity)]
            _markers: PhantomData<fn() -> ($($R,)+)>,
        }

        impl<$($R,)+ F> $name<$($R,)+ F> {
            pub(crate) fn new(system: F) -> Self {
                Self {
                    system,
                    _markers: PhantomData,
                }
            }
        }

        impl<$($R,)+ F> sealed::Sealed for $name<$($R,)+ F> {}

        impl<$($R: Resource,)+ F> $name<$($R,)+ F> {
            const TYPE_IDS: &'static [TypeId] = &[$(TypeId::of::<$R>()),+];
        }

        impl<$($R,)+ F> ErasedMutSystem for $name<$($R,)+ F>
        where
            $($R: Resource,)+
            F: Fn(&World, $(&mut $R),+) -> Proposals + Send + Sync + 'static,
        {
            fn take_resources(&self, world: &mut World, phase_name: &str) -> Box<dyn Any + Send> {
                // Validate every declared type before removing any, so a missing
                // resource panics with the world untouched (idea-4 B3).
                $(assert_resource_present::<$R>(world, phase_name);)+
                $(let $r = take_or_panic::<$R>(world, phase_name);)+
                Box::new(($($r,)+))
            }

            fn run_taken(&self, world: &World, taken: &mut dyn Any) -> Proposals {
                let ($($r,)+) = taken
                    .downcast_mut::<($($R,)+)>()
                    .expect("BUG: Path-X slot type mismatch");
                (self.system)(world, $($r),+)
            }

            fn put_back(&self, world: &mut World, taken: Box<dyn Any + Send>) {
                let ($($r,)+) = *taken
                    .downcast::<($($R,)+)>()
                    .expect("BUG: Path-X slot type mismatch");
                $(world.insert_resource($r);)+
            }

            fn resource_type_ids(&self) -> &'static [TypeId] {
                Self::TYPE_IDS
            }

            fn resource_type_names(&self) -> Vec<&'static str> {
                vec![$(std::any::type_name::<$R>()),+]
            }
        }

        impl<$($R,)+ F> IntoErasedMutSystem<($($R,)+)> for F
        where
            $($R: Resource,)+
            F: Fn(&World, $(&mut $R),+) -> Proposals + Send + Sync + 'static,
        {
            fn into_erased(self) -> Arc<dyn ErasedMutSystem> {
                Arc::new($name::<$($R,)+ F>::new(self))
            }
        }
    };
}

impl_erased_mut!(ErasedMut1, R1 r1);
impl_erased_mut!(ErasedMut2, R1 r1, R2 r2);
impl_erased_mut!(ErasedMut3, R1 r1, R2 r2, R3 r3);
impl_erased_mut!(ErasedMut4, R1 r1, R2 r2, R3 r3, R4 r4);

/// Converts a user mutable-system function into the type-erased form a [`Phase`](crate::Phase)
/// stores.
///
/// Blanket-implemented for plain functions and closures with 1–4 `&mut R` parameters:
/// `Fn(&World, &mut R1) -> Proposals`, `Fn(&World, &mut R1, &mut R2) -> Proposals`,
/// `Fn(&World, &mut R1, &mut R2, &mut R3) -> Proposals`, and four. The `Marker` type
/// parameter exists only to disambiguate the per-arity impls; users never name it.
///
/// Users hand a function to the per-phase mutable-system builder; this trait is what
/// makes that builder accept any of the four shapes.
///
/// # Example
///
/// ```
/// use esc::prelude::*;
///
/// struct Clock(u64);
/// struct Index(Vec<u32>);
/// struct Counts(Vec<u32>);
///
/// // 1-arity: one declared `&mut R`.
/// fn tick(_w: &World, clock: &mut Clock) -> Proposals {
///     clock.0 += 1;
///     Proposals::new()
/// }
///
/// // 2-arity: two declared `&mut R`, kept in lock-step within a single system.
/// fn maintain(_w: &World, index: &mut Index, counts: &mut Counts) -> Proposals {
///     index.0.clear();
///     counts.0.clear();
///     Proposals::new()
/// }
///
/// let _phase = Phase::new("tick")
///     .with_mut_system(tick)
///     .with_mut_system(maintain);
/// ```
pub trait IntoErasedMutSystem<Marker> {
    /// Erases the system into the trait-object form the phase stores.
    fn into_erased(self) -> Arc<dyn ErasedMutSystem>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(n: u64) -> ErasedChange {
        ErasedChange::Set(Box::new(n))
    }

    /// The `u64` payload of a `Set`, or `None` for a `Remove` — for order checks.
    fn val(change: ErasedChange) -> Option<u64> {
        match change {
            ErasedChange::Set(b) => Some(*b.downcast::<u64>().unwrap()),
            ErasedChange::Remove => None,
        }
    }

    #[test]
    fn empty_is_inert() {
        assert!(ErasedChanges::Empty.into_iter().next().is_none());
        assert!(ErasedChanges::Empty.into_last().is_none());
    }

    #[test]
    fn push_stays_inline_for_one_and_spills_in_order() {
        let mut c = ErasedChanges::default();
        c.push(set(1));
        assert!(
            matches!(c, ErasedChanges::One(_)),
            "single change stays inline"
        );
        assert_eq!(c.into_iter().map(val).collect::<Vec<_>>(), vec![Some(1)]);

        let mut c = ErasedChanges::default();
        c.push(set(1));
        c.push(ErasedChange::Remove);
        c.push(set(3));
        assert!(
            matches!(c, ErasedChanges::Many(_)),
            "2+ changes spill to a Vec"
        );
        // Iteration preserves push order (so order-sensitive reducers see the same
        // sequence a Vec would have given).
        assert_eq!(
            c.into_iter().map(val).collect::<Vec<_>>(),
            vec![Some(1), None, Some(3)]
        );
    }

    #[test]
    fn into_last_returns_the_last_pushed() {
        let mut c = ErasedChanges::default();
        c.push(set(9));
        assert_eq!(val(c.into_last().unwrap()), Some(9));

        let mut c = ErasedChanges::default();
        c.push(set(1));
        c.push(set(2));
        c.push(ErasedChange::Remove);
        assert!(matches!(c.into_last(), Some(ErasedChange::Remove)));
    }
}
