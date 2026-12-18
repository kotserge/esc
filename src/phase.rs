//! A phase - one full proposal/reduce/apply cycle owned by a [`Schedule`].
//!
//! Each phase carries its own systems, reducers, and default strategy.
//! [`Phase::step`] runs the systems, collects their proposals, drops those
//! targeting despawned or missing entities, reduces the rest per
//! `(component, entity)`, then applies despawns, reductions, and spawns -
//! in that order - before returning.
//!
//! A [`Schedule`](crate::Schedule) is an ordered list of phases; phases run
//! sequentially, and phase B sees the fully-mutated world produced by phase A.

use crate::{
    component::{Component, ComponentBundle, ComponentId},
    entity::EntityId,
    erased::{
        AnyComponent, Erased, ErasedChange, ErasedChanges, ErasedMutSystem, ErasedReducer,
        IntoErasedMutSystem,
    },
    proposal::{Proposal, ProposalKind, Proposals},
    reducer::Reducer,
    report::PhaseReport,
    system::System,
    world::{GroupScratch, World, WriteKind},
};
use rayon::prelude::*;
use std::{
    any::{Any, TypeId},
    collections::{HashMap, HashSet, hash_map::Entry},
    fmt,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::Arc,
};

/// A built-in fallback strategy for proposals targeting a component type with no
/// per-type [`Reducer`] registered on the phase. See [`Phase::with_default_strategy`].
///
/// Marked `#[non_exhaustive]`: more built-in strategies may be added without a
/// breaking change, so consumers must match with a wildcard arm.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum DefaultStrategy {
    /// Keep the value from the last `Set` change in system order; a final
    /// `Remove` leaves the component absent.
    LastWriteWins,
}

impl DefaultStrategy {
    fn reduce(
        self,
        _current: Option<&(dyn Any + Send + Sync)>,
        changes: ErasedChanges,
    ) -> Option<AnyComponent> {
        match self {
            DefaultStrategy::LastWriteWins => match changes.into_last()? {
                ErasedChange::Set(value) => Some(value),
                ErasedChange::Remove => None,
            },
        }
    }
}

/// A read-only or mutable entry stored on a [`Phase`].
#[derive(Clone)]
enum PhaseEntry {
    Read(Arc<dyn System>),
    Mut(Arc<dyn ErasedMutSystem>),
}

