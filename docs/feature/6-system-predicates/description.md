# Feature - Description: System predicates (`when`)

## Problem

A consumer building a non-trivial simulation often wants a system to run conditionally — only when paused state is off, only when a particular resource is present, only when at least one entity matches some shape. Today the only way to express this is inside the system body itself:

```rust
fn my_system(world: &World) -> Proposals {
    if world.resource::<Paused>().is_some() {
        return Proposals::new();
    }
    // ... real work
}
```

That works, but it puts gating logic inside every conditional system, mixes the condition with the work, and makes it hard to read a phase's registration to see which systems run when. It also pays the per-system function-call cost even when the predicate would have skipped the body — fine in serial mode, more wasteful under `.parallel()` where the empty work still gets a thread spawn.

## What we want

A small composable wrapper that gates a system on a `Fn(&World) -> bool` predicate, registered at the phase the same way a plain system is:

```rust
phase
    .with_system(physics)
    .with_system(rendering_hints.when(|w| w.resource::<Paused>().is_none()))
    .with_system(spawn_new_enemies.when(|w| w.query().with::<Enemy>().into_iter().count() < 10));
```

When the predicate returns `false`, the wrapped system contributes an empty `Proposals` and its body is not called. Predicates compose: `system.when(p1).when(p2)` runs the body only if both pass.

## What stays the same

- The `System` trait — `Fn(&World) -> Proposals` continues to be a system via the existing blanket impl. The wrapper is additive.
- Registration via `Phase::with_system` — the wrapper *is* a `System`; nothing on `Phase` changes.
- Reducers, default strategies, lifecycle events, parallel execution — all unaffected. A predicate-gated system that returns an empty `Proposals` produces no events and contributes no transitions.
- Read-only system signature — `&World` only; no predicate-side mutation.

## Open design questions (for the implementation)

These are small enough to settle in the commit rather than in research/plan.

1. **Where the wrapper lives.** `src/system.rs` is currently 23 lines; the wrapper plus an extension trait is ~40 more — fits cleanly there without a new module.
2. **Extension trait vs free function.** `system.when(predicate)` reads naturally and matches Rust's iterator-style fluent chaining. A free `when(system, predicate)` builder is uglier and harder to compose. Pick the extension trait.
3. **Naming.** `when` over `if_` (Rust keyword), `gated_on` (jargon), or `run_when` (verbose). Two-letter precedent in the standard library is fine (`map`, `and`).
4. **Mut systems.** Out of scope for this first cut. A mut system's resource take/put-back lifecycle interacts with predicates (do we take and put back on a no-op? release the phase-scope lock?) and that's worth its own design conversation. Read-only systems only here.
5. **Predicate signature.** `Fn(&World) -> bool + Send + Sync` — matches the `System` trait's `Send + Sync` bound so wrapped systems remain shareable across parallel tasks.

## Non-goals

- **Stateful predicates** (`every_n_ticks`, `throttle`, `run_once`). These need persistent counter state that the current architecture has no natural home for; a follow-on feature can add a `Schedule`-owned tick counter exposed as a `Resource`, and then `when` composes with it (`.when(|w| w.resource::<Tick>().unwrap().0 % 3 == 0)`). Today, do-it-yourself via a user-defined `Tick` resource + a mut system advancing it.
- **Predicates on mut systems.** See open question 4.
- **Compile-time `cfg`-style gating.** Out of scope; users can wrap registration in `if cfg!(...)` themselves.
- **Predicate observability.** No introspection ("did this system run last tick?"); the framework does not log or expose predicate evaluation results. If it matters for debugging, the user wraps the predicate with their own logging.
