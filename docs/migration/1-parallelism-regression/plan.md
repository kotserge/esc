# Migration - Plan: Replace `std::thread::scope` with rayon

One commit. The change is small, all parts must land together, and there is no useful intermediate state.

The commit must end green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo test`. `cargo bench` is not in the gate set but should produce non-regressed numbers; the empirical comparison goes in `results.md`.

## Step 1 — Migration

**Commit:** `refactor: rayon-backed parallel executors`

**`Cargo.toml`** — add rayon to `[dependencies]`:

```toml
[dependencies]
rayon = "1"
```

This is the first non-empty `[dependencies]` entry on the project. Per `research.md`, the trade is deliberate and documented.

**`src/phase.rs`** — rewrite both `run_systems_parallel` and `run_reduce_parallel` to use rayon's `par_iter` pattern. The take/put-back / panic-safety logic is preserved exactly.

`run_systems_parallel`:

```rust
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
            Err(_) => {}
        }
    }
    if let Some(err) = first_err {
        resume_unwind(err);
    }
    out
}
```

`run_reduce_parallel`:

```rust
fn run_reduce_parallel(
    groups: Vec<((TypeId, EntityId), Vec<ErasedChange>)>,
    world: &World,
    phase_name: &str,
    reducers: &HashMap<TypeId, Arc<dyn ErasedReducer>>,
    default_strategy: Option<DefaultStrategy>,
) -> Vec<(TypeId, EntityId, Option<AnyComponent>)> {
    use rayon::prelude::*;

    type ReduceResult = (TypeId, EntityId, Option<AnyComponent>);
    let results: Vec<Result<ReduceResult, Box<dyn Any + Send>>> = groups
        .into_par_iter()
        .map(|((type_id, entity), changes)| {
            catch_unwind(AssertUnwindSafe(|| {
                let resolved = dispatch_reducer(
                    type_id, entity, changes, world, phase_name, reducers, default_strategy,
                );
                (type_id, entity, resolved)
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
```

Update each helper's doc comment from "via `std::thread::scope`" to "via rayon's work-stealing pool" — one-line change in each docstring.

**Verification:**

- `cargo build` — succeeds; rayon and its transitive deps resolve.
- `cargo fmt --check` — clean.
- `cargo clippy --all-targets -- -D warnings` — clean.
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` — clean.
- `cargo test` — full suite (67 integration tests + 6 doctests) passes. The parallel-mode tests (`tests/it-parallel-systems.rs`) and the lifecycle-parallel-compose tests (`tests/it-lifecycle-events.rs` cases 14, 15, 19) all rely on the parallel contracts; they must pass unchanged.
- `cargo bench --bench systems_fan_out` — produces non-regressed numbers vs the prior run's auto-baseline. `results.md` captures the delta.
- `cargo bench --bench reduce_fan_out` — same.

## Out of scope (reaffirmed)

- Removing or renaming `Phase::parallel()` / `Phase::parallel_reduce()`. The opt-in stays.
- Adding a feature-flagged std-fallback. Two backends, one win — not worth the maintenance.
- Tuning rayon's pool size, thread names, or panic policy. Defaults are fine; users who need more reach for `rayon::ThreadPoolBuilder::new().build_global()` themselves.
- Touching the apply pass, the reducer dispatch, or the lifecycle event writes. Those are serial and unaffected.
- New benchmarks. Existing feature 7 suite is sufficient; the rayon comparison is captured in `results.md`.
