# Feature - Plan: Mutable resource access from designated systems

Six commits in order. Each commit must end green under `cargo test`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo fmt --check`. Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/).

## Step 1 — World accessors + lock plumbing

**Commit:** `feat: world resource_mut and phase-scope resource lock plumbing`

Pure additions and one widened internal field. No caller for the new lock yet, so existing tests behave identically.

**`src/resource.rs`** — add two crate-private accessors to `Resources`:

```rust
pub(crate) fn get_mut<R: Resource>(&mut self) -> Option<&mut R> {
    self.by_type.get_mut(&TypeId::of::<R>())?.downcast_mut::<R>()
}

pub(crate) fn remove<R: Resource>(&mut self) -> Option<R> {
    self.by_type
        .remove(&TypeId::of::<R>())
        .map(|boxed| *boxed.downcast::<R>().unwrap())
}
```

**`src/world.rs`** — three new things plus a lock check at the top of `resource` / `resource_mut`:

```rust
pub(crate) struct LockedResources {
    pub(crate) phase_name: String,
    pub(crate) type_ids: HashSet<TypeId>,
}

#[derive(Default)]
pub struct World {
    resources: Resources,
    next_id: u64,
    entities: HashSet<EntityId>,
    columns: HashMap<TypeId, HashMap<EntityId, AnyComponent>>,
    pub(crate) locked: Option<LockedResources>,
}

impl World {
    pub fn resource<R: Resource>(&self) -> Option<&R> {
        self.assert_unlocked::<R>();
        self.resources.get::<R>()
    }

    pub fn resource_mut<R: Resource>(&mut self) -> Option<&mut R> {
        self.assert_unlocked::<R>();
        self.resources.get_mut::<R>()
    }

    pub(crate) fn take_resource<R: Resource>(&mut self) -> Option<R> {
        self.resources.remove::<R>()
    }

    pub(crate) fn lock_resources(&mut self, phase_name: &str, type_ids: &HashSet<TypeId>) {
        self.locked = Some(LockedResources {
            phase_name: phase_name.to_string(),
            type_ids: type_ids.clone(),
        });
    }

    pub(crate) fn unlock_resources(&mut self) {
        self.locked = None;
    }

    fn assert_unlocked<R: Resource>(&self) {
        if let Some(lock) = &self.locked
            && lock.type_ids.contains(&TypeId::of::<R>())
        {
            panic!(
                "resource '{}' is mutably borrowed by phase '{}'; \
                 access via the system's &mut R parameter, \
                 or move the reader to a different phase",
                std::any::type_name::<R>(),
                lock.phase_name,
            );
        }
    }
}
```

Notes:
- `take_resource` does **not** check the lock — the wrapper that calls it is the legitimate writer.
- `lock_resources` clones the `HashSet<TypeId>` (one tiny allocation per phase per tick). Acceptable per D14.
- `assert_unlocked` is a private helper; not exposed.

**Doc updates in this commit:** the docstrings on `World::resource` / `World::resource_mut` gain the lock panic note (see Step 6 for exact wording — but it's fine to land them now, just make sure the rustdoc compiles).

**Verification:**
- `cargo test` — existing tests pass (no caller sets a lock; new accessors compile but are unused outside the crate for `take_resource` etc.).
- `cargo clippy` — clean. `lock_resources`/`unlock_resources`/`take_resource` are `pub(crate)` so the "unused" lint doesn't fire even though no other code in this commit calls them.
- `cargo doc` — `World::resource_mut` (public) needs a docstring; `LockedResources` and crate-private fns don't (they're pub(crate)).

---

## Step 2 — Erasure machinery for mutable systems

**Commit:** `feat: type-erased mutable system wrappers and IntoErasedMutSystem`

Adds the four-arity erasure scaffolding and the public marker-typed trait. No `Phase` change yet — the trait is importable and the wrappers compile; nothing yet calls them.

**`src/erased.rs`** — add:

```rust
use crate::proposal::Proposal;
use crate::resource::Resource;
use crate::world::World;
use std::any::TypeId;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