/// A single full step cycle within a [`Schedule`](crate::Schedule).
///
/// Built via [`Phase::new`] and the `with_*` builders. Cloning a phase shares
/// its systems and reducers via [`Arc`] (no deep copy).
#[derive(Clone)]
pub struct Phase {
    name: String,
    entries: Vec<PhaseEntry>,
    /// Resource types declared `&mut` by this phase's mut systems; cloned into the
    /// world's lock on every mut step.
    mut_resources: Vec<TypeId>,
    /// Per component type: its type name (for panic messages) and its reducer.
    reducers: HashMap<TypeId, (&'static str, Arc<dyn ErasedReducer>)>,
    default_strategy: Option<DefaultStrategy>,
    parallel: bool,
    parallel_reduce: bool,
}

impl Phase {
    /// Creates an empty phase named `name`.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            entries: Vec::new(),
            mut_resources: Vec::new(),
            reducers: HashMap::new(),
            default_strategy: None,
            parallel: false,
            parallel_reduce: false,
        }
    }

    /// The phase's name, as given to [`Phase::new`].
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Enables concurrent execution of this phase's systems.
    ///
    /// Defaults to off. When set, the phase's systems - mut and read alike - run
    /// concurrently inside `Phase::step` via rayon's work-stealing pool. The framework
    /// gives no order guarantee between systems; reducers must be order-independent
    /// (see [`Reducer`](crate::Reducer)). Idempotent - calling twice has the same
    /// effect as once. Composes with [`parallel_reduce`](Self::parallel_reduce).
    ///
    /// # When this helps vs hurts
    ///
    /// Rayon's pool amortizes thread cost across calls, but the per-call pool dispatch
    /// (queue insert + steal + result collect) still has a residual overhead. For very
    /// light per-system workloads (microseconds per system), serial typically wins. The
    /// break-even shifts in the parallel direction as per-system work grows. Profile before opting in for
    /// tiny phases.
    #[must_use]
    pub fn parallel(mut self) -> Self {
        self.parallel = true;
        self
    }

    /// Enables concurrent execution of this phase's reducer fan-out.
    ///
    /// Defaults to off. When set, each `(component, entity)` reduction group runs on its
    /// own task inside `Phase::step`. Orthogonal to [`parallel`](Self::parallel) - use
    /// either, both, or neither. Idempotent.
    ///
    /// # When this helps vs hurts
    ///
    /// The pool dispatch cost has to be amortized against per-group reducer work. With
    /// cheap reducers (e.g. `LastWriteWins` or single-arithmetic-op closures), serial
    /// reduce typically wins because the per-group work is dominated by pool overhead.
    /// `parallel_reduce` starts paying for itself
    /// somewhere around hundreds of microseconds of per-group reducer work, or once the
    /// group count is large enough that the parallel dispatch can keep all cores busy.
    /// Profile before opting in.
    #[must_use]
    pub fn parallel_reduce(mut self) -> Self {
        self.parallel_reduce = true;
        self
    }

    /// Registers a read-only system. The framework gives no ordering guarantees
    /// between systems on the same phase; if ordering matters, split into
    /// separate phases.
    #[must_use]
    pub fn with_system<S: System + 'static>(mut self, system: S) -> Self {
        self.entries.push(PhaseEntry::Read(Arc::new(system)));
        self
    }

    /// Registers a mutable system that receives `&mut R` for 1-4 declared
    /// resource types. The framework gives no ordering guarantees between
    /// systems on the same phase; if ordering matters, split into separate
    /// phases.
    ///
    /// While the system runs, each declared resource is briefly taken out of
    /// the world; the body must use the `&mut R` parameters rather than
    /// [`World::resource`]. Any other system in the same phase that attempts
    /// to read a declared resource via [`World::resource`] panics with a
    /// message naming the phase and the resource type.
    ///
    /// # Panics
    /// - Panics at registration if any of the system's declared `&mut R` types
    ///   were already declared by an earlier mutable system on this phase
    ///   (each resource may be mutated by at most one system per phase).
    /// - Panics at step time if a declared `R` is not present on the world.
    /// - Panics at step time if another system in this phase reads a declared
    ///   `R` via [`World::resource`].
    ///
    /// # Consistency
    /// If the system (or any other system in this phase) panics, declared
    /// resources are restored to the world and the phase-scope lock is
    /// released before the panic propagates. The user's resource data may
    /// still be logically inconsistent - that's the user's bug - but the
    /// framework's structural state is.
    #[must_use]
    pub fn with_mut_system<S, M>(mut self, system: S) -> Self
    where
        S: IntoErasedMutSystem<M>,
    {
        let erased = system.into_erased();
        for (id, name) in erased
            .resource_type_ids()
            .iter()
            .zip(erased.resource_type_names())
        {
            if self.mut_resources.contains(id) {
                panic!(
                    "phase '{}' already has a mutable system declaring &mut {name}",
                    self.name
                );
            }
            self.mut_resources.push(*id);
        }
        self.entries.push(PhaseEntry::Mut(erased));
        self
    }

    /// Registers the [`Reducer`] for component type `C` on this phase,
    /// replacing any previous one.
    #[must_use]
    pub fn with_reducer<C: Component, R: Reducer<C>>(mut self, reducer: R) -> Self {
        self.reducers.insert(
            TypeId::of::<C>(),
            (
                std::any::type_name::<C>(),
                Arc::new(Erased::<C, R>::new(reducer)),
            ),
        );
        self
    }

    /// Registers the [`DefaultStrategy`] used when a proposal targets a component
    /// type with no per-type [`Reducer`] registered on this phase. Per-type
    /// registrations always take precedence.
    #[must_use]
    pub fn with_default_strategy(mut self, strategy: DefaultStrategy) -> Self {
        self.default_strategy = Some(strategy);
        self
    }

    /// Runs one full step cycle of this phase against `world`.
    ///
    /// Collects proposals from every system, drops those targeting despawned or
    /// missing entities, reduces the rest per `(component, entity)`, then applies
    /// despawns, reductions, and spawns - in that order. Returns immediately if
    /// the phase has no entries.
    ///
    /// When [`parallel`](Self::parallel) is set, all systems - mut and read alike - run
    /// concurrently via rayon's work-stealing pool; the framework gives no order
    /// guarantee between them. When [`parallel_reduce`](Self::parallel_reduce) is set,
    /// each reduction group runs on its own rayon task. Both default off; either may
    /// be set independently of the other.
    ///
    /// # Reports
    /// Returns a [`PhaseReport`] of this step's apply-pass counts (proposals
    /// collected, spawns, despawns, reduction groups). The report's
    /// [`elapsed`](PhaseReport::elapsed) is zero - a phase does not time itself;
    /// [`Schedule::step`](crate::Schedule::step) measures and stamps the duration.
    /// The counts are computed unconditionally but cost only O(1) reads of
    /// existing state plus one increment per collected proposal, so a direct
    /// caller that ignores the return value pays no measurable overhead.
    ///
    /// # Panics
    /// - Panics if a `Set` or `Remove` proposal targets a component type with no
    ///   registered reducer on this phase and the phase has no default strategy set.
    ///   Reducer coverage is validated up front, before despawns or any other
    ///   mutation, so this panic leaves the world exactly as the systems saw it.
    /// - Panics if this phase carries a reducer for a component type the world never
    ///   registered - the reducer could otherwise never run, silently degrading to
    ///   the default strategy (or to the missing-reducer panic, blaming the wrong
    ///   cause).
    /// - Panics if any mutable system on this phase declares `&mut R` but `R` is
    ///   not present on the world.
    /// - Panics if any system in this phase calls [`World::resource`] for a
    ///   resource declared `&mut` by another system in the phase.
    ///
    /// # Consistency
    /// After return *or* panic during system execution, every resource on the
    /// world at entry is on the world at exit, and the phase-scope resource
    /// lock is released. The reduce/apply pass's own panics (missing reducer,
    /// unregistered reducer or proposal type) fire during pre-apply validation,
    /// before any despawn or component mutation. A panic inside a *user* reducer
    /// can still leave the step's mutations partially applied.
    ///
    /// Under [`parallel`](Self::parallel), per-system mut resources are taken out of
    /// the world before the fan-out and put back after join - including on panic. If
    /// any parallel task panics, every other task is allowed to complete, every
    /// put-back runs, and only then is the first panic re-raised; subsequent panics
    /// are dropped. Under [`parallel_reduce`](Self::parallel_reduce) the same
    /// first-panic-wins semantics apply to the reduce fan-out; no extra cleanup is
    /// needed because groups don't hold resources.
    ///
    /// # Lifecycle events
    /// For component types registered via [`World::track`](crate::World::track), the
    /// apply pass writes transitions into the world's pending event buffer: `added` on
    /// `(None -> Some)`, `changed` on `(Some -> Some)`, `removed` on `(Some -> None)`,
    /// plus entity-level `spawned` / `despawned` for proposal-driven entity changes.
    /// Writes go to `pending` and become visible via the bare lifecycle reads only after
    /// the next [`World::flush_events`](crate::World::flush_events) (called automatically
    /// by [`Schedule::step`](crate::Schedule::step)); the [`pending()`](crate::World::pending)
    /// reads expose them within the same tick. Direct out-of-`Phase::step` mutations on
    /// [`World`] (e.g. [`World::spawn`](crate::World::spawn) called between phases) are
    /// silent - events describe the proposal pipeline's output only.
    pub fn step(&self, world: &mut World) -> PhaseReport {
        if self.entries.is_empty() {
            return PhaseReport::counts(0, 0, 0, 0);
        }

        let batches = self.run_systems(world);
        let Collected {
            buckets,
            spawns,
            despawns,
            proposals,
        } = collect_proposals(world, batches);
        let reduction = self.reduction(world);
        reduction.validate_coverage(&buckets);

        // Despawn before grouping: swap_remove shifts the dense slots grouping keys on.
        let despawn_count = apply_despawns(world, despawns);
        let grouped = group_changes(world, buckets);
        let group_count = grouped.len();
        let resolved = self.reduce(&reduction, world, grouped);
        apply_resolved(world, resolved);
        let spawn_count = apply_spawns(world, spawns);

        PhaseReport::counts(proposals, spawn_count, despawn_count, group_count)
    }

    /// Runs every system against `world` under the phase's resource lock and returns their
    /// proposals in registration order. The lock is released and every taken resource is
    /// put back before a system's panic propagates.
    fn run_systems(&self, world: &mut World) -> Vec<Proposals> {
        // A read-only phase declares no `&mut R`, so there is nothing to lock.
        if !self.mut_resources.is_empty() {
            world.lock_resources(&self.name, &self.mut_resources);
        }

        let result = catch_unwind(AssertUnwindSafe(|| {
            if self.parallel {
                run_systems_parallel(&self.entries, world, &self.name)
            } else {
                run_systems_serial(&self.entries, world, &self.name)
            }
        }));

        world.unlock_resources();
        result.unwrap_or_else(|payload| resume_unwind(payload))
    }

    /// This phase's reducers indexed by `world`'s `ComponentId`s, for one step.
    ///
    /// # Panics
    /// Panics if a reducer targets a component type `world` never registered.
    fn reduction(&self, world: &World) -> Reduction<'_> {
        let mut by_id: Vec<Option<&Arc<dyn ErasedReducer>>> = vec![None; world.columns.len()];
        for (type_id, (type_name, reducer)) in &self.reducers {
            let Some(id) = world.component_id(*type_id) else {
                panic!(
                    "phase '{}' carries a reducer for `{type_name}`, which is not registered \
                     on the world; register the component before driving the schedule",
                    self.name
                );
            };
            by_id[id.index()] = Some(reducer);
        }
        Reduction {
            phase_name: &self.name,
            by_id,
            default_strategy: self.default_strategy,
        }
    }

    /// Reduces every group, on rayon's pool when [`parallel_reduce`](Self::parallel_reduce)
    /// is set; the order of the result is unspecified. Under `parallel_reduce` the first
    /// panic is re-raised after every group has finished.
    fn reduce(
        &self,
        reduction: &Reduction<'_>,
        world: &World,
        grouped: Vec<Grouped>,
    ) -> Vec<Resolved> {
        if !self.parallel_reduce {
            return grouped
                .into_iter()
                .map(|group| reduction.resolve(world, group))
                .collect();
        }

        let results = grouped
            .into_par_iter()
            .map(|group| catch_unwind(AssertUnwindSafe(|| reduction.resolve(world, group))))
            .collect();
        collect_or_resume_first_panic(results)
    }
}

