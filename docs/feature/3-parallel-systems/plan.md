# Feature - Plan: Parallel system execution within a phase

Seven commits in order. Each commit must end green under `cargo test`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo fmt --check`. Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/).

## Step 1 — `Proposals` newtype and `System::run` migration

**Commit:** `refactor: Proposals newtype replaces Vec<Proposal> on System::run`

Introduces the `Proposals` newtype (per D12) and migrates the `System::run` return type. Each parallel task and each system body produces a `Proposals` instead of a `Vec<Proposal>`. No parallelism yet — this is a type-rename across the public boundary.

**`src/proposal.rs`** — add next to `Proposal`:

```rust
/// Unordered bag of proposals returned from a system.
///
/// Carries no contract about iteration order: two systems' proposals may interleave in any
/// order at the reducer, and reducers must be order-independent. See `Reducer` for the
/// contract. The container exposes builder-style `push` / `extend` and iteration — but no
/// indexing, sort, or order-dependent operations.
pub struct Proposals {
    items: Vec<Proposal>,
}

impl Proposals {
    pub fn new() -> Self { Self { items: Vec::new() } }
    pub fn push(&mut self, proposal: Proposal) { self.items.push(proposal); }
    pub fn extend<I: IntoIterator<Item = Proposal>>(&mut self, iter: I) {
        self.items.extend(iter);
    }
    pub fn len(&self) -> usize { self.items.len() }
    pub fn is_empty(&self) -> bool { self.items.is_empty() }
    pub fn iter(&self) -> impl Iterator<Item = &Proposal> { self.items.iter() }
}

impl Default for Proposals { fn default() -> Self { Self::new() } }

impl IntoIterator for Proposals {
    type Item = Proposal;
    type IntoIter = std::vec::IntoIter<Proposal>;
    fn into_iter(self) -> Self::IntoIter { self.items.into_iter() }
}

impl<'a> IntoIterator for &'a Proposals {
    type Item = &'a Proposal;
    type IntoIter = std::slice::Iter<'a, Proposal>;
    fn into_iter(self) -> Self::IntoIter { self.items.iter() }
}

impl FromIterator<Proposal> for Proposals {
    fn from_iter<I: IntoIterator<Item = Proposal>>(iter: I) -> Self {
        Self { items: iter.into_iter().collect() }
    }
}
```

Deliberately *no* `Index`, no `sort`, no `Deref<Target = Vec<_>>`. The type's shape is the contract.

**`src/system.rs`** — update trait and blanket impl:

```rust
pub trait System: Send + Sync {
    fn run(&self, world: &World) -> Proposals;
}

impl<F> System for F
where
    F: Fn(&World) -> Proposals + Send + Sync,
{
    fn run(&self, world: &World) -> Proposals { self(world) }
}
```

**`src/phase.rs`** — the bucketing loop currently iterates `Vec<Proposal>`; switch the inner iteration to `Proposals` (via `IntoIterator`). Same loop body works because `for proposal in proposals { ... }` is unchanged once the type is iterable.

**`src/lib.rs`** — add `pub use crate::proposal::Proposals;` at the crate root and to `prelude`.

**Test migration.** Every system in `tests/it-conway-game-of-life.rs`, `tests/it-named-phases.rs` (if present), `tests/it-mutable-resources.rs`, and any other existing integration test that builds a `Vec<Proposal>`:
- `Vec::new()` → `Proposals::new()`.
- `vec![Proposal::set(...), Proposal::remove(...)]` → either `Proposals::new()` + `push` calls, or `[Proposal::set(...), Proposal::remove(...)].into_iter().collect::<Proposals>()`.
- Function signature: `|w: &World| -> Vec<Proposal>` → `|w: &World| -> Proposals`.

Doctests that demonstrate building a system also migrate.

**Verification:**
- `cargo test` — all migrated tests pass.
- `cargo clippy` — clean. The new `Proposals` type is fully used (via `System::run`), so no dead-code allowances needed.
- `cargo doc` — `Proposals` and the updated `System::run` signature need rustdoc; rely on the doc block above for `Proposals` and a one-line update on `System::run`.

---

## Step 2 — `Changes<C>` newtype and `Reducer::reduce` migration

**Commit:** `refactor: Changes<C> newtype replaces Vec<ComponentChange<C>> on Reducer`

Mirrors step 1 on the reducer side. Drops the misleading "given in system order" line from the existing `Reducer::reduce` doc and replaces it with the order-independence contract.

**`src/component.rs`** — add next to `ComponentChange`:

```rust
/// Unordered bag of component changes passed to a `Reducer`.
///
/// The framework makes no ordering guarantees about its iteration — reducers must be
/// order-independent (commutative). Two systems each proposing a write to the same
/// `(component, entity)` pair may be observed in either order.
pub struct Changes<C: Component> {
    items: Vec<ComponentChange<C>>,
}