pub(crate) trait ErasedMutSystem: Send + Sync {
    fn run(&self, world: &mut World, phase_name: &str) -> Vec<Proposal>;
    fn resource_type_ids(&self) -> &'static [TypeId];
}

pub(crate) struct ErasedMut1<R1, F> {
    system: F,
    _markers: PhantomData<fn() -> R1>,
}

impl<R1, F> ErasedMut1<R1, F> {
    pub(crate) fn new(system: F) -> Self {
        Self { system, _markers: PhantomData }
    }
}

impl<R1, F> ErasedMutSystem for ErasedMut1<R1, F>
where
    R1: Resource,
    F: Fn(&World, &mut R1) -> Vec<Proposal> + Send + Sync + 'static,
{
    fn run(&self, world: &mut World, phase_name: &str) -> Vec<Proposal> {
        let mut slot1: Option<R1> = None;
        let result = catch_unwind(AssertUnwindSafe(|| {
            slot1 = Some(take_or_panic::<R1>(world, phase_name));
            let world: &World = &*world;
            let r1 = slot1.as_mut().unwrap();
            (self.system)(world, r1)
        }));
        if let Some(r) = slot1.take() {
            world.insert_resource(r);
        }
        match result {
            Ok(proposals) => proposals,
            Err(payload) => resume_unwind(payload),
        }
    }

    fn resource_type_ids(&self) -> &'static [TypeId] {
        // const slice; built once via Box::leak in `IntoErasedMutSystem::into_erased`,
        // OR computed via a const fn helper — see implementation note below.
        Self::TYPE_IDS
    }
}

impl<R1: Resource, F> ErasedMut1<R1, F> {
    const TYPE_IDS: &'static [TypeId] = &[TypeId::of::<R1>()];
}
```

Wait — `TypeId::of` is not yet `const` on stable for non-`'static` checks; we need to verify. As of Rust 1.78, `TypeId::of::<T>` is `const` when `T: 'static`. `R1: Resource` already requires `'static` via the `Any` supertrait, so this works. Same for the 2-/3-/4-arity wrappers.

If `const` `TypeId::of` proves problematic at the chosen toolchain, fall back to `&'static [TypeId]` returned from a `static OnceLock<...>` initialized lazily — adds two lines but no behavior change.

`ErasedMut2`, `ErasedMut3`, `ErasedMut4` follow the same pattern with more slots and more take calls inside the closure:

```rust
pub(crate) struct ErasedMut2<R1, R2, F> { system: F, _markers: PhantomData<fn() -> (R1, R2)> }

impl<R1, R2, F> ErasedMutSystem for ErasedMut2<R1, R2, F>
where
    R1: Resource, R2: Resource,
    F: Fn(&World, &mut R1, &mut R2) -> Vec<Proposal> + Send + Sync + 'static,
{
    fn run(&self, world: &mut World, phase_name: &str) -> Vec<Proposal> {
        let mut s1: Option<R1> = None;
        let mut s2: Option<R2> = None;
        let result = catch_unwind(AssertUnwindSafe(|| {
            s1 = Some(take_or_panic::<R1>(world, phase_name));
            s2 = Some(take_or_panic::<R2>(world, phase_name));
            let world: &World = &*world;
            let r1 = s1.as_mut().unwrap();
            let r2 = s2.as_mut().unwrap();
            (self.system)(world, r1, r2)
        }));
        if let Some(r) = s1.take() { world.insert_resource(r); }
        if let Some(r) = s2.take() { world.insert_resource(r); }
        match result {
            Ok(p) => p,
            Err(e) => resume_unwind(e),
        }
    }
    fn resource_type_ids(&self) -> &'static [TypeId] { Self::TYPE_IDS }
}

impl<R1: Resource, R2: Resource, F> ErasedMut2<R1, R2, F> {
    const TYPE_IDS: &'static [TypeId] = &[TypeId::of::<R1>(), TypeId::of::<R2>()];
}
```

