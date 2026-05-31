//! A phase — one full proposal/reduce/apply cycle owned by a [`Schedule`].
//!
//! Each phase carries its own systems, reducers, and default strategy.
//! [`Phase::step`] runs the systems, collects their proposals, drops those
//! targeting despawned or missing entities, reduces the rest per
//! `(component, entity)`, then applies despawns, reductions, and spawns —
//! in that order — before returning.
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
    world::World,
};
use std::{
    any::{Any, TypeId},
    collections::{HashMap, HashSet},
    fmt,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::Arc,
};

/// A built-in fallback strategy for proposals targeting a component type with no
/// per-type [`Reducer`] registered on the phase. See [`Phase::with_default_strategy`].
#[derive(Debug, Clone, Copy)]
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
    mut_resources: HashSet<TypeId>,
    reducers: HashMap<TypeId, Arc<dyn ErasedReducer>>,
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
            mut_resources: HashSet::new(),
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
    /// Defaults to off. When set, the phase's systems — mut and read alike — run
    /// concurrently inside `Phase::step` via rayon's work-stealing pool. The framework
    /// gives no order guarantee between systems; reducers must be order-independent
    /// (see [`Reducer`](crate::Reducer)). Idempotent — calling twice has the same
    /// effect as once. Composes with [`parallel_reduce`](Self::parallel_reduce).
    ///
    /// # When this helps vs hurts
    ///
    /// Rayon's pool amortizes thread cost across calls, but the per-call pool dispatch
    /// (queue insert + steal + result collect) still has a residual overhead. For very
    /// light per-system workloads (microseconds per system), serial typically wins by
    /// single-digit to ~30 %; see `benches/systems_fan_out.rs`. The break-even shifts in
    /// the parallel direction as per-system work grows. Profile before opting in for
    /// tiny phases.
    #[must_use]
    pub fn parallel(mut self) -> Self {
        self.parallel = true;
        self
    }

    /// Enables concurrent execution of this phase's reducer fan-out.
    ///
    /// Defaults to off. When set, each `(component, entity)` reduction group runs on its
    /// own task inside `Phase::step`. Orthogonal to [`parallel`](Self::parallel) — use
    /// either, both, or neither. Idempotent.
    ///
    /// # When this helps vs hurts
    ///
    /// The pool dispatch cost has to be amortized against per-group reducer work. With
    /// cheap reducers (e.g. `LastWriteWins` or single-arithmetic-op closures), serial
    /// reduce typically wins because the per-group work is dominated by pool overhead;
    /// see `benches/reduce_fan_out.rs`. `parallel_reduce` starts paying for itself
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

    /// Registers a mutable system that receives `&mut R` for 1–4 declared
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
    /// still be logically inconsistent — that's the user's bug — but the
    /// framework's structural state is.
    #[must_use]
    pub fn with_mut_system<S, M>(mut self, system: S) -> Self
    where
        S: IntoErasedMutSystem<M>,
    {
        let erased = system.into_erased();
        for id in erased.resource_type_ids() {
            // Duplicate-detection is reported on first collision; the partially
            // populated `mut_resources` is discarded along with `self` since the
            // builder consumes by value and a panic unwinds past the caller.
            if !self.mut_resources.insert(*id) {
                panic!(
                    "phase '{}' already has a mutable system declaring &mut {:?}",
                    self.name, id
                );
            }
        }
        self.entries.push(PhaseEntry::Mut(erased));
        self
    }

    /// Registers the [`Reducer`] for component type `C` on this phase,
    /// replacing any previous one.
    #[must_use]
    pub fn with_reducer<C: Component, R: Reducer<C>>(mut self, reducer: R) -> Self {
        self.reducers
            .insert(TypeId::of::<C>(), Arc::new(Erased::<C, R>::new(reducer)));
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
    /// despawns, reductions, and spawns — in that order. Returns immediately if
    /// the phase has no entries.
    ///
    /// When [`parallel`](Self::parallel) is set, all systems — mut and read alike — run
    /// concurrently via rayon's work-stealing pool; the framework gives no order
    /// guarantee between them. When [`parallel_reduce`](Self::parallel_reduce) is set,
    /// each reduction group runs on its own rayon task. Both default off; either may
    /// be set independently of the other.
    ///
    /// # Reports
    /// Returns a [`PhaseReport`] of this step's apply-pass counts (proposals
    /// collected, spawns, despawns, reduction groups). The report's
    /// [`elapsed`](PhaseReport::elapsed) is zero — a phase does not time itself;
    /// [`Schedule::step`](crate::Schedule::step) measures and stamps the duration.
    /// The counts are computed unconditionally but cost only O(1) reads of
    /// existing state plus one increment per collected proposal, so a direct
    /// caller that ignores the return value pays no measurable overhead.
    ///
    /// # Panics
    /// - Panics if a `Set` or `Remove` proposal targets a component type with no
    ///   registered reducer on this phase and the phase has no default strategy set.
    /// - Panics if any mutable system on this phase declares `&mut R` but `R` is
    ///   not present on the world.
    /// - Panics if any system in this phase calls [`World::resource`] for a
    ///   resource declared `&mut` by another system in the phase.
    ///
    /// # Consistency
    /// After return *or* panic during system execution, every resource on the
    /// world at entry is on the world at exit, and the phase-scope resource
    /// lock is released. (The pre-existing missing-reducer panic during the
    /// reduce/apply pass may still leave component state half-applied; see
    /// `docs/feature/4-mutable-resources/research.md` D16.)
    ///
    /// Under [`parallel`](Self::parallel), per-system mut resources are taken out of
    /// the world before the fan-out and put back after join — including on panic. If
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
    /// silent — events describe the proposal pipeline's output only.
    pub fn step(&self, world: &mut World) -> PhaseReport {
        if self.entries.is_empty() {
            return PhaseReport::counts(0, 0, 0, 0);
        }

        world.lock_resources(&self.name, &self.mut_resources);

        let result = catch_unwind(AssertUnwindSafe(|| {
            if self.parallel {
                run_systems_parallel(&self.entries, world, &self.name)
            } else {
                let mut batches: Vec<Proposals> = Vec::with_capacity(self.entries.len());
                for entry in &self.entries {
                    match entry {
                        PhaseEntry::Read(system) => batches.push(system.run(world)),
                        PhaseEntry::Mut(wrapper) => {
                            let mut slot = wrapper.take_resources(world, &self.name);
                            let inner = catch_unwind(AssertUnwindSafe(|| {
                                wrapper.run_taken(&*world, slot.as_mut())
                            }));
                            wrapper.put_back(world, slot);
                            match inner {
                                Ok(proposals) => batches.push(proposals),
                                Err(payload) => resume_unwind(payload),
                            }
                        }
                    }
                }
                batches
            }
        }));

        world.unlock_resources();

        let batches = match result {
            Ok(b) => b,
            Err(payload) => resume_unwind(payload),
        };

        // Pre-size by_component from the proposal count (an upper bound on the group
        // count) so the map never grows/rehashes mid-build (idea-3 D4 D1b).
        let total_proposals: usize = batches.iter().map(Proposals::len).sum();
        let mut by_component: HashMap<(TypeId, EntityId), ErasedChanges> =
            HashMap::with_capacity(total_proposals);
        let mut spawns: Vec<ComponentBundle> = Vec::new();
        let mut despawns: HashSet<EntityId> = HashSet::new();
        let mut proposals = 0usize;

        for batch in batches {
            for Proposal(kind) in batch {
                proposals += 1;
                match kind {
                    ProposalKind::Set {
                        entity,
                        type_id,
                        value,
                    } => {
                        by_component
                            .entry((type_id, entity))
                            .or_default()
                            .push(ErasedChange::Set(value));
                    }
                    ProposalKind::Remove { entity, type_id } => {
                        by_component
                            .entry((type_id, entity))
                            .or_default()
                            .push(ErasedChange::Remove);
                    }
                    ProposalKind::Spawn { bundle } => spawns.push(bundle),
                    ProposalKind::Despawn { entity } => {
                        despawns.insert(entity);
                    }
                }
            }
        }

        by_component.retain(|(_, entity), _| !despawns.contains(entity) && world.exists(*entity));
        let groups = by_component.len();
        for entity in &despawns {
            world.record_despawn_events(*entity);
        }
        for entity in &despawns {
            world.despawn(*entity);
        }

        // Resolve each reducer to its column's `ComponentId` once per step (≤ M entries),
        // so the reduce/apply passes index an array by id instead of hashing a `TypeId`
        // for every group's reducer lookup, `current` fetch, and apply ops.
        let mut reducer_by_id: Vec<Option<&Arc<dyn ErasedReducer>>> =
            vec![None; world.columns.len()];
        for (type_id, reducer) in &self.reducers {
            if let Some(cid) = world.component_id(*type_id) {
                reducer_by_id[cid.0 as usize] = Some(reducer);
            }
        }

        let resolved: Vec<_> = if self.parallel_reduce {
            run_reduce_parallel(
                by_component.into_iter().collect(),
                world,
                &self.name,
                &reducer_by_id,
                self.default_strategy,
            )
        } else {
            by_component
                .into_iter()
                .map(|((type_id, entity), changes)| {
                    let id = world.require_component_id_for(type_id);
                    let current = world.raw_get_by_id(id, entity);
                    let next = dispatch_reducer(
                        id,
                        type_id,
                        changes,
                        current,
                        &self.name,
                        &reducer_by_id,
                        self.default_strategy,
                    );
                    (id, entity, next)
                })
                .collect()
        };

        for (id, entity, next) in resolved {
            let was_present = world.contains_by_id(id, entity);
            match next {
                Some(value) => {
                    world.raw_insert_by_id(id, entity, value);
                    world.record_set_event_by_id(id, entity, was_present);
                }
                None => {
                    world.raw_remove_by_id(id, entity);
                    if was_present {
                        world.record_remove_event_by_id(id, entity);
                    }
                }
            }
        }
        let spawn_count = spawns.len();
        let despawn_count = despawns.len();
        for bundle in spawns {
            let type_ids: Vec<TypeId> = bundle.parts.iter().map(|(t, _)| *t).collect();
            let entity = world.spawn(bundle);
            world.record_spawn_events(entity, &type_ids);
        }

        PhaseReport::counts(proposals, spawn_count, despawn_count, groups)
    }
}