impl<C: Component> Changes<C> {
    pub fn new() -> Self { Self { items: Vec::new() } }
    pub fn push(&mut self, change: ComponentChange<C>) { self.items.push(change); }
    pub fn extend<I: IntoIterator<Item = ComponentChange<C>>>(&mut self, iter: I) {
        self.items.extend(iter);
    }
    pub fn len(&self) -> usize { self.items.len() }
    pub fn is_empty(&self) -> bool { self.items.is_empty() }
    pub fn iter(&self) -> impl Iterator<Item = &ComponentChange<C>> { self.items.iter() }
}

impl<C: Component> Default for Changes<C> { fn default() -> Self { Self::new() } }

// IntoIterator / IntoIterator (ref) / FromIterator — same shape as Proposals.
```

**`src/reducer.rs`** — update trait, blanket impl, and doc:

```rust
pub trait Reducer<C: Component>: Send + Sync + 'static {
    /// Collapses `changes` against the `current` value.
    ///
    /// `changes` carries the proposed updates for this `(component, entity)` pair within
    /// the phase. The framework makes **no** ordering guarantees about iteration order —
    /// reducers must be order-independent (commutative). Returns the next value, or
    /// `None` to leave the component absent.
    fn reduce(&self, current: Option<&C>, changes: Changes<C>) -> Option<C>;
}

impl<C, F> Reducer<C> for F
where
    C: Component,
    F: Fn(Option<&C>, Changes<C>) -> Option<C> + Send + Sync + 'static,
{
    fn reduce(&self, current: Option<&C>, changes: Changes<C>) -> Option<C> {
        self(current, changes)
    }
}
```

**`src/erased.rs`** — `ErasedReducer`'s typed dispatch (the spot that downcasts each `ErasedChange` and assembles a `Vec<ComponentChange<C>>`) wraps the assembled vec into `Changes<C>` before calling the typed reducer. One-line change inside the existing dispatch helper.

**`src/lib.rs`** — `pub use crate::component::Changes;` at crate root and in `prelude`.

**Test migration.** Every reducer in the existing test suite (`last_write_wins`, any `sum`/`max` helpers, any per-test custom reducer) moves from `(Option<&C>, Vec<ComponentChange<C>>) -> Option<C>` to `(Option<&C>, Changes<C>) -> Option<C>`. The internal body usually iterates via `for change in changes { ... }`, which works unchanged.

**Verification:**
- `cargo test` — all reducer-using tests pass.
- `cargo clippy` — clean.
- `cargo doc` — `Changes` and the updated `Reducer::reduce` need docstrings (see code above).

---

## Step 3 — `ErasedMutSystem` reshape for Path X

**Commit:** `refactor: split ErasedMutSystem into take/run_taken/put_back`

Reshapes the sealed trait so mut systems can be driven by the upcoming parallel executor: take resources up front, run with `&World` + the taken slot, put resources back. Phase::step still runs mut systems serially in this commit — the new methods are wired in but the order of operations is unchanged from feature 4's behavior. All existing mut-resource tests continue to pass.

**`src/erased.rs`** — replace the existing `ErasedMutSystem::run` with three methods:

```rust
pub trait ErasedMutSystem: sealed::Sealed + Send + Sync {
    /// Removes this system's declared resources from `world` and returns them in an
    /// opaque owned bag. Panics if any declared resource is absent (feature 4 D15).
    fn take_resources(&self, world: &mut World) -> Box<dyn Any + Send>;

