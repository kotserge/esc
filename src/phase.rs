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
    // A `Vec` rather than a set: it is cloned into the world's lock on every mut step
    // and probed linearly on every `World::resource` read while locked (idea-4 P7);
    // duplicate detection at registration scans it, which is fine at builder time.
    mut_resources: Vec<TypeId>,
    // The registered type name rides along so step-time panics about a reducer (or
    // the lack of one) can name the type instead of printing an opaque `TypeId`.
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
        for (id, name) in erased
            .resource_type_ids()
            .iter()
            .zip(erased.resource_type_names())
        {
            // Duplicate-detection is reported on first collision; the partially
            // populated `mut_resources` is discarded along with `self` since the
            // builder consumes by value and a panic unwinds past the caller.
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
    ///   Reducer coverage is validated up front, before despawns or any other
    ///   mutation, so this panic leaves the world exactly as the systems saw it.
    /// - Panics if this phase carries a reducer for a component type the world never
    ///   registered — the reducer could otherwise never run, silently degrading to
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

        // A read-only phase declares no `&mut R`, so the lock guards nothing —
        // `assert_unlocked` only ever fires for a declared resource. Skip it (and its per-step
        // `String` allocation); `unlock_resources` below stays unconditional (`None -> None`).
        if !self.mut_resources.is_empty() {
            world.lock_resources(&self.name, &self.mut_resources);
        }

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

        // Bucket each Set/Remove by its column's `ComponentId` (an array index, no
        // compound-key hash); spawns/despawns are gathered as before. Resolving the id
        // here is the one registry lookup per proposal — the rest of the pipeline is
        // keyed by id. An unregistered type panics here, as it did at apply before.
        let mut buckets: Vec<TypeBucket> = (0..world.columns.len())
            .map(|_| TypeBucket::default())
            .collect();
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
                        type_name,
                        value,
                    } => {
                        let id = world.require_component_id_named(type_id, type_name);
                        let bucket = &mut buckets[id.index()];
                        bucket.type_name = Some(type_name);
                        bucket.changes.push((entity, ErasedChange::Set(value)));
                    }
                    ProposalKind::Remove {
                        entity,
                        type_id,
                        type_name,
                    } => {
                        let id = world.require_component_id_named(type_id, type_name);
                        let bucket = &mut buckets[id.index()];
                        bucket.type_name = Some(type_name);
                        bucket.changes.push((entity, ErasedChange::Remove));
                    }
                    ProposalKind::Spawn { bundle } => spawns.push(bundle),
                    ProposalKind::Despawn { entity } => {
                        despawns.insert(entity);
                    }
                }
            }
        }

        // Resolve each reducer to its column's `ComponentId` once per step (≤ M entries),
        // so reduce/apply index an array by id instead of hashing a `TypeId` per group.
        // A reducer for a type the world never registered is a programming error: it
        // could never run, silently degrading to the default strategy (idea-4 L4).
        let mut reducer_by_id: Vec<Option<&Arc<dyn ErasedReducer>>> =
            vec![None; world.columns.len()];
        for (type_id, (type_name, reducer)) in &self.reducers {
            match world.component_id(*type_id) {
                Some(cid) => reducer_by_id[cid.index()] = Some(reducer),
                None => panic!(
                    "phase '{}' carries a reducer for `{type_name}`, which is not registered \
                     on the world; register the component before driving the schedule",
                    self.name
                ),
            }
        }

        // Validate reducer coverage before any mutation (idea-4 L3): by now the buckets
        // know every targeted component type, so a missing reducer can panic while the
        // world is still exactly as the systems saw it — no half-applied state.
        if self.default_strategy.is_none() {
            for (index, bucket) in buckets.iter().enumerate() {
                if !bucket.changes.is_empty() && reducer_by_id[index].is_none() {
                    missing_reducer_panic(
                        &self.name,
                        bucket
                            .type_name
                            .expect("a non-empty bucket carries its type name"),
                    );
                }
            }
        }

        // Drop despawn targets that are not live (already-dead or stale ids): the
        // despawn would be a no-op, but recording it would publish phantom `despawned`
        // / per-component `removed` events — and with a recycled index the stale id
        // would read the *new occupant's* signature (idea-4 B2). Filtering up front
        // also keeps the report's despawn count honest (L2).
        despawns.retain(|entity| world.exists(*entity));

        // Despawn before grouping: a despawn's `swap_remove` shifts dense slots, so the
        // slot-keyed grouping below must see the final post-despawn layout. Record the
        // lifecycle events first (they read the pre-despawn signature), then despawn.
        for entity in &despawns {
            world.record_despawn_events(*entity);
        }
        for entity in &despawns {
            world.despawn(*entity);
        }

        // Group changes per (component, entity) without a compound-key hash. Updates
        // (entity already holds the component) route through the column's array-indexed
        // sparse slot and accumulate via an epoch-stamped scratch — bumped per bucket,
        // so its clear cost is O(touched), not O(column). The scratch itself lives on
        // the world (idea-4 P2): it is taken out for the loop, grown only to the
        // largest column actually touched, and put back — a sparse or no-op step
        // allocates nothing. The rare adds (a live entity gaining the component) have
        // no slot, so they group through a small per-bucket map sized by distinct adds.
        // slot-present ⟹ live (despawn cleared dead entities' slots), so the
        // drop-against-despawn check is only needed on the add path.
        let mut scratch = std::mem::take(&mut world.scratch);
        let mut grouped: Vec<Grouped> = Vec::new();

        for (index, bucket) in buckets.into_iter().enumerate() {
            if bucket.changes.is_empty() {
                continue;
            }
            let id = ComponentId(index as u16);
            let type_name = bucket
                .type_name
                .expect("a non-empty bucket carries its type name");
            let column = world.columns[index].as_ref();
            scratch.ensure(column.len());
            let epoch = scratch.next_epoch();
            let mut adds: HashMap<EntityId, usize> = HashMap::new();
            for (entity, change) in bucket.changes {
                match column.slot_of_erased(entity) {
                    Some(slot) => {
                        if scratch.seen[slot] == epoch {
                            grouped[scratch.group_at[slot] as usize]
                                .changes
                                .push(change);
                        } else {
                            scratch.seen[slot] = epoch;
                            scratch.group_at[slot] = grouped.len() as u32;
                            let mut changes = ErasedChanges::default();
                            changes.push(change);
                            grouped.push(Grouped {
                                id,
                                type_name,
                                entity,
                                was_update: true,
                                changes,
                            });
                        }
                    }
                    None => {
                        if !world.exists(entity) {
                            continue; // Set/Remove to a despawned or never-existent entity.
                        }
                        match adds.get(&entity) {
                            Some(&gi) => grouped[gi].changes.push(change),
                            None => {
                                adds.insert(entity, grouped.len());
                                let mut changes = ErasedChanges::default();
                                changes.push(change);
                                grouped.push(Grouped {
                                    id,
                                    type_name,
                                    entity,
                                    was_update: false,
                                    changes,
                                });
                            }
                        }
                    }
                }
            }
        }
        world.scratch = scratch;

        let groups = grouped.len();

        let resolved: Vec<(ComponentId, EntityId, bool, Option<AnyComponent>)> =
            if self.parallel_reduce {
                run_reduce_parallel(
                    grouped,
                    world,
                    &self.name,
                    &reducer_by_id,
                    self.default_strategy,
                )
            } else {
                grouped
                    .into_iter()
                    .map(|g| {
                        let current = world.raw_get_by_id(g.id, g.entity);
                        let next = dispatch_reducer(
                            g.id,
                            g.type_name,
                            g.changes,
                            current,
                            &self.name,
                            &reducer_by_id,
                            self.default_strategy,
                        );
                        (g.id, g.entity, g.was_update, next)
                    })
                    .collect()
            };

        for (id, entity, was_update, next) in resolved {
            match next {
                Some(value) => {
                    world.raw_insert_by_id(id, entity, value);
                    // `was_update` is the pre-apply presence: update ⟹ changed, add ⟹ added.
                    world.record_set_event_by_id(id, entity, was_update);
                }
                None => {
                    // Only an update can transition to absent; an add resolving to `None`
                    // never had a slot, so there is nothing to remove and no event.
                    if was_update {
                        world.raw_remove_by_id(id, entity);
                        world.record_remove_event_by_id(id, entity);
                    }
                }
            }
        }
        let spawn_count = spawns.len();
        let despawn_count = despawns.len();
        for bundle in spawns {
            world.spawn_recorded(bundle);
        }

        PhaseReport::counts(proposals, spawn_count, despawn_count, groups)
    }
}