/// One step's proposals, sorted by kind.
struct Collected {
    /// `Set` and `Remove` changes, one bucket per registered component type.
    buckets: Vec<TypeBucket>,
    spawns: Vec<ComponentBundle>,
    despawns: HashSet<EntityId>,
    /// The number of proposals of every kind.
    proposals: usize,
}

/// A component type's collected `Set`/`Remove` changes for a step, bucketed by
/// `ComponentId`. `type_name` is stamped on first push (used only in panic messages);
/// an empty bucket is skipped before it is ever read.
#[derive(Default)]
struct TypeBucket {
    type_name: Option<&'static str>,
    changes: Vec<(EntityId, ErasedChange)>,
}

impl TypeBucket {
    /// Appends `change` for `entity` and stamps the bucket's type name.
    fn push(&mut self, type_name: &'static str, entity: EntityId, change: ErasedChange) {
        self.type_name = Some(type_name);
        self.changes.push((entity, change));
    }
}

/// One reduction group: every change for a single `(component, entity)` this step. `kind`
/// says whether the entity already held the component, which decides the added-vs-changed
/// lifecycle split.
struct Grouped {
    id: ComponentId,
    type_name: &'static str,
    entity: EntityId,
    kind: WriteKind,
    changes: ErasedChanges,
}

