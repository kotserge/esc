//! Dense, type-erased component columns.
//!
//! Each component type's column owns its `C` values inline in a `Vec<C>` (no
//! per-value `Box`), with a parallel `Vec<EntityId>` mapping dense index → entity
//! and a `HashMap<EntityId, usize>` mapping entity → dense index. This replaces the
//! previous `HashMap<EntityId, Box<dyn Any>>` per type: storage allocations drop
//! from one-per-value to amortized `Vec` growth, and the values of one type are
//! contiguous in memory.
//!
//! The column is reached type-erased through [`ErasedColumn`] (the apply path has
//! only a `TypeId`); the `C`-aware `World::insert` / `World::remove` fast paths
//! recover the concrete column via [`ErasedColumn::as_any_mut`]. See
//! `docs/idea/3-component-storage-performance/d2-dense-component-columns/`.

use crate::component::Component;
use crate::entity::EntityId;
use crate::erased::AnyComponent;
use std::any::Any;
use std::collections::HashMap;

/// A component column with its element type erased.
///
/// The [`Schedule`](crate::Schedule) and [`World`](crate::World) drive storage
/// through this trait without naming the stored type; the concrete
/// [`TypedColumn<C>`] owns the values.
pub(crate) trait ErasedColumn: Send + Sync {
    /// Inserts `value` for `entity`, overwriting any present value **in place**
    /// (no allocation, the previous value is dropped). Returns whether a value was
    /// already present. The apply path does not need the previous value, so it is
    /// not returned here — see the inherent `TypedColumn::insert` for the
    /// previous-returning typed path.
    fn insert_erased(&mut self, entity: EntityId, value: AnyComponent) -> bool;

    /// Removes `entity`'s value if present, returning whether it was.
    fn remove(&mut self, entity: EntityId) -> bool;

    /// Whether `entity` has a value in this column.
    fn contains(&self, entity: EntityId) -> bool;

    /// Borrows `entity`'s value as `&dyn Any`, or `None` if absent.
    fn get_any(&self, entity: EntityId) -> Option<&(dyn Any + Send + Sync)>;

    /// Borrows the value at dense position `index` as `&dyn Any`.
    ///
    /// For the query dense-iteration fast path (idea-3 D2b): when iterating a
    /// column the dense slot is already known, so this skips the `EntityId → slot`
    /// hash that [`get_any`](Self::get_any) performs. Panics if `index` is out of
    /// range — only ever called with a position the iterator just produced.
    fn get_any_at(&self, index: usize) -> &(dyn Any + Send + Sync);

    /// A mutable `dyn Any` view of the whole column, so the `C`-aware
    /// `World::insert` / `World::remove` can downcast back to `TypedColumn<C>` and
    /// use the typed, previous-value-returning paths without re-boxing.
    fn as_any_mut(&mut self) -> &mut (dyn Any + Send + Sync);

    /// The entities in this column, in dense order. Backs query candidate
    /// iteration and the `World::track::<C>` backfill.
    fn entities(&self) -> &[EntityId];

    /// Number of values stored (equal to `entities().len()`).
    fn len(&self) -> usize;

    /// Whether the column holds no values.
    fn is_empty(&self) -> bool;
}

/// A dense column of `C` values.
///
/// Invariant: `dense[i]` belongs to `entities[i]`, and `index[entity] == i`. Stays
/// dense under removal via `swap_remove` plus an index fix-up on the moved element.
pub(crate) struct TypedColumn<C> {
    dense: Vec<C>,
    entities: Vec<EntityId>,
    index: HashMap<EntityId, usize>,
}

// Manual (not derived) so `C: Default` is not required — a fresh column is empty
// regardless of the element type.
impl<C> Default for TypedColumn<C> {
    fn default() -> Self {
        Self {
            dense: Vec::new(),
            entities: Vec::new(),
            index: HashMap::new(),
        }
    }
}

impl<C: Component> TypedColumn<C> {
    /// Inserts `value` for `entity`, overwriting in place if already present.
    /// Returns the previous value if there was one. No allocation on either path.
    pub(crate) fn insert(&mut self, entity: EntityId, value: C) -> Option<C> {
        if let Some(&i) = self.index.get(&entity) {
            Some(std::mem::replace(&mut self.dense[i], value))
        } else {
            let i = self.dense.len();
            self.dense.push(value);
            self.entities.push(entity);
            self.index.insert(entity, i);
            None
        }
    }

    /// Removes and returns `entity`'s value via dense `swap_remove`, repointing the
    /// moved element's index entry. Returns `None` if `entity` is absent.
    pub(crate) fn remove_typed(&mut self, entity: EntityId) -> Option<C> {
        let i = self.index.remove(&entity)?;
        let value = self.dense.swap_remove(i);
        self.entities.swap_remove(i);
        if i < self.entities.len() {
            // The element that was last moved into slot `i`; repoint its index.
            let moved = self.entities[i];
            *self.index.get_mut(&moved).expect("BUG: dense index desync") = i;
        }
        Some(value)
    }

    /// Borrows `entity`'s value, or `None` if absent.
    pub(crate) fn get(&self, entity: EntityId) -> Option<&C> {
        let i = *self.index.get(&entity)?;
        Some(&self.dense[i])
    }
}

impl<C: Component> ErasedColumn for TypedColumn<C> {
    fn insert_erased(&mut self, entity: EntityId, value: AnyComponent) -> bool {
        let value = *value
            .into_any()
            .downcast::<C>()
            .expect("BUG: type-erased column violated");
        self.insert(entity, value).is_some()
    }

