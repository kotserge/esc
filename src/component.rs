//! Components - the typed data attached to entities.
//!
//! Any `Any + Send + Sync` type is a `Component`, but must be registered on a world before
//! use. `ComponentBundle` is the spawn input, `ComponentChange` / `Changes` the reducer
//! input, and the crate-private `ComponentId` the dense per-world type index.

use crate::erased::AnyComponent;
use std::any::{Any, TypeId};

/// Marker trait for any type usable as a component.
///
/// Blanket-implemented for every `'static` type that is `Send + Sync`; it is never
/// implemented by hand.
pub trait Component: Any + Send + Sync {}
impl<T: Any + Send + Sync> Component for T {}

/// A dense, per-[`World`](crate::World) identifier for a registered component type,
/// assigned sequentially by [`World::register`](crate::World::register). Used as the
/// array index into the world's columns / signatures / change-log - the type-axis
/// analog of [`EntityId`](crate::EntityId)'s entity-axis index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ComponentId(pub(crate) u16);

impl ComponentId {
    /// This id as a dense array index into the world's columns, signatures, and
    /// change-log buffers.
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }

    /// The single-bit mask for this id within a `u64` component signature.
    pub(crate) fn mask(self) -> u64 {
        1u64 << self.0
    }
}

/// The maximum number of component types that may be registered in one world.
///
/// A query signature is a `u64` bitmask with one bit per [`ComponentId`], so a world
/// holds at most 64 distinct registered types. [`World::register`](crate::World::register)
/// panics on the 65th.
pub(crate) const MAX_COMPONENTS: usize = u64::BITS as usize;

/// A set of components gathered for one entity.
///
/// Built fluently with [`with`](ComponentBundle::with) and consumed by
/// [`World::spawn`](crate::World::spawn) and [`Proposal::spawn`](crate::Proposal::spawn).
#[derive(Default)]
pub struct ComponentBundle {
    pub(crate) parts: Vec<BundlePart>,
}

/// One component in a [`ComponentBundle`]: its `TypeId` (the registry key), its type
/// name (carried so spawn-path panics can name the type instead of printing an opaque
/// `TypeId`), and the boxed value.
pub(crate) struct BundlePart {
    pub(crate) type_id: TypeId,
    pub(crate) type_name: &'static str,
    pub(crate) value: AnyComponent,
}

impl ComponentBundle {
    /// Creates an empty bundle.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `component` to the bundle.
    ///
    /// Adding the same component type twice keeps both entries; at spawn time the later
    /// one overwrites the earlier (last-wins), so the entity ends up with a single value.
    #[must_use]
    pub fn with<C: Component>(mut self, component: C) -> Self {
        self.parts.push(BundlePart {
            type_id: TypeId::of::<C>(),
            type_name: std::any::type_name::<C>(),
            value: Box::new(component),
        });
        self
    }
}

/// A single proposed change to one component, as handed to a [`Reducer`](crate::Reducer).
pub enum ComponentChange<C> {
    /// Set the component to this value.
    Set(C),
    /// Remove the component from the entity.
    Remove,
}

/// Unordered bag of [`ComponentChange`]s for one `(component, entity)` pair, passed to a
/// [`Reducer`](crate::Reducer).
///
/// The framework makes **no** ordering guarantees about iteration order - reducers must be
/// order-independent (commutative). Two systems each proposing a write to the same pair may
/// be observed in either order. The container exposes builder-style `push` / `extend` and
/// iteration but no indexing, no `sort`, no `Deref<Target = Vec>`.
pub struct Changes<C: Component> {
    items: Vec<ComponentChange<C>>,
}

impl<C: Component> Changes<C> {
    /// Creates an empty `Changes<C>`.
    pub fn new() -> Self {
        Self { items: Vec::new() }
    }

    /// Appends one change.
    pub fn push(&mut self, change: ComponentChange<C>) {
        self.items.push(change);
    }

    /// Appends every change from `iter`.
    pub fn extend<I: IntoIterator<Item = ComponentChange<C>>>(&mut self, iter: I) {
        self.items.extend(iter);
    }

    /// Number of changes carried.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether no changes are carried.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Iterates the changes in some unspecified order.
    pub fn iter(&self) -> impl Iterator<Item = &ComponentChange<C>> {
        self.items.iter()
    }
}

impl<C: Component> Default for Changes<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: Component> IntoIterator for Changes<C> {
    type Item = ComponentChange<C>;
    type IntoIter = std::vec::IntoIter<ComponentChange<C>>;
    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

impl<'a, C: Component> IntoIterator for &'a Changes<C> {
    type Item = &'a ComponentChange<C>;
    type IntoIter = std::slice::Iter<'a, ComponentChange<C>>;
    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

impl<C: Component> FromIterator<ComponentChange<C>> for Changes<C> {
    fn from_iter<I: IntoIterator<Item = ComponentChange<C>>>(iter: I) -> Self {
        Self {
            items: iter.into_iter().collect(),
        }
    }
}