And likewise for 3- and 4-arity. Shared helper:

```rust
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
```

**Public trait:**

```rust
pub trait IntoErasedMutSystem<Marker> {
    fn into_erased(self) -> std::sync::Arc<dyn ErasedMutSystem>;
}

impl<R1, F> IntoErasedMutSystem<(R1,)> for F
where
    R1: Resource,
    F: Fn(&World, &mut R1) -> Vec<Proposal> + Send + Sync + 'static,
{
    fn into_erased(self) -> std::sync::Arc<dyn ErasedMutSystem> {
        std::sync::Arc::new(ErasedMut1::<R1, F>::new(self))
    }
}

impl<R1, R2, F> IntoErasedMutSystem<(R1, R2)> for F
where
    R1: Resource, R2: Resource,
    F: Fn(&World, &mut R1, &mut R2) -> Vec<Proposal> + Send + Sync + 'static,
{
    fn into_erased(self) -> std::sync::Arc<dyn ErasedMutSystem> {
        std::sync::Arc::new(ErasedMut2::<R1, R2, F>::new(self))
    }
}

// ... (R1, R2, R3), (R1, R2, R3, R4)
```

**Re-export from `src/lib.rs`:** `pub use crate::erased::IntoErasedMutSystem;` — but actually defer the prelude re-export to Step 4 so the crate-root export changes land cleanly. For this commit, the trait can stay un-re-exported (it's the only public item, and nothing else uses it yet). Alternative: add the crate-root re-export now and defer only the prelude line.

> **Decision: add the `pub use` at the crate root in Step 2.** Step 4 only does the prelude line. Cleaner commit-by-commit dependency.

**`ErasedMutSystem`, `ErasedMut1..4`, `take_or_panic`** are all `pub(crate)`. `IntoErasedMutSystem` is the only new public item.

**Borrow-checker note for the closures:** inside `catch_unwind(AssertUnwindSafe(|| { ... }))`, the closure captures `world` by `&mut` reference (for the `take_resource` calls), reborrows it as `&World` after the takes complete, and accesses the slot `Option<Rᵢ>` by `&mut`. NLL handles the take-then-reborrow ordering because each `take_resource` call's mutable borrow ends when the assignment finishes; the `&*world` reborrow is then valid since `world` isn't otherwise borrowed inside the closure at that point.

**Verification:**
- `cargo test` — existing suite still green (the new types compile but have no callers).
- `cargo clippy` — clean. `dead_code` lint won't fire on `pub(crate)` items in a library crate, but if it does, the `IntoErasedMutSystem` public trait constructs them, so they're transitively used through the impls.
- `cargo doc` — `IntoErasedMutSystem` needs a docstring; the four blanket impls don't.

---

## Step 3 — Phase storage + builder + lock dance + panic safety

**Commit:** `feat: phase with_mut_system builder with lock and panic-safe restoration`

Migrates `Phase`'s storage and wires the lock dance into `Phase::step`. This is the largest commit; everything from earlier steps comes together.

**`src/phase.rs`** — storage change:

```rust
use crate::erased::{ErasedMutSystem, /* existing items */};

pub(crate) enum PhaseEntry {
    Read(Arc<dyn System>),
    Mut(Arc<dyn ErasedMutSystem>),
}

#[derive(Clone)]
pub struct Phase {
    name: String,
    entries: Vec<PhaseEntry>,
    mut_resources: HashSet<TypeId>,
    reducers: HashMap<TypeId, Arc<dyn ErasedReducer>>,
    default_strategy: Option<DefaultStrategy>,
}
```

`PhaseEntry` derives `Clone` automatically via the `Arc` fields — both variants hold `Arc`s, so `Clone` for the enum is just `Arc::clone` per variant. If the derive isn't possible (it should be), implement it by hand.

**Updated `Phase::new` / `Phase::with_system` / `Phase::with_reducer` / `Phase::with_default_strategy`** — same surface, route `with_system` into `entries.push(PhaseEntry::Read(Arc::new(system)))`.

**New `Phase::with_mut_system`:**

```rust
/// Registers a mutable system that receives `&mut R` for one (or more) declared
/// resource types. ...
///
/// # Panics
/// Panics if any of the system's declared `&mut R` types overlap with a previously
/// registered mutable system on this phase. (See D4: each resource may be mutated
/// by at most one system per phase.)
#[must_use]
pub fn with_mut_system<S, M>(mut self, system: S) -> Self
where
    S: IntoErasedMutSystem<M>,
{
    let erased = system.into_erased();
    for id in erased.resource_type_ids() {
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
```

Note the all-or-nothing concern (research D4 / open question): the loop inserts into `mut_resources` as it goes. If the system declares `[R1, R2]` and `R2` collides, `R1` was already inserted. Because `with_mut_system` consumes `self` and panics on collision, the partially-mutated `Phase` is discarded by the builder pattern — no caller can observe it. This is fine in practice. Document with a one-line comment.

**Updated `Phase::step`:**

```rust
pub fn step(&self, world: &mut World) {
    if self.entries.is_empty() {
        return;
    }

    world.lock_resources(&self.name, &self.mut_resources);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut batches: Vec<Vec<Proposal>> = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            match entry {
                PhaseEntry::Read(system) => batches.push(system.run(world)),
                PhaseEntry::Mut(wrapper) => batches.push(wrapper.run(world, &self.name)),
            }
        }
        batches
    }));

    world.unlock_resources();

    let batches = match result {
        Ok(b) => b,
        Err(payload) => std::panic::resume_unwind(payload),
    };

    // (existing reduce/apply logic, unchanged — operating on `batches`)
    let mut by_component: HashMap<(TypeId, EntityId), Vec<ErasedChange>> = HashMap::new();
    let mut spawns: Vec<ComponentBundle> = Vec::new();
    let mut despawns: HashSet<EntityId> = HashSet::new();
    for batch in batches {
        for Proposal(kind) in batch {
            // ... (unchanged from current impl)
        }
    }
    // ... (rest of reduce/apply unchanged)
}
```

**Borrow-checker note:** the closure inside `catch_unwind` needs `&mut world` (for `Mut` entries) and `&self.entries` / `&self.name` simultaneously. `world` is captured by `&mut` (via the surrounding `&mut world` argument); `self` is captured by `&`. No conflict.

**Subtle pitfall:** the `PhaseEntry::Read` arm passes `world` (which has type `&mut World` in this scope) to `system.run`, whose signature is `fn run(&self, world: &World) -> Vec<Proposal>`. Coercion `&mut World → &World` works via reborrow.

**Updated `impl fmt::Debug for Phase`:**

```rust
impl fmt::Debug for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let read_count = self.entries.iter().filter(|e| matches!(e, PhaseEntry::Read(_))).count();
        let mut_count = self.entries.iter().filter(|e| matches!(e, PhaseEntry::Mut(_))).count();
        f.debug_struct("Phase")
            .field("name", &self.name)
            .field("read_systems", &read_count)
            .field("mut_systems", &mut_count)
            .field("reducers", &self.reducers.len())
            .field("default_strategy", &self.default_strategy)
            .finish()
    }
}
```

**Verification:**
- `cargo test` — existing tests (Conway, default-reducer, multi-systems-position, continuous-systems-position, named-phases) must all pass unchanged. None register mut systems, so `mut_resources` stays empty, the lock has no TypeIds, no panic path triggered.
- `cargo clippy` — clean.
- `cargo doc` — `Phase::with_mut_system` needs full doc (Step 6 covers final wording, but the minimum to keep doc green lands here).

---

## Step 4 — Prelude re-export

**Commit:** `feat: re-export IntoErasedMutSystem from prelude`

Single-line change to `src/lib.rs`:

```rust
pub mod prelude {
    // ... existing items
    pub use crate::erased::IntoErasedMutSystem;
}
```

Crate-root `pub use` already landed in Step 2.

**Verification:** `cargo test` / `clippy` / `doc` / `fmt-check` — all green, trivial change.

---

## Step 5 — Integration tests

**Commit:** `test: contract suite for mutable resources`

New file `tests/it-mutable-resources.rs`. One test per D8 case 1–14 (case 15 is the existing suite continuing to pass — no new code).

### Test fixtures

Top of the file:

```rust
use esc::prelude::*;
use std::sync::{Arc, Mutex};

#[derive(Debug, PartialEq)]
struct Counter(i32);

#[derive(Debug, PartialEq)]
struct Tag(&'static str);

#[derive(Debug, PartialEq)]
struct R1(i32);
#[derive(Debug, PartialEq)]
struct R2(i32);
#[derive(Debug, PartialEq)]
struct R3(i32);
#[derive(Debug, PartialEq)]
struct R4(i32);

#[derive(Debug, PartialEq)]
struct Marker;
```

### Tests 1–4 (mut-system happy paths)

```rust
#[test]
fn mut_system_mutates_resource() {
    let mut world = World::new();
    world.insert_resource(Counter(0));

    let bump = |_w: &World, c: &mut Counter| {
        c.0 += 5;
        Vec::new()
    };

    Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(bump))
        .step(&mut world);

    assert_eq!(world.resource::<Counter>(), Some(&Counter(5)));
}

#[test]
fn mut_system_reads_other_resource_via_world() {
    let mut world = World::new();
    world.insert_resource(Counter(0));
    world.insert_resource(Tag("hello"));

    let copy_tag_len = |w: &World, c: &mut Counter| {
        c.0 = w.resource::<Tag>().unwrap().0.len() as i32;
        Vec::new()
    };

    Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(copy_tag_len))
        .step(&mut world);

    assert_eq!(world.resource::<Counter>(), Some(&Counter(5)));
}

#[test]
fn phase_b_sees_phase_a_resource_mutation() {
    let mut world = World::new();
    world.insert_resource(Counter(1));

    let double = |_w: &World, c: &mut Counter| { c.0 *= 2; Vec::new() };
    let add_ten = |_w: &World, c: &mut Counter| { c.0 += 10; Vec::new() };

    Schedule::new()
        .with_phase(Phase::new("a").with_mut_system(double))
        .with_phase(Phase::new("b").with_mut_system(add_ten))
        .step(&mut world);

    assert_eq!(world.resource::<Counter>(), Some(&Counter(12)));
}

#[test]
fn mut_system_proposals_apply_at_phase_end() {
    let mut world = World::new();
    world.insert_resource(Counter(0));
    let entity = world.spawn(ComponentBundle::new());

    let mutate_and_propose = move |_w: &World, c: &mut Counter| {
        c.0 = 42;
        vec![Proposal::set(entity, Marker)]
    };

    Schedule::new()
        .with_phase(
            Phase::new("tick")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_mut_system(mutate_and_propose),
        )
        .step(&mut world);

    assert_eq!(world.resource::<Counter>(), Some(&Counter(42)));
    assert!(world.contains::<Marker>(entity));
}
```

### Test 5 — Duplicate `&mut R` panics at registration

```rust
#[test]
#[should_panic(expected = "already has a mutable system declaring &mut")]
fn duplicate_mut_registration_panics() {
    let a = |_w: &World, c: &mut Counter| { c.0 += 1; Vec::new() };
    let b = |_w: &World, c: &mut Counter| { c.0 += 1; Vec::new() };

    let _ = Phase::new("dup").with_mut_system(a).with_mut_system(b);
}
```

The `expected` substring is a fragment of the D4 panic message — leave the resource type matching to substring (TypeId Debug output isn't human-friendly; if the message lands with a friendlier `type_name` later, update the test substring).

### Test 6 — Read-only system on a locked resource panics

```rust
#[test]
#[should_panic(expected = "mutably borrowed by phase 'tick'")]
fn read_of_locked_resource_panics() {
    let mut world = World::new();
    world.insert_resource(Counter(0));

    let bump = |_w: &World, c: &mut Counter| { c.0 += 1; Vec::new() };
    let read = |w: &World| {
        let _ = w.resource::<Counter>().unwrap();
        Vec::new()
    };

    Schedule::new()
        .with_phase(
            Phase::new("tick")
                .with_mut_system(bump)
                .with_system(read),
        )
        .step(&mut world);
}
```

### Tests 7–8 — Multi-arity

```rust
#[test]
fn two_arity_mut_system() {
    let mut world = World::new();
    world.insert_resource(R1(0));
    world.insert_resource(R2(0));

    let pair = |_w: &World, a: &mut R1, b: &mut R2| {
        a.0 = 7;
        b.0 = 9;
        Vec::new()
    };

    Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(pair))
        .step(&mut world);

    assert_eq!(world.resource::<R1>(), Some(&R1(7)));
    assert_eq!(world.resource::<R2>(), Some(&R2(9)));
}

#[test]
fn four_arity_mut_system() {
    let mut world = World::new();
    world.insert_resource(R1(0));
    world.insert_resource(R2(0));
    world.insert_resource(R3(0));
    world.insert_resource(R4(0));

    let quad = |_w: &World, a: &mut R1, b: &mut R2, c: &mut R3, d: &mut R4| {
        a.0 = 1; b.0 = 2; c.0 = 3; d.0 = 4;
        Vec::new()
    };

    Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(quad))
        .step(&mut world);

    assert_eq!(world.resource::<R1>(), Some(&R1(1)));
    assert_eq!(world.resource::<R2>(), Some(&R2(2)));
    assert_eq!(world.resource::<R3>(), Some(&R3(3)));
    assert_eq!(world.resource::<R4>(), Some(&R4(4)));
}
```

### Test 9 — Multi-arity duplicate detection

```rust
#[test]
#[should_panic(expected = "already has a mutable system declaring &mut")]
fn multi_arity_overlap_panics() {
    let first  = |_w: &World, _a: &mut R1, _b: &mut R2| Vec::new();
    let second = |_w: &World, _b: &mut R2, _c: &mut R3| Vec::new();

    let _ = Phase::new("p").with_mut_system(first).with_mut_system(second);
}
```

### Test 10 — `World::resource_mut` from outside the schedule

```rust
#[test]
fn world_resource_mut_outside_schedule() {
    let mut world = World::new();
    world.insert_resource(Counter(10));

    let counter = world.resource_mut::<Counter>().unwrap();
    counter.0 = 99;

    assert_eq!(world.resource::<Counter>(), Some(&Counter(99)));
}
```

### Test 11 — `Phase::step` in isolation

```rust
#[test]
fn phase_step_in_isolation_with_mut_system() {
    let mut world = World::new();
    world.insert_resource(Counter(0));

    let bump = |_w: &World, c: &mut Counter| { c.0 += 3; Vec::new() };

    Phase::new("solo").with_mut_system(bump).step(&mut world);

    assert_eq!(world.resource::<Counter>(), Some(&Counter(3)));
}
```

### Test 12 — Missing-resource panic message

```rust
#[test]
#[should_panic(expected = "but no such resource is inserted on the world")]
fn missing_resource_panic_message() {
    let mut world = World::new();
    // NOTE: no Counter inserted.

    let bump = |_w: &World, c: &mut Counter| { c.0 += 1; Vec::new() };

    Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(bump))
        .step(&mut world);
}
```

### Test 13 — Consistency on mut-system panic

```rust
#[test]
fn consistency_on_mut_system_panic() {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    let mut world = World::new();
    world.insert_resource(Counter(7));

    let boom = |_w: &World, _c: &mut Counter| -> Vec<Proposal> {
        panic!("intentional");
    };

    let schedule = Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(boom));

    let result = catch_unwind(AssertUnwindSafe(|| schedule.step(&mut world)));
    assert!(result.is_err(), "panic should propagate");

    // Consistency: the resource is back on the world (value may be whatever
    // the system left it as, but it must exist).
    assert!(world.resource::<Counter>().is_some());
}
```

### Test 14 — Consistency on read-system panic (lock released)

```rust
#[test]
fn consistency_on_read_system_panic_releases_lock() {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    let mut world = World::new();
    world.insert_resource(R1(0));
    world.insert_resource(R2(0));

    let touch_r1 = |_w: &World, r: &mut R1| { r.0 = 1; Vec::new() };
    let panicking_read = |_w: &World| -> Vec<Proposal> { panic!("boom") };

    let first_schedule = Schedule::new().with_phase(
        Phase::new("first")
            .with_mut_system(touch_r1)
            .with_system(panicking_read),
    );

    let result = catch_unwind(AssertUnwindSafe(|| first_schedule.step(&mut world)));
    assert!(result.is_err());

    // R1 is back on the world.
    assert!(world.resource::<R1>().is_some());

    // Lock was released: a fresh step on a different mut resource works.
    let touch_r2 = |_w: &World, r: &mut R2| { r.0 = 99; Vec::new() };
    Schedule::new()
        .with_phase(Phase::new("second").with_mut_system(touch_r2))
        .step(&mut world);
    assert_eq!(world.resource::<R2>(), Some(&R2(99)));
}
```

**Verification:** all 14 tests pass; the existing test suite (D8 test 15) also passes unchanged.

---

## Step 6 — Doc pass

**Commit:** `doc: full coverage for mutable resource API surface`

Make rustdoc clean under `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`. Targets:

**`Phase::with_mut_system`** — full multi-paragraph doc covering:
- Signature shape (the `IntoErasedMutSystem<Marker>` indirection lets you write a plain `fn(&World, &mut R, ...) -> Vec<Proposal>`, 1–4 mut resources).
- Take/run/insert semantics: while the system runs, declared resource(s) are absent from the world; the system body must use the `&mut R` parameters, not `world.resource::<R>()`.
- Phase-scope lock: any other system in the phase reading a declared `R` panics (link to `World::resource`).
- Duplicate-`&mut R` registration panic.
- Missing-resource panic at step time.
- D5 ordering rule: phases make no ordering guarantees between systems; split phases if ordering matters.
- Consistency invariant: on panic, resources are restored and the lock is released; user resource data may still be logically inconsistent.

**`Phase::step`** — extend the existing `# Panics` section:
- Add: panics if any mutable system declares `&mut R` but `R` is not on the world.
- Add: panics if any system in this phase reads a resource declared `&mut` by another system in the phase.
- Add a `# Consistency` section: after return *or* panic, every resource on the world at entry is on the world at exit and the phase-scope lock is released.

**`World::resource`** — append a `# Panics` line: "Panics if `R` is mutably borrowed by a system in the currently executing phase."

**`World::resource_mut`** — full doc, mirrors `resource` with the mutation semantics; same panic line as above. Add a short note: outside `Phase::step`, this never panics.

**`IntoErasedMutSystem`** — public trait doc:
- One-line summary: "Converts a user mutable-system function (1–4 `&mut R` parameters) into the erased form `Phase::with_mut_system` stores."
- A second paragraph explaining the `Marker` type parameter is for trait disambiguation; users never write it.
- A short usage example showing both 1-arity and 2-arity calls.

**`LockedResources` / `lock_resources` / `unlock_resources` / `take_resource` / `Resources::get_mut` / `Resources::remove` / `PhaseEntry` / `ErasedMutSystem` / `ErasedMut1..4`** — all pub(crate); no rustdoc warning gate on private items, but add one-line module-level comments where useful for future maintainers (e.g., a sentence above `LockedResources` saying "lifecycle: set by `Phase::step`, cleared on exit including unwind").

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

If any step fails any gate, fix in place before committing. The plan is intentionally linear: do not skip ahead.

## Out of scope (reaffirmed)

- Parallel scheduler (feature 3).
- Lifecycle / change events (feature 5).
- Fixing the pre-existing missing-reducer-panic half-applied component state (acknowledged in research D16).
- Built-in spatial-index primitives.