    /// Runs the user's closure with `&World` and the unpacked `&mut R` references from
    /// `taken`. Caller is responsible for `catch_unwind` and for `put_back` afterward.
    fn run_taken(&self, world: &World, taken: &mut dyn Any, phase_name: &str) -> Proposals;

    /// Returns the resources from the bag to `world`. Always called — including on
    /// panic during `run_taken` — to preserve the D16 consistency invariant.
    fn put_back(&self, world: &mut World, taken: Box<dyn Any + Send>);

    fn resource_type_ids(&self) -> &'static [TypeId];
}
```

**`ErasedMutN<R1..Rn, F>` impls** — each arity's bag is a tuple of resources, kept inside a `Box<dyn Any + Send>`. For arity 1:

```rust
impl<R1, F> ErasedMutSystem for ErasedMut1<R1, F>
where
    R1: Resource,
    F: Fn(&World, &mut R1) -> Proposals + Send + Sync + 'static,
{
    fn take_resources(&self, world: &mut World) -> Box<dyn Any + Send> {
        let r1 = world.take_resource::<R1>()
            .unwrap_or_else(|| missing_resource_panic::<R1>());
        Box::new((r1,))
    }

    fn run_taken(&self, world: &World, taken: &mut dyn Any, _phase_name: &str) -> Proposals {
        let slot = taken.downcast_mut::<(R1,)>().expect("Path-X slot type mismatch");
        (self.system)(world, &mut slot.0)
    }

    fn put_back(&self, world: &mut World, taken: Box<dyn Any + Send>) {
        let (r1,) = *taken.downcast::<(R1,)>().expect("Path-X slot type mismatch");
        world.insert_resource(r1);
    }

    fn resource_type_ids(&self) -> &'static [TypeId] {
        // Existing static slice from feature 4 — unchanged.
        ...
    }
}
```

`ErasedMut2`/`3`/`4` follow the same pattern with `(R1, R2)`, `(R1, R2, R3)`, `(R1, R2, R3, R4)` slot types.

`missing_resource_panic::<R>()` is a small helper that produces the existing D15 panic message — pulled out so the three arities share one site.

**`src/phase.rs`** — update the mut-system call site in `Phase::step` (still serial) to use the three-method dance:

```rust
PhaseEntry::Mut(sys) => {
    let mut slot = sys.take_resources(world);
    let result = catch_unwind(AssertUnwindSafe(|| {
        sys.run_taken(&*world, slot.as_mut(), &self.name)
    }));
    sys.put_back(world, slot);  // unconditional
    match result {
        Ok(proposals) => batches.push(proposals),
        Err(payload) => resume_unwind(payload),
    }
}
```

Notes:
- The `&*world` reborrow gives `&World` for the duration of the closure; after the closure returns, `world: &mut World` is usable again for `put_back`.
- `put_back` runs **before** `resume_unwind` so the consistency invariant holds.
- The catch_unwind that previously lived inside `ErasedMutN::run` is now hoisted into Phase::step — this is the same shape the parallel executor in step 5 will use, just spelled out serially for now.

**Verification:**
- `cargo test` — all 14 existing mutable-resource tests pass unchanged. The behavioral contract (D15 missing-resource panic, D16 consistency on unwind) is preserved through the new method split.
- `cargo clippy` — clean.
- `cargo doc` — sealed trait so the new methods don't need public rustdoc; one-line `///` summaries are enough.

---

## Step 4 — Parallel executor + Phase opt-in switches

**Commit:** `feat: parallel executor and Phase::parallel / parallel_reduce builders`

