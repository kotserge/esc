use crate::{
    bundle::ComponentBundle,
    component::Component,
    entity::EntityId,
    erased::AnyComponent,
    query::Query,
    resource::{Resource, Resources},
};
use std::any::TypeId;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub struct World {
    resources: Resources,
    next_id: u64,
    entities: HashSet<EntityId>,
    columns: HashMap<TypeId, HashMap<EntityId, AnyComponent>>,
}

impl World {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_resource<R: Resource>(&mut self, r: R) {
        self.resources.insert(r);
    }

    pub fn resource<R: Resource>(&self) -> Option<&R> {
        self.resources.get::<R>()
    }

    pub fn spawn(&mut self, bundle: ComponentBundle) -> EntityId {
        let id = self.allocate_id();
        for (tid, v) in bundle.parts {
            self.raw_insert(tid, id, v);
        }
        id
    }

    pub fn despawn(&mut self, entity: EntityId) {
        self.entities.remove(&entity);
        for column in self.columns.values_mut() {
            column.remove(&entity);
        }
        self.columns.retain(|_, col| !col.is_empty());
    }

    pub fn contains(&self, e: EntityId) -> bool {
        self.entities.contains(&e)
    }

    pub fn entities(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.entities.iter().copied()
    }

    pub fn insert<C: Component>(&mut self, e: EntityId, c: C) {
        let tid = TypeId::of::<C>();
        self.columns.entry(tid).or_default().insert(e, Box::new(c));
    }

    pub fn remove<C: Component>(&mut self, e: EntityId) -> Option<C> {
        let tid = TypeId::of::<C>();
        self.columns
            .get_mut(&tid)?
            .remove(&e)
            .map(|c| *c.downcast::<C>().unwrap())
    }

    pub fn get<C: Component>(&self, entity: EntityId) -> Option<&C> {
        self.columns
            .get(&TypeId::of::<C>())?
            .get(&entity)?
            .downcast_ref::<C>()
    }

    pub fn has<C: Component>(&self, entity: EntityId) -> bool {
        self.columns
            .get(&TypeId::of::<C>())
            .is_some_and(|c| c.contains_key(&entity))
    }

    pub fn query(&self) -> Query<'_> {
        Query::new(self)
    }

    pub(crate) fn column(&self, tid: &TypeId) -> Option<&HashMap<EntityId, AnyComponent>> {
        self.columns.get(tid)
    }

    pub(crate) fn raw_get(&self, tid: &TypeId, e: EntityId) -> Option<&AnyComponent> {
        self.columns.get(tid)?.get(&e)
    }

    pub(crate) fn raw_insert(&mut self, tid: TypeId, e: EntityId, v: AnyComponent) {
        self.columns.entry(tid).or_default().insert(e, v);
    }

    pub(crate) fn raw_remove(&mut self, tid: TypeId, e: EntityId) {
        if let Some(column) = self.columns.get_mut(&tid) {
            column.remove(&e);
        }
    }

    fn allocate_id(&mut self) -> EntityId {
        let id = EntityId(self.next_id);
        self.next_id += 1;
        self.entities.insert(id);
        id
    }
}