/// A component type's collected `Set`/`Remove` changes for a step, bucketed by
/// `ComponentId`. `type_name` is stamped on first push (used only in panic messages);
/// an empty bucket is skipped before it is ever read.
#[derive(Default)]
struct TypeBucket {
    type_name: Option<&'static str>,
    changes: Vec<(EntityId, ErasedChange)>,
}

/// One reduction group: every change for a single `(component, entity)` this step, with
/// `was_update` recording whether the entity already held the component (its dense slot
/// existed — an update) or is gaining it (an add). The reducer's pre-apply presence, and
/// thus the added-vs-changed lifecycle split, follows from this flag.
struct Grouped {
    id: ComponentId,
    type_name: &'static str,
    entity: EntityId,
    was_update: bool,
    changes: ErasedChanges,
}

/// The no-reducer-no-default panic, naming the phase and the component type. Raised by
/// the pre-apply validation in [`Phase::step`]; kept as a defensive fallback in
/// [`dispatch_reducer`] for the same condition.
fn missing_reducer_panic(phase_name: &str, type_name: &str) -> ! {
    panic!(
        "phase '{phase_name}' has no reducer registered for `{type_name}` \
         and no default strategy set"
    )
}

/// Reduces one group from its accumulated `changes` and pre-fetched `current`: picks the
/// id-indexed reducer (falling back to the phase's default strategy), panicking and naming
/// `type_name` when neither exists (unreachable in practice — `Phase::step` validates
/// coverage before applying anything). Used by both the serial and parallel reduce paths.
fn dispatch_reducer(
    id: ComponentId,
    type_name: &'static str,
    changes: ErasedChanges,
    current: Option<&(dyn Any + Send + Sync)>,
    phase_name: &str,
    reducer_by_id: &[Option<&Arc<dyn ErasedReducer>>],
    default_strategy: Option<DefaultStrategy>,
) -> Option<AnyComponent> {
    match reducer_by_id[id.index()] {
        Some(reducer) => reducer.reduce(current, changes),
        None => match default_strategy {
            Some(strategy) => strategy.reduce(current, changes),
            None => missing_reducer_panic(phase_name, type_name),
        },
    }
}