/// Reduces one group: fetches `current` by [`ComponentId`], picks the id-indexed reducer
/// (falling back to the phase's default strategy), and panics naming `type_id` when
/// neither exists. Used by both the serial and parallel reduce paths.
fn dispatch_reducer(
    id: ComponentId,
    type_id: TypeId,
    changes: ErasedChanges,
    current: Option<&(dyn Any + Send + Sync)>,
    phase_name: &str,
    reducer_by_id: &[Option<&Arc<dyn ErasedReducer>>],
    default_strategy: Option<DefaultStrategy>,
) -> Option<AnyComponent> {
    match reducer_by_id[id.0 as usize] {
        Some(reducer) => reducer.reduce(current, changes),
        None => match default_strategy {
            Some(strategy) => strategy.reduce(current, changes),
            None => panic!(
                "phase '{}' has no reducer registered for {:?} and no default strategy set",
                phase_name, type_id
            ),
        },
    }
}

/// Runs `entries` concurrently via rayon's work-stealing pool. Mut entries' resources are
/// taken before fan-out and put back after join — including on panic — so the consistency
/// invariant from feature 4 D16 carries through to parallel mode. Returns per-entry
/// `Proposals` in registration order; re-raises the first panic after every put-back has
/// run.
fn run_systems_parallel(
    entries: &[PhaseEntry],
    world: &mut World,
    phase_name: &str,
) -> Vec<Proposals> {
    use rayon::prelude::*;

    let mut slots: Vec<Option<Box<dyn Any + Send>>> = entries
        .iter()
        .map(|entry| match entry {
            PhaseEntry::Mut(sys) => Some(sys.take_resources(world, phase_name)),
            PhaseEntry::Read(_) => None,
        })
        .collect();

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

    let mut out = Vec::with_capacity(results.len());
    let mut first_err: Option<Box<dyn Any + Send>> = None;
    for r in results {
        match r {
            Ok(p) => out.push(p),
            Err(e) if first_err.is_none() => first_err = Some(e),
            Err(_) => {} // subsequent panics dropped; first one wins
        }
    }
    if let Some(err) = first_err {
        resume_unwind(err);
    }
    out
}