impl Grouped {
    /// A group holding its first change.
    fn new(
        id: ComponentId,
        type_name: &'static str,
        entity: EntityId,
        kind: WriteKind,
        change: ErasedChange,
    ) -> Self {
        let mut changes = ErasedChanges::default();
        changes.push(change);
        Self {
            id,
            type_name,
            entity,
            kind,
            changes,
        }
    }
}

/// A group's reduced next value, `None` meaning absent, ready to apply.
struct Resolved {
    id: ComponentId,
    entity: EntityId,
    kind: WriteKind,
    next: Option<AnyComponent>,
}

/// A phase's reducers indexed by `ComponentId`, with its default strategy, for one step.
struct Reduction<'a> {
    phase_name: &'a str,
    by_id: Vec<Option<&'a Arc<dyn ErasedReducer>>>,
    default_strategy: Option<DefaultStrategy>,
}

impl Reduction<'_> {
    /// Checks that every bucket with changes has a reducer or a default strategy to go to.
    ///
    /// # Panics
    /// Panics, naming the phase and the type, if a bucket with changes has neither.
    fn validate_coverage(&self, buckets: &[TypeBucket]) {
        if self.default_strategy.is_some() {
            return;
        }
        for (bucket, reducer) in buckets.iter().zip(&self.by_id) {
            if bucket.changes.is_empty() || reducer.is_some() {
                continue;
            }
            missing_reducer_panic(
                self.phase_name,
                bucket
                    .type_name
                    .expect("a non-empty bucket carries its type name"),
            );
        }
    }

    /// Reduces `group` against its current value in `world`, with the type's reducer or,
    /// failing that, the default strategy.
    ///
    /// # Panics
    /// Panics if neither exists; [`validate_coverage`](Self::validate_coverage) rules this
    /// out before any mutation.
    fn resolve(&self, world: &World, group: Grouped) -> Resolved {
        let Grouped {
            id,
            type_name,
            entity,
            kind,
            changes,
        } = group;
        let current = world.raw_get_by_id(id, entity);
        let next = match (self.by_id[id.index()], self.default_strategy) {
            (Some(reducer), _) => reducer.reduce(current, changes),
            (None, Some(strategy)) => strategy.reduce(current, changes),
            (None, None) => missing_reducer_panic(self.phase_name, type_name),
        };
        Resolved {
            id,
            entity,
            kind,
            next,
        }
    }
}