Adds two pub(crate) helpers and the two `Phase` opt-in flags. The helpers are not yet called by `Phase::step` (wired up in step 5). New flags compile and the builders are callable — they have no runtime effect until step 5.

**`src/phase.rs`** — `Phase` grows two fields and two builders:

```rust
pub struct Phase {
    name: String,
    entries: Vec<PhaseEntry>,
    mut_resources: HashSet<TypeId>,
    reducers: HashMap<TypeId, Box<dyn ErasedReducer>>,
    default_strategy: Option<Box<dyn ErasedDefaultStrategy>>,
    parallel: bool,
    parallel_reduce: bool,
}

impl Phase {
    #[must_use]
    pub fn parallel(mut self) -> Self {
        self.parallel = true;
        self
    }

    #[must_use]
    pub fn parallel_reduce(mut self) -> Self {
        self.parallel_reduce = true;
        self
    }
}
```

Both builders are idempotent — calling `.parallel()` twice produces the same effect as once (covered by D11 test 7).

**`src/phase.rs`** — add two pub(crate) free helpers (or in a new submodule; inline is simpler given coupling):

```rust
/// Runs `entries` concurrently via `std::thread::scope`. Mut entries' resources are taken
/// before fan-out and put back after join — even on panic. Returns per-entry `Proposals`
/// in registration order. Re-raises the first panic after every put_back has run.
#[allow(dead_code)] // wired up in step 5
pub(crate) fn run_systems_parallel(
    entries: &[PhaseEntry],
    world: &mut World,
    phase_name: &str,
) -> Vec<Proposals> {
    // 1. Take all mut resources into per-entry slots.
    let mut slots: Vec<Option<Box<dyn Any + Send>>> = entries
        .iter()
        .map(|entry| match entry {
            PhaseEntry::Mut(sys) => Some(sys.take_resources(world)),
            PhaseEntry::Read(_) => None,
        })
        .collect();

    let phase_name_ref: &str = phase_name;
    let world_ref: &World = &*world;

    // 2. Fan out.
    let mut results: Vec<Result<Proposals, Box<dyn Any + Send>>> =
        Vec::with_capacity(entries.len());
    std::thread::scope(|s| {
        let handles: Vec<_> = entries
            .iter()
            .zip(slots.iter_mut())
            .map(|(entry, slot)| {
                s.spawn(move || -> Result<Proposals, Box<dyn Any + Send>> {
                    catch_unwind(AssertUnwindSafe(|| match entry {
                        PhaseEntry::Read(sys) => sys.run(world_ref),
                        PhaseEntry::Mut(sys) => {
                            let bag = slot.as_mut().expect("mut entry has slot");
                            sys.run_taken(world_ref, bag.as_mut(), phase_name_ref)
                        }
                    }))
                })
            })
            .collect();
        for handle in handles {
            results.push(handle.join().unwrap_or_else(Err));
        }
    });

    // 3. Put mut resources back — unconditional.
    for (entry, slot) in entries.iter().zip(slots.into_iter()) {
        if let (PhaseEntry::Mut(sys), Some(bag)) = (entry, slot) {
            sys.put_back(world, bag);
        }
    }

    // 4. Collect or re-raise first panic.
    let mut proposals_out = Vec::with_capacity(results.len());
    let mut first_err: Option<Box<dyn Any + Send>> = None;
    for r in results {
        match r {
            Ok(p) => proposals_out.push(p),
            Err(e) if first_err.is_none() => first_err = Some(e),
            Err(_) => {}
        }
    }
    if let Some(err) = first_err {
        resume_unwind(err);
    }
    proposals_out
}

/// Reduces `groups` concurrently via `std::thread::scope`. Each group is one task. Returns
/// the resolved values in arbitrary order — apply doesn't depend on order.
#[allow(dead_code)] // wired up in step 5
pub(crate) fn run_reduce_parallel(
    groups: Vec<((TypeId, EntityId), Vec<ErasedChange>)>,
    world: &World,
    reducers: &HashMap<TypeId, Box<dyn ErasedReducer>>,
    default_strategy: Option<&dyn ErasedDefaultStrategy>,
) -> Vec<(TypeId, EntityId, Option<AnyComponent>)> {
    let mut results: Vec<Result<(TypeId, EntityId, Option<AnyComponent>), Box<dyn Any + Send>>> =
        Vec::with_capacity(groups.len());

    std::thread::scope(|s| {
        let handles: Vec<_> = groups
            .into_iter()
            .map(|((type_id, entity), changes)| {
                s.spawn(move || -> Result<_, Box<dyn Any + Send>> {
                    catch_unwind(AssertUnwindSafe(|| {
                        let resolved = dispatch_reducer(
                            type_id, entity, changes, world, reducers, default_strategy,
                        );
                        (type_id, entity, resolved)
                    }))
                })
            })
            .collect();
        for handle in handles {
            results.push(handle.join().unwrap_or_else(Err));
        }
    });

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
```