/// Drains a parallel join's results: collects every `Ok` in order, keeps the first `Err`, and
/// re-raises it once all results are drained (subsequent panics are dropped — first one wins).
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

    // Take one system at a time so a panic mid-take (a declared resource missing)
    // can put back everything already taken before re-raising — a plain
    // `map(..).collect()` would drop the partially built slots during unwind and
    // lose earlier systems' resources (idea-4 B3).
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

/// Reduces `grouped` concurrently via rayon's work-stealing pool. One task per group;
/// returns the resolved values in arbitrary order (apply does not depend on order).
/// Each task reads its `current` from the shared `&World` (immutable column access).
/// Re-raises the first panic after the join.
fn run_reduce_parallel(
    grouped: Vec<Grouped>,
    world: &World,
    phase_name: &str,
    reducer_by_id: &[Option<&Arc<dyn ErasedReducer>>],
    default_strategy: Option<DefaultStrategy>,
) -> Vec<(ComponentId, EntityId, bool, Option<AnyComponent>)> {
    use rayon::prelude::*;

    type ReduceResult = (ComponentId, EntityId, bool, Option<AnyComponent>);
    let results: Vec<Result<ReduceResult, Box<dyn Any + Send>>> = grouped
        .into_par_iter()
        .map(|g| {
            catch_unwind(AssertUnwindSafe(|| {
                let current = world.raw_get_by_id(g.id, g.entity);
                let resolved = dispatch_reducer(
                    g.id,
                    g.type_name,
                    g.changes,
                    current,
                    phase_name,
                    reducer_by_id,
                    default_strategy,
                );
                (g.id, g.entity, g.was_update, resolved)
            }))
        })
        .collect();

    collect_or_resume_first_panic(results)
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