/// The no-reducer-no-default panic, naming the phase and the component type. Raised by
/// [`Reduction::validate_coverage`]; [`Reduction::resolve`] keeps it as a fallback for the
/// same condition.
fn missing_reducer_panic(phase_name: &str, type_name: &str) -> ! {
    panic!(
        "phase '{phase_name}' has no reducer registered for `{type_name}` \
         and no default strategy set"
    )
}

/// Runs `entries` one after another, returning their proposals in registration order.
fn run_systems_serial(
    entries: &[PhaseEntry],
    world: &mut World,
    phase_name: &str,
) -> Vec<Proposals> {
    entries
        .iter()
        .map(|entry| match entry {
            PhaseEntry::Read(system) => system.run(world),
            PhaseEntry::Mut(system) => run_mut_system(system.as_ref(), world, phase_name),
        })
        .collect()
}

/// Takes `system`'s declared resources out of `world`, runs it, and puts them back, also
/// when the system panics; the panic then propagates.
fn run_mut_system(system: &dyn ErasedMutSystem, world: &mut World, phase_name: &str) -> Proposals {
    let mut taken = system.take_resources(world, phase_name);
    let result = catch_unwind(AssertUnwindSafe(|| {
        system.run_taken(&*world, taken.as_mut())
    }));
    system.put_back(world, taken);
    result.unwrap_or_else(|payload| resume_unwind(payload))
}