    fn remove(&mut self, entity: EntityId) -> bool {
        self.remove_typed(entity).is_some()
    }

    fn contains(&self, entity: EntityId) -> bool {
        self.index.contains_key(&entity)
    }

    fn get_any(&self, entity: EntityId) -> Option<&(dyn Any + Send + Sync)> {
        self.get(entity).map(|c| c as &(dyn Any + Send + Sync))
    }

    fn get_any_at(&self, index: usize) -> &(dyn Any + Send + Sync) {
        &self.dense[index] as &(dyn Any + Send + Sync)
    }

    fn as_any_mut(&mut self) -> &mut (dyn Any + Send + Sync) {
        self
    }

    fn entities(&self) -> &[EntityId] {
        &self.entities
    }

    fn len(&self) -> usize {
        self.dense.len()
    }

    fn is_empty(&self) -> bool {
        self.dense.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eid(n: u32) -> EntityId {
        EntityId::new(n, 0)
    }

    #[derive(Debug, PartialEq)]
    struct Pos(i64);

    #[test]
    fn round_trip_insert_get_remove() {
        let mut col = TypedColumn::<Pos>::default();
        assert!(col.is_empty());
        assert_eq!(col.insert(eid(1), Pos(10)), None);
        assert_eq!(col.insert(eid(2), Pos(20)), None);
        assert_eq!(col.len(), 2);
        assert!(col.contains(eid(1)));
        assert_eq!(col.get(eid(1)), Some(&Pos(10)));

        // Replace in place: returns the previous value and does not grow `dense`.
        assert_eq!(col.insert(eid(1), Pos(11)), Some(Pos(10)));
        assert_eq!(col.len(), 2);
        assert_eq!(col.get(eid(1)), Some(&Pos(11)));

        assert_eq!(col.remove_typed(eid(1)), Some(Pos(11)));
        assert!(!col.contains(eid(1)));
        assert_eq!(col.len(), 1);
    }

    #[test]
    fn swap_remove_fixes_moved_index() {
        let mut col = TypedColumn::<Pos>::default();
        for i in 1u32..=3 {
            col.insert(eid(i), Pos(i as i64 * 10));
        }
        // Remove a non-last element; the last (entity 3) swaps into its slot.
        assert_eq!(col.remove_typed(eid(2)), Some(Pos(20)));
        // The swapped element is still found correctly through its repointed index.
        assert_eq!(col.get(eid(3)), Some(&Pos(30)));
        assert_eq!(col.get(eid(1)), Some(&Pos(10)));
        assert!(!col.contains(eid(2)));
        assert_eq!(col.len(), 2);
        // Removing the moved element afterward still resolves.
        assert_eq!(col.remove_typed(eid(3)), Some(Pos(30)));
        assert_eq!(col.len(), 1);
    }

    #[test]
    fn get_any_at_matches_get_any_after_swap_remove() {
        let mut col = TypedColumn::<Pos>::default();
        for i in 1u32..=4 {
            col.insert(eid(i), Pos(i as i64 * 10));
        }
        col.remove_typed(eid(2)); // swap_remove: the last element moves into slot 1
        let ids = col.entities().to_vec();
        for (pos, &e) in ids.iter().enumerate() {
            let via_pos = col.get_any_at(pos).downcast_ref::<Pos>();
            let via_id = col.get_any(e).unwrap().downcast_ref::<Pos>();
            assert_eq!(via_pos, via_id);
        }
    }

    #[test]
    fn erased_surface_round_trips() {
        let mut col = TypedColumn::<Pos>::default();
        let v: AnyComponent = Box::new(Pos(42));
        assert!(!col.insert_erased(eid(1), v)); // not present before
        assert!(col.contains(eid(1)));
        assert_eq!(
            col.get_any(eid(1)).unwrap().downcast_ref::<Pos>(),
            Some(&Pos(42))
        );

        let v2: AnyComponent = Box::new(Pos(43));
        assert!(col.insert_erased(eid(1), v2)); // present, replaced
        assert_eq!(col.get(eid(1)), Some(&Pos(43)));

        assert!(ErasedColumn::remove(&mut col, eid(1)));
        assert!(col.is_empty());
        assert!(col.entities().is_empty());
    }

    #[test]
    fn zst_marker_tracks_membership_without_payload() {
        #[derive(Debug, PartialEq)]
        struct Marker;
        let mut col = TypedColumn::<Marker>::default();
        let v: AnyComponent = Box::new(Marker);
        col.insert_erased(eid(7), v);
        assert!(col.contains(eid(7)));
        assert_eq!(col.len(), 1);
        assert_eq!(col.entities(), &[eid(7)]);
        assert!(ErasedColumn::remove(&mut col, eid(7)));
        assert!(col.is_empty());
    }

    #[test]
    fn as_any_mut_downcasts_back_to_typed() {
        let mut col: Box<dyn ErasedColumn> = Box::new(TypedColumn::<Pos>::default());
        col.insert_erased(eid(1), Box::new(Pos(5)));
        let typed = col
            .as_any_mut()
            .downcast_mut::<TypedColumn<Pos>>()
            .expect("column is a TypedColumn<Pos>");
        assert_eq!(typed.insert(eid(1), Pos(6)), Some(Pos(5)));
        assert_eq!(typed.get(eid(1)), Some(&Pos(6)));
    }
}