`dispatch_reducer` is a small private helper that wraps the existing logic from `Phase::step`'s reduce loop body — extracted so both the serial path (step 5) and the parallel path call into the same function.

Notes:
- `#[allow(dead_code)]` annotations on both helpers carry a `// wired up in step 5` comment; remove them in step 5 once `Phase::step` calls them.
- The `world_ref: &World = &*world;` reborrow inside `run_systems_parallel` is the same pattern used by step 3's serial path — `World: Sync`, so sharing `&World` across spawn tasks is sound.
- Both helpers swallow second-and-later panics. This matches Rust's panic-while-panicking handling: the first panic propagates, additional ones are dropped. Tests don't assert on which panic propagates first when multiple tasks panic.

**Verification:**
- `cargo test` — existing suite unchanged (helpers are not called yet).
- `cargo clippy` — clean given the `#[allow(dead_code)]` annotations.
- `cargo doc` — the builders need user-facing rustdoc; the helpers are `pub(crate)` and don't need full coverage (step 7 expands the builder docs).

---

## Step 5 — `Phase::step` branching

**Commit:** `feat: Phase::step branches on parallel and parallel_reduce flags`

Wires the two helpers from step 4 into `Phase::step`. Four valid combinations (neither / systems only / reduce only / both); serial paths unchanged.

**`src/phase.rs`** — `Phase::step` shape after this commit (omitting unchanged lock/apply/spawn code):

```rust
pub fn step(&self, world: &mut World) {
    // Existing: lock setup, entity bookkeeping (unchanged from feature 4).
    if !self.mut_resources.is_empty() {
        world.lock_resources(&self.name, &self.mut_resources);
    }
    // RAII or explicit unlock as today.

    // --- Systems branch ---
    let batches: Vec<Proposals> = if self.parallel {
        run_systems_parallel(&self.entries, world, &self.name)
    } else {
        run_systems_serial(&self.entries, world, &self.name)
    };

    // Existing: bucket proposals by (TypeId, EntityId), collect despawns and spawns.
    let mut by_component: HashMap<(TypeId, EntityId), Vec<ErasedChange>> = HashMap::new();
    /* ... existing bucketing code ... */

    // Existing: despawns processed before reduce (unchanged).
    for entity in despawns { world.despawn(entity); }
    let by_component: HashMap<_, _> = by_component
        .into_iter()
        .filter(|((_, e), _)| world.exists(*e))
        .collect();

    // --- Reduce branch ---
    let resolved: Vec<_> = if self.parallel_reduce {
        run_reduce_parallel(
            by_component.into_iter().collect(),
            world,
            &self.reducers,
            self.default_strategy.as_deref(),
        )
    } else {
        by_component.into_iter()
            .map(|((type_id, entity), changes)| {
                let resolved = dispatch_reducer(
                    type_id, entity, changes, world,
                    &self.reducers, self.default_strategy.as_deref(),
                );
                (type_id, entity, resolved)
            })
            .collect()
    };

    // Existing: apply resolved, then spawns. Lock released last.
    /* ... unchanged ... */

    world.unlock_resources();
}
```