/// Reduces `groups` concurrently via rayon's work-stealing pool. One task per group;
/// returns the resolved values in arbitrary order (apply does not depend on order).
/// Re-raises the first panic after the join.
fn run_reduce_parallel(
    groups: Vec<((TypeId, EntityId), ErasedChanges)>,
    world: &World,
    phase_name: &str,
    reducer_by_id: &[Option<&Arc<dyn ErasedReducer>>],
    default_strategy: Option<DefaultStrategy>,
) -> Vec<(ComponentId, EntityId, Option<AnyComponent>)> {
    use rayon::prelude::*;

    type ReduceResult = (ComponentId, EntityId, Option<AnyComponent>);
    let results: Vec<Result<ReduceResult, Box<dyn Any + Send>>> = groups
        .into_par_iter()
        .map(|((type_id, entity), changes)| {
            catch_unwind(AssertUnwindSafe(|| {
                let id = world.require_component_id_for(type_id);
                let current = world.raw_get_by_id(id, entity);
                let resolved = dispatch_reducer(
                    id,
                    type_id,
                    changes,
                    current,
                    phase_name,
                    reducer_by_id,
                    default_strategy,
                );
                (id, entity, resolved)
            }))
        })
        .collect();

    let mut out = Vec::with_capacity(results.len());
    let mut first_err: Option<Box<dyn Any + Send>> = None;
    for r in results {
        match r {
            Ok(v) => out.push(v),
            Err(e) if first_err.is_none() => first_err = Some(e),
            Err(_) => {}
        }
    }
    if let Some(err) = first_err {
        resume_unwind(err);
    }
    out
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
