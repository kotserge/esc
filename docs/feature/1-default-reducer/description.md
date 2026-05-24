# Feature - Description: Default reducer fallback

## Problem

Every component type that can appear in a `Set` / `Remove` proposal must have a reducer registered on the `Schedule`. If `step` encounters a proposal for a component type that wasn't registered via `Schedule::with_reducer::<C, _>(...)`, it panics (`src/schedule.rs:100-102`).

This is the right default — the framework cannot guess how to resolve conflicting writes to a user's component. But for the common case where the user is happy with a single uniform strategy (e.g. "last write wins for everything"), the per-type registration is pure boilerplate: one `with_reducer::<C, _>(last_write_wins)` line per component, repeated for every component the world will ever hold.

The `last_write_wins` helper in the Conway test (`tests/it-conway-game-of-life.rs`) makes this concrete — the test registers it once per component type the simulation uses, even though there's only one strategy in play.

## What we want

A way to register a single **default reducer** on a `Schedule`, and a three-arm lookup in `step` that consults it.

Today the lookup is:

1. Look up the reducer registered for the component type. If found, use it.
2. Otherwise, panic.

After this change:

1. Look up the reducer registered for the component type. If found, use it.
2. Otherwise, if a default reducer is registered on the schedule, use it.
3. Otherwise, panic.

The per-type registration always wins when present — the default is only consulted on a miss. A schedule with no default registered behaves exactly as today, panic and all.

Concretely, a user writing a simulation where every component should resolve via last-write-wins should be able to write something like:

```rust
let schedule = Schedule::new()
    .with_default_reducer(last_write_wins) // or with_default_strategy(...)
    .with_system(my_system);
```

…and have proposals for *any* component type resolve correctly, without enumerating each `C`. When a specific component does want different semantics (e.g. an accumulator that sums incoming changes), the user adds a `with_reducer::<C, _>(...)` line for that one component, and step 1 of the lookup picks it up before the default ever runs.

## What stays the same

- Step 1 of the lookup is unchanged. A schedule with no default registered behaves exactly as today, panic and all — the default reducer is opt-in.
- The `Reducer<C>` trait and the blanket impl for closures / `fn`s — per-type registration is unchanged.
- Despawn-before-reduce ordering, spawn-applied-last, and the dropping of proposals targeting despawned or missing entities (`src/schedule.rs:92-95`) — none of this interacts with reducer lookup.

## Open design questions (for research)

These are the decisions the research step needs to resolve before any code moves:

1. **Shape of the public API.** Two candidates surfaced in the discussion that triggered this task:
   - A type-erased fallback trait — register an arbitrary user-supplied reducer that operates on opaque boxed values. Maximum flexibility, but a fallback reducer cannot inspect `C`, so the useful strategies are limited to picking among opaque blobs (last-write-wins, first-write-wins, remove-wins, etc.).
   - A built-in strategy enum — `Schedule::with_default_strategy(DefaultStrategy::LastWriteWins)` with a fixed small set of variants. Simpler surface, no new public erasure trait, covers the common case directly.
2. **Naming.** `with_default_reducer` vs `with_fallback_reducer` vs `with_default_strategy`. The choice signals intent (is this "the reducer used when no specific one is registered" or "a strategy applied uniformly when the user doesn't care")?
3. **Visibility of the type-erasure machinery.** Today `ErasedReducer` lives in the private `erased` module. If we go with option 1 above, do we expose `ErasedReducer` (or a renamed public twin) or wrap it behind a thinner public trait?
4. **Interaction with the panic.** The panic message at `src/schedule.rs:100-102` currently names the missing `TypeId`. When a default reducer is registered, the panic goes away entirely for unknown types — confirm this is the desired behavior, and that no diagnostic is lost.
5. **Test coverage.** What is the minimum new test that proves both halves of the contract — default reducer used on miss, per-type reducer wins when both are present?

## Non-goals

- Per-component **default values** (a "what should this component be when first created" hook). Out of scope; this task is strictly about resolving conflicting changes.
- Changing the `Reducer<C>` trait signature, or the `ComponentChange<C>` enum.
- Parallelism / scheduling order changes.
- Built-in reducers as standalone exports (e.g. `esc::reducers::last_write_wins`) — orthogonal; can be decided separately.