`run_systems_serial` is the existing serial body extracted into a small helper for symmetry with `run_systems_parallel` (cleaner to keep both branches as named helpers than to inline the serial path). The body is the step-3 mut-system dance for `PhaseEntry::Mut` and `sys.run(world)` for `PhaseEntry::Read`.

Remove the `#[allow(dead_code)]` from the two helpers in step 4 — they now have callers.

**Lock release on panic.** The serial path already releases the lock on unwind via the feature-4 pattern (likely a guard or explicit catch_unwind block in Phase::step). The parallel branches inherit that — `run_systems_parallel` resumes the first panic *after* its put_back loop runs, so when control returns to Phase::step's outer unwind handler, the lock-release path executes exactly as it does in serial mode. No new infrastructure required.

**Verification:**
- `cargo test` — existing suite still green; the parallel branches compile but aren't yet exercised by any test (covered by step 6).
- `cargo clippy` — clean. Note: the `#[allow(dead_code)]` removal in step 4's helpers; lint must pass without it.
- `cargo doc` — `Phase::step`'s doc gets one extra sentence pointing at parallel mode (full doc pass in step 7).

---

## Step 6 — Integration tests

**Commit:** `test: contract suite for parallel system execution`

Eight tests in a new file. Each test ends green; the existing suite continues to pass unchanged (serial code path is the default).

**File:** `tests/it-parallel-systems.rs`.

Common helpers at the top — small POD components and resources reused across tests:

```rust
#[derive(Debug, PartialEq, Clone, Copy)]
struct Counter(u32);
#[derive(Debug, PartialEq, Clone, Copy)]
struct Sum(i32);

fn sum_reducer(current: Option<&Sum>, changes: Changes<Sum>) -> Option<Sum> {
    let base = current.copied().unwrap_or(Sum(0)).0;
    Some(Sum(changes.into_iter().fold(base, |acc, ch| match ch {
        ComponentChange::Set(s) => acc + s.0,
        ComponentChange::Remove => acc,
    })))
}
```

### Test 1 — Cross-mode equivalence (systems-only parallel)

Build a schedule with 4 read-only systems each setting different components on disjoint entities, run it serially, then with `.parallel()`, assert end states match.

### Test 2 — Parallel with mut system (Path X)

A phase with one mut system (`&mut Counter` that increments) and three read-only systems, `.parallel()` enabled. Run a fixed number of ticks; assert the counter advanced exactly N times and the read-only systems' contributions are reflected (Path X ran them concurrently with the mut system, not serially before/after).

### Test 3 — Parallel with locked resource