/// Drains a parallel join's results: collects every `Ok` in order, keeps the first `Err`, and
/// re-raises it once all results are drained (subsequent panics are dropped - first one wins).
/// Shared by the system and reduce fan-out paths.
fn collect_or_resume_first_panic<T>(results: Vec<Result<T, Box<dyn Any + Send>>>) -> Vec<T> {
    let mut out = Vec::with_capacity(results.len());
    let mut first_err: Option<Box<dyn Any + Send>> = None;
    for r in results {
        match r {
            Ok(value) => out.push(value),
            Err(e) if first_err.is_none() => first_err = Some(e),
            Err(_) => {} // subsequent panics dropped; first one wins
        }
    }
    if let Some(err) = first_err {
        resume_unwind(err);
    }
    out
}

/// Runs `entries` concurrently via rayon's work-stealing pool. Mut entries' resources are
/// taken before fan-out and put back after join - including on panic - so the consistency
/// guarantee of [`Phase::step`] carries through to parallel mode. Returns per-entry
/// `Proposals` in registration order; re-raises the first panic after every put-back has
/// run.
fn run_systems_parallel(
    entries: &[PhaseEntry],
    world: &mut World,
    phase_name: &str,
) -> Vec<Proposals> {
    // Take one system at a time so a panic mid-take can put back what was already taken.
    let mut slots: Vec<Option<Box<dyn Any + Send>>> = Vec::with_capacity(entries.len());
    for entry in entries {
        let slot = match entry {
            PhaseEntry::Mut(sys) => {
                match catch_unwind(AssertUnwindSafe(|| sys.take_resources(world, phase_name))) {
                    Ok(bag) => Some(bag),
                    Err(payload) => {
                        for (entry, slot) in entries.iter().zip(slots) {
                            if let (PhaseEntry::Mut(sys), Some(bag)) = (entry, slot) {
                                sys.put_back(world, bag);
                            }
                        }
                        resume_unwind(payload);
                    }
                }
            }
            PhaseEntry::Read(_) => None,
        };
        slots.push(slot);
    }

    let world_ref: &World = &*world;

    let results: Vec<Result<Proposals, Box<dyn Any + Send>>> = entries
        .par_iter()
        .zip(slots.par_iter_mut())
        .map(|(entry, slot)| {
            catch_unwind(AssertUnwindSafe(|| match entry {
                PhaseEntry::Read(sys) => sys.run(world_ref),
                PhaseEntry::Mut(sys) => {
                    let bag = slot.as_mut().expect("BUG: mut entry has no slot");
                    sys.run_taken(world_ref, bag.as_mut())
                }
            }))
        })
        .collect();

    for (entry, slot) in entries.iter().zip(slots) {
        if let (PhaseEntry::Mut(sys), Some(bag)) = (entry, slot) {
            sys.put_back(world, bag);
        }
    }

    collect_or_resume_first_panic(results)
}

/// Sorts the systems' proposals: `Set` and `Remove` into per-type buckets, spawns and
/// despawns aside.
///
/// # Panics
/// Panics if a `Set` or `Remove` names a component type `world` never registered.
fn collect_proposals(world: &World, batches: Vec<Proposals>) -> Collected {
    let mut collected = Collected {
        buckets: (0..world.columns.len())
            .map(|_| TypeBucket::default())
            .collect(),
        spawns: Vec::new(),
        despawns: HashSet::new(),
        proposals: 0,
    };
    for Proposal(kind) in batches.into_iter().flatten() {
        collected.proposals += 1;
        match kind {
            ProposalKind::Set {
                entity,
                type_id,
                type_name,
                value,
            } => {
                let id = world.require_component_id_named(type_id, type_name);
                collected.buckets[id.index()].push(type_name, entity, ErasedChange::Set(value));
            }
            ProposalKind::Remove {
                entity,
                type_id,
                type_name,
            } => {
                let id = world.require_component_id_named(type_id, type_name);
                collected.buckets[id.index()].push(type_name, entity, ErasedChange::Remove);
            }
            ProposalKind::Spawn { bundle } => collected.spawns.push(bundle),
            ProposalKind::Despawn { entity } => {
                collected.despawns.insert(entity);
            }
        }
    }
    collected
}