A phase has a mut system on `Counter` and a read-only system that calls `world.resource::<Counter>()`. `.parallel()` enabled. Assert that `Phase::step` panics with the feature-4 D14 message (read of mutably-borrowed resource), and that on the next step the lock is released and a non-conflicting schedule works. (Same contract as the serial-mode test 14 from feature 4; this test confirms parallel mode doesn't bypass the lock.)

### Test 4 — Order-independent reducer equivalence

Three read-only systems all proposing `Set(Sum(+1))` to the same `(Sum, entity)` pair, with `sum_reducer` registered. Run once serial, once parallel; assert both produce `Sum(initial + 3)`. Then run the parallel mode 50 times and assert every run produces the same result — stable end-state under order-independent reducer.

### Test 5 — Path-X panic safety

A phase with two mut systems on different resources (`Counter` and `Sum`); the second one panics intentionally. `.parallel()` enabled. Use `catch_unwind(AssertUnwindSafe(|| schedule.step(&mut world)))`:

```rust
let result = catch_unwind(AssertUnwindSafe(|| schedule.step(&mut world)));
assert!(result.is_err(), "panic should propagate");

// D16 + Path-X consistency: BOTH resources are present in the world.
assert!(world.resource::<Counter>().is_some());
assert!(world.resource::<Sum>().is_some());

// Lock released: a non-conflicting step works.
let next = Schedule::new().with_phase(Phase::new("next").with_mut_system(
    |_w: &World, c: &mut Counter| { c.0 += 1; Proposals::new() }
));
next.step(&mut world);  // does not panic
```

### Test 6 — `Phase::parallel()` is idempotent

```rust
let a = Phase::new("p").with_system(noop_system).parallel();
let b = Phase::new("p").with_system(noop_system).parallel().parallel();
// Same behavior — run both, assert end state matches and no extra effect.
```

### Test 7 — `parallel_reduce` equivalence + combined mode

Schedule with several systems all writing to the same `(Sum, entity)` pair under `sum_reducer`. Run in four modes: neither, `.parallel()`, `.parallel_reduce()`, both. Assert all four produce the same end state.

### Test 8 — `Phase::parallel_reduce()` is idempotent

Mirrors test 6 with `.parallel_reduce()`.

**Verification:** all 8 tests pass; full test suite (existing + new) green.

---

## Step 7 — Doc pass

**Commit:** `doc: parallel-mode API surface and consistency invariant`

Make rustdoc clean and self-explanatory for the new public surface. Targets:

**`Phase::parallel`** — full multi-paragraph doc:
- Opt-in nature; default is serial.
- Path-X semantics: all systems in the phase — mut and read — run concurrently. No order between systems is guaranteed (Constraint 2 from research).
- Pointer to the order-independence requirement on `Reducer`.
- Composes with `parallel_reduce`.
- Idempotent.

**`Phase::parallel_reduce`** — full doc:
- Opt-in nature.
- What it parallelizes: the `(TypeId, EntityId)` group → reducer call fan-out.
- Cost cliff (D7): fast on heavy/uneven reducer workloads; can regress on small worlds with cheap reducers. One sentence, no benchmark prose.
- Orthogonality with `parallel()`.
- Idempotent.

**`Phase::step`** — extend the existing `# Consistency` section:

> Under `.parallel()`, the per-system mut resources are taken out of the world before the
> fan-out and put back after join — including on panic. The phase-scope lock is released on
> exit (including unwind). The first panic from a parallel task is re-raised only after every
> put-back has run; subsequent panics are dropped. Under `.parallel_reduce()` the same
> first-panic-wins semantics apply to the reduce fan-out, with no additional cleanup needed
> (groups don't hold resources).

**`Proposals`** — already documented in step 1; review and polish.

**`Changes<C>`** — already documented in step 2; review and polish.

**`run_systems_parallel`, `run_reduce_parallel`, `dispatch_reducer`** — all pub(crate); short `///` summaries are enough, but add a sentence on each describing the put-back / panic-safety invariant they uphold.

**Verification:** `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` is clean.

---

## Cross-cutting verification (every step)

After each commit:

```bash
cargo fmt --check && \
cargo clippy --all-targets -- -D warnings && \
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps && \
cargo test
```

If any step fails any gate, fix in place before committing. The plan is intentionally linear: do not skip ahead. The two newtype migrations (steps 1, 2) and the `ErasedMutSystem` reshape (step 3) all land before the parallel executor (step 4) so the executor builds on the renamed types and the new mut-system shape directly.

## Out of scope (reaffirmed)

- Within-system entity-level parallelism. Users can DIY today via `world.query().with::<C>().into_iter().collect::<Vec<_>>()` plus their own `std::thread::scope` or rayon; D2 of `research.md` lays out the recipe. A built-in `Query::par_iter` adapter is a follow-on feature.
- Swapping the executor to `rayon`. The migration cost estimate is documented in `research.md` D1. The swap triggers are spelled out there.
- WASM target. Not a supported target for this framework; no cfg-gates added (`research.md` D8).
- `Schedule`-level parallelism switch. Per-phase opt-in only (`research.md` D6).
- Automatic Mutex elision on resources. Made moot by feature 4 (`research.md` D9).