/// Despawns every live entity in `despawns`, recording its lifecycle events, and returns
/// how many there were.
fn apply_despawns(world: &mut World, mut despawns: HashSet<EntityId>) -> usize {
    // Drop non-live targets: a stale id would record events from its index's new occupant.
    despawns.retain(|entity| world.exists(*entity));
    for entity in &despawns {
        world.record_despawn_events(*entity);
        world.despawn(*entity);
    }
    despawns.len()
}

/// Groups every bucket's changes per `(component, entity)`, using the world's persistent
/// grouping scratch.
fn group_changes(world: &mut World, buckets: Vec<TypeBucket>) -> Vec<Grouped> {
    let mut scratch = std::mem::take(&mut world.scratch);
    let mut grouped = Vec::new();
    for (index, bucket) in buckets.into_iter().enumerate() {
        if bucket.changes.is_empty() {
            continue;
        }
        group_bucket(
            world,
            &mut scratch,
            ComponentId(index as u16),
            bucket,
            &mut grouped,
        );
    }
    world.scratch = scratch;
    grouped
}

/// Groups one component type's changes per entity into `grouped`: an entity that holds the
/// component (an update) is keyed by its dense slot through `scratch`, one gaining it (an
/// add) by its id. Changes to entities that are not live are dropped.
fn group_bucket(
    world: &World,
    scratch: &mut GroupScratch,
    id: ComponentId,
    bucket: TypeBucket,
    grouped: &mut Vec<Grouped>,
) {
    let type_name = bucket
        .type_name
        .expect("a non-empty bucket carries its type name");
    let column = world.columns[id.index()].as_ref();
    scratch.start_bucket(column.len());
    let mut adds: HashMap<EntityId, usize> = HashMap::new();

    for (entity, change) in bucket.changes {
        let next = grouped.len();
        let (existing, kind) = match column.slot_of_erased(entity) {
            // A slot implies a live entity: despawn cleared dead entities' slots.
            Some(slot) => (scratch.group_of(slot, next), WriteKind::Update),
            None if !world.exists(entity) => continue,
            None => (group_of_add(&mut adds, entity, next), WriteKind::Add),
        };
        match existing {
            Some(index) => grouped[index].changes.push(change),
            None => grouped.push(Grouped::new(id, type_name, entity, kind, change)),
        }
    }
}

/// The group index of `entity`'s add, or `None` the first time, which then records `next`
/// as its group.
fn group_of_add(
    adds: &mut HashMap<EntityId, usize>,
    entity: EntityId,
    next: usize,
) -> Option<usize> {
    match adds.entry(entity) {
        Entry::Occupied(group) => Some(*group.get()),
        Entry::Vacant(group) => {
            group.insert(next);
            None
        }
    }
}

/// Writes every resolved value into `world` and records its lifecycle event.
fn apply_resolved(world: &mut World, resolved: Vec<Resolved>) {
    for Resolved {
        id,
        entity,
        kind,
        next,
    } in resolved
    {
        match (next, kind) {
            (Some(value), _) => {
                world.raw_insert_by_id(id, entity, value);
                world.record_set_event_by_id(id, entity, kind);
            }
            (None, WriteKind::Update) => {
                world.raw_remove_by_id(id, entity);
                world.record_remove_event_by_id(id, entity);
            }
            // An add resolving to `None` never had a slot: nothing to remove, no event.
            (None, WriteKind::Add) => {}
        }
    }
}

/// Spawns every bundle, recording its lifecycle events, and returns how many there were.
fn apply_spawns(world: &mut World, spawns: Vec<ComponentBundle>) -> usize {
    let count = spawns.len();
    for bundle in spawns {
        world.spawn_recorded(bundle);
    }
    count
}

impl fmt::Debug for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let read_systems = self
            .entries
            .iter()
            .filter(|e| matches!(e, PhaseEntry::Read(_)))
            .count();
        let mut_systems = self
            .entries
            .iter()
            .filter(|e| matches!(e, PhaseEntry::Mut(_)))
            .count();
        f.debug_struct("Phase")
            .field("name", &self.name)
            .field("read_systems", &read_systems)
            .field("mut_systems", &mut_systems)
            .field("reducers", &self.reducers.len())
            .field("default_strategy", &self.default_strategy)
            .finish()
    }
}
