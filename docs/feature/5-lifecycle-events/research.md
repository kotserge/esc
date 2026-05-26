# Feature - Research: Lifecycle events / change detection

## Goal

Give a consumer a way to learn "what changed" cheaply enough to drive incremental derived views — spatial indices, per-faction counts, ordered tables. The framework exposes two visibility windows: the previous tick's events (the common case, queried via bare reads like `world.query().with::<Microbe>().changed::<Position>()`) and this tick's in-progress events (queried via the namespaced `world.pending().*` / `query().pending().*` surface for consumers that need same-tick reactivity).

`Phase::step` already computes the information internally — `by_component: HashMap<(TypeId, EntityId), Vec<ErasedChange>>` plus the spawn/despawn batches (`src/phase.rs:264-298`). The feature is about retaining that derived information across the tick boundary and exposing it as a read channel.

## Where description.md is partly stale

`description.md` predates features 2 (named phases), 3 (parallel systems), and 4 (mutable resources). Reframings used below:

- The reduce/apply loop lives in `Phase::step` (`src/phase.rs:225-337`), not `Schedule::step`. The schedule is a thin wrapper over a list of phases.
- `System::run` now returns `Proposals` (the unordered-bag newtype from feature 3 D12), not `Vec<Proposal>`. Reducer parameter is `Changes<C>`. Snippets in `description.md` showing `Vec<Proposal>` are stale; the contract is otherwise unchanged.
- Description question 8 ("Interaction with the lock on interior-mutable resources") is fully addressed by features 3 and 4 — `FoodGrid` no longer needs a `Mutex` workaround. Lifecycle events are orthogonal to interior mutability.
- "The schedule literally has it sitting in a `HashMap<(TypeId, EntityId), Vec<ErasedChange>>`" — true, but post-feature-3 that map is computed *after* fan-out (in serial code in the apply step), so the events are computed from the union of all systems' proposals after reduce. That's the same data, in the same place, with parallelism not affecting the construction.
- The "rebuild every tick" pain point in the evolution sim was solved by feature 4 (FoodGrid as a `&mut R` resource taking the data outside the entity-component model). This feature would let consumers solve it *without* leaving the entity-component model.

## The contract (recap)

From `description.md`, decided and not up for re-negotiation in research:

- Read-only system / proposal / reducer pipeline unchanged. Systems still take `&World` and return `Proposals`.
- Default strategy and per-type reducer lookup unchanged.
- Despawn-before-reduce-before-spawn ordering inside `Phase::step` unchanged.
- Events describe what *did* happen — they are a read channel, not a way to mutate during the same step.
- Events describe *proposal-pipeline output only*. Direct world mutations outside the apply path (e.g. `world.spawn` / `world.despawn` / `world.insert` / `world.remove` called between phases or during setup) are silent — they don't write to the change log.
- Consumer pays for what it asks for. Code that doesn't read events pays nothing (modulo a per-type tracking opt-in cost — see D7).
- Existing systems that don't query events keep working unchanged.
- No built-in spatial index types (consumers maintain their own).
- No multi-tick history; one-tick visibility only.

## Constraints that drive every decision below

1. **External dependencies stay minimal.** Same constraint as feature 3 D1. Events fit in plain `HashSet<EntityId>` / `HashMap<TypeId, _>` structures; no external dep needed.
2. **Cost is paid by the consumer of events.** Tracking a component type that no system reads is wasted work. Opt-in per component type is the right default (D7).
3. **Two visibility windows on top of one double-buffered log.** A `Schedule::step` is the full unit transition of the world — phases are partial adjustments made to reach the next tick. The framework stores two `ChangeLogBuffer`s on the world: `published` (the previous tick's events, swapped in at the start of every `Schedule::step`) and `pending` (this tick's events as they accumulate). The bare read API (`world.removed`, `query().changed`, etc.) exposes `published`; a namespaced sibling API (`world.pending().*`, `query().pending().*`) exposes `pending`. The two windows are disjoint by construction; consumers pick which window matches their need at the call site. No per-reader cursors. (D4, D5, D13.)
4. **The framework already knows what changed.** Reducer output for `(component, entity)` is `Option<C>` — combined with the pre-apply current value the framework distinguishes `(None → Some)` from `(Some → Some)` from `(Some → None)` without asking the user for `PartialEq`. No equality tax on `Component`. (D3.)
5. **No order contract on events.** Like `Proposals` / `Changes<C>`, the event sets are unordered. Iteration order is `HashSet` order. Consumers needing stable order sort their own output.

## Guiding principles in play

- **Minimum public surface.** New API is two `Query` filters + a small number of `World` accessors + one tracking-registration method. No new traits.
- **Closed internals.** The event-log struct stays `pub(crate)`; users go through API methods.
- **Each step ends green.** Plan must keep `cargo test` / `clippy` / `doc` / `fmt --check` clean per commit.
- **Don't speculate.** Per-reader cursors, cross-step coalescing, observer/callback APIs, automatic index types, built-in `PartialEq`-based change detection — all explicitly out of scope. First cut covers per-step change visibility only.

## Open decisions

### D1 — Read shape

Three candidates from `description.md`:

- **Option A — Filtered query.** `world.query().with::<C>().changed::<P>()` / `.added::<P>()`. The system body only iterates entities whose component changed. The filter intersects the query's matched-entity set with the previous step's per-component event set. Symmetric with existing `with` / `without`. Natural for the motivating use case (maintain an index of live entities keyed by a component).
- **Option B — Per-step event batch.** `world.events::<P>().added() / .changed() / .removed()` returns the per-component event lists. System reads them like an inbox, filters itself. Equivalent information, less ergonomic for "filter my query".
- **Option C — Observer / callback.** Register a function that fires when the event occurs. Heaviest infrastructure; biggest blast radius (when does it run? what does it see? how does it compose with `parallel()`?). Out of scope for this feature per `description.md`.

A is the description's stated preference and the obvious shape for "narrow a query". B is what A is built on internally — the events still live in per-component sets on the world; A's filter just intersects with them.

But A doesn't cover everything cleanly:

- **`removed` cannot be a query filter.** A query iterates live entities that *have* a component; an entity whose `C` was removed last step either doesn't have `C` now (so `query().with::<C>().removed::<C>()` is empty by definition) or has been despawned entirely (no entity to view). The shape "give me ids of entities that lost `C`" is naturally a flat iterator over `EntityId`, not a query filter.
- **`despawned` is the same shape.** The entity is gone — there's no `EntityView` to return — so a `world.despawned()` flat iterator is the only sensible API.

So the API split is **A as primary for additive events, world-side flat iterators for subtractive events**:

- Query-side: `.added::<C>()`, `.changed::<C>()` — narrow the matched entity set.
- World-side: `world.removed::<C>() -> impl Iterator<Item = EntityId>`, `world.despawned() -> impl Iterator<Item = EntityId>`. Optionally `world.spawned() -> impl Iterator<Item = EntityId>` for symmetry.

This split has precedent in Bevy (`Added<C>` / `Changed<C>` as query filters, `RemovedComponents<C>` as a separate read).

**Recommendation: A — filtered query, with world-side flat iterators for `removed` and `despawned`.** B is not exposed as a separate API surface; the events that back A *are* the per-component sets that B would expose, so a future feature could expose them without breaking anything.

### D2 — Granularity

Per `description.md` question 2: spawn/despawn only, or per-component?

- **Per-entity only** (`spawned`, `despawned`): cheap, but misses the bulk of the motivating use case. An entity that gets a `Velocity` added to it mid-sim isn't a spawn event but is exactly the kind of change a velocity index wants to learn about.
- **Per-component** (`added::<C>`, `changed::<C>`, `removed::<C>`) plus per-entity `spawned` / `despawned`: covers everything.
- **Bevy's split (`Added<T>` vs `Changed<T>`)**: `Added<T>` fires once when the component first appears on the entity; `Changed<T>` fires on any subsequent modification. ESC's reducer-collapsed model lines up: `(None → Some)` is added; `(Some → Some)` is changed; the two sets are **disjoint**. An entity that just got `C` this tick appears in `added::<C>()` and *not* in `changed::<C>()` — a consumer maintaining an index iterates both sets to cover all upserts.

**Recommendation: per-component (`added`, `changed`) on the query side + per-component `removed` on the world side, plus per-entity `spawned` / `despawned` on the world side.** `added` and `changed` are disjoint sets — first-time appearance vs subsequent modification. Five accessors per visibility window (D13 adds five more for `pending`).

### D3 — What counts as a change

`description.md` question 3: a `Set` proposal that sets a component to its existing value — event or no event?

The framework already knows, without `PartialEq`, the *kind* of transition that happened in the apply step:

```rust
let current = world.raw_get_component(&type_id, entity);  // pre-apply
let next = reducer.reduce(current, changes);
match next { Some(_) => insert, None => remove }
```

The four transitions, each mapped to exactly one event kind (or none):

- `(None → Some)` — `added` *only* (not `changed`; the two sets are disjoint per D2)
- `(Some → Some)` — `changed` *only*
- `(Some → None)` — `removed`
- `(None → None)` — no event (the reducer was given changes for a component the entity didn't have and returned `None`; e.g. only `Remove` proposals against an absent component)

This split is value-blind: the framework does not compare `Some(old)` vs `Some(new)`. A reducer that re-emits the existing value still fires `changed`. The only way to "suppress" a no-op is for the reducer itself to detect `current == next` and return early — that's user-side.

The alternative is comparing `Some(old)` vs `Some(new)` and only firing `changed` when they differ. That requires `Component: PartialEq` (a real tax — many existing components, like `ComponentBundle` payloads carrying `Vec<u8>` or `Box<dyn Any>`-shaped things, wouldn't satisfy it), and a per-apply equality check on the hot path.

**Recommendation: emit one event per transition kind, with `added` and `changed` disjoint.** No `PartialEq` requirement on `Component`. A reducer that re-emits the existing value still fires `changed`; that's the documented contract — consumers must tolerate spurious changes (they're cheap to handle: re-inserting into a `HashMap` at the same key is a noop on the values, and the worst case is a redundant index update). Users with expensive index updates can guard inside their event handler.

**Implementation note: pre-apply presence is the discriminant.** Distinguishing `(None → Some)` from `(Some → Some)` requires knowing whether the entity had `C` before apply. The reducer dispatch already reads `current` via `world.raw_get_component`; the event-write site needs the same `Option::is_some()` boolean. Either thread it from `dispatch_reducer` (one extra field on the resolved tuple) or re-check at write time (one HashMap lookup per apply iteration; negligible). Plan picks the cleaner of the two; both produce the same observable behavior.

### D4 — Lifecycle relative to the step

`description.md` question 4: visible in tick N+1 only, or also within tick N?

The mental model: **a `Schedule::step` is the full unit transition of the world** — one tick in a time-stepped simulation. Phases are partial adjustments made to reach the next tick. Within one tick, phases see a *consistent snapshot* of the previous tick's events; they don't see each other's partial writes. That keeps the per-phase reasoning simple — every system in tick N reads "what changed in tick N-1" regardless of where in the phase order it runs.

Two earlier options ruled out by that mental model:

- **Per-phase replacement** (clear at start of each `Phase::step`, refill at end). Phase B sees phase A's writes in the same tick, but a phase that doesn't touch component `C` silently wipes `C`'s event set for any later phase that would have read it. The silent-clear footgun makes this unusable.
- **Per-component preservation** (replace a component's set only when a phase writes it). Removes the silent-clear, but makes "non-empty set" ambiguous — a consumer can't tell whether the entities listed are new writes or stale records from many phases ago that it already processed. Doesn't actually model "no change occurred."

The remaining choice:

- **Option A — Double-buffered, swap at `Schedule::step` start.** Two `ChangeLog`s on the world: `published` (read-only, visible to systems) and `pending` (being built this tick, hidden). At the start of every `Schedule::step` the two are swapped and `pending` is cleared. During the tick every `Phase::step`'s apply step appends to `pending`; every system read goes to `published`. Empty `published` set = "no change for this type in the previous tick" — unambiguous. Phases within a tick see *the same* `published` log; the order of phases within a tick is invisible to event reads.
- **Option B — Same shape but swap at `Phase::step` start.** Each phase has its own published view (the previous phase's pending). Effectively the per-phase replacement model with extra buffering. Has the same silent-clear bug for phases that don't write a tracked type.

Direct `Phase::step` invocations (without a `Schedule`) get no automatic swap — writes accumulate in `pending` and never become visible to the bare reads until someone publishes them. The escape hatch is a public `World::flush_events()` that performs the swap. `Schedule::step` calls it at the start of every step; direct callers manage the boundary themselves.

**Recommendation: Option A — double-buffered per-`Schedule::step` replacement, with `World::flush_events()` as the explicit boundary primitive.**

How it answers the failure modes:

- **"Phase N+2 needs phase N's information"** (within the same tick, via the bare reads): both phases read `published`, which holds the *previous* tick's events. The consistent snapshot makes per-phase reasoning sound — every phase in tick N sees the same event set regardless of where it sits in the phase order.
- **"Phase N+2 needs phase N's information from *this* tick"**: D13's `pending()` accessor exposes the in-progress buffer. Same-tick reactivity is opt-in at the call site; consumers who don't want it stay on the bare reads.
- **"No change occurred for component C"**: `published.per_component[C].changed.is_empty()` (or no entry at all if C wasn't written last tick). Unambiguous.
- **"Run a phase directly without a schedule"**: writes pile up in `pending` until the user calls `world.flush_events()`. Documented contract.

### D5 — Buffering and consumption

`description.md` question 5: per-reader cursors (Bevy `EventReader` style) or per-tick visibility?

Per-reader cursors solve a real problem in Bevy: a system that runs less frequently than events arrive needs to know which events it has already processed. But ESC has no such asymmetry — every system in a schedule runs every `Schedule::step`, on the same `published` snapshot. There is no "system that ran two ticks ago and is catching up."

Per-tick visibility (per D4): if your system doesn't read events in tick N+1, you miss tick N's events. They're gone by tick N+2 because the next swap clears them. That matches the index-maintenance use case (the index reader is unconditional — it runs every tick or the index is stale anyway) and is dramatically simpler than cursors.

**Recommendation: per-tick visibility, no cursors.** A system that needs guaranteed event consumption registers a system that reads them every tick. Documented contract.

### D6 — Generation counters vs event lists

`description.md` question 6: per-(component, entity) generation counter compared against a per-system last-run marker, or explicit per-component event lists?

- **Generation counters** make sense when the visibility window is "since the last time *this system* ran" (Bevy semantics). They impose a per-`(TypeId, EntityId)` counter on every component slot and a per-system marker store.
- **Event lists** make sense when the visibility window is "this tick's deltas" (the model we picked in D5). They impose `HashSet<EntityId>` storage per tracked component type, populated during apply, swapped/cleared at the next `World::flush_events()` (called automatically by `Schedule::step`).

Per D5 we've ruled out the asymmetry counters are designed for, so counters carry cost without benefit here.

**Recommendation: event lists.** Storage shape (on `World`, `pub(crate)`):

```rust
struct ComponentEvents {
    added: HashSet<EntityId>,   // (None → Some) transitions
    changed: HashSet<EntityId>, // (Some → Some) transitions; disjoint from added
    removed: HashSet<EntityId>, // (Some → None) transitions
}

struct ChangeLogBuffer {
    spawned: HashSet<EntityId>,
    despawned: HashSet<EntityId>,
    per_component: HashMap<TypeId, ComponentEvents>,
}

struct ChangeLog {
    published: ChangeLogBuffer, // visible via bare reads (D1)
    pending: ChangeLogBuffer,   // visible via pending() reads (D13); being built this tick
}
```

`per_component` only carries entries for tracked types (D7); spawn/despawn sets exist unconditionally. `added` and `changed` are disjoint per D2/D3 — the write site picks one set based on the pre-apply presence of the component.

**Implementation notes for the write side** (called out so the plan doesn't rediscover them):

- **Apply's reduction step** distinguishes `(None → Some)` from `(Some → Some)` via the pre-apply `Option::is_some()` check on `world.raw_get_component`. Per-transition writes go into `added` *or* `changed`, never both. `(Some → None)` writes to `removed`. `(None → None)` writes nothing.
- **Spawn proposals** create an entity with components C₁..Cₙ. For each tracked Cᵢ in the bundle, write `entity` into `pending.per_component[Cᵢ].added`. The bundle's `parts: Vec<(TypeId, AnyComponent)>` is `pub(crate)`, so `Phase::step` can read the TypeIds before passing the bundle to `world.spawn`. Also write `entity` into `pending.spawned`.
- **Despawn proposals** must enumerate the components the entity had *before* the despawn is applied. For each tracked TypeId currently present on the entity (`world.columns.get(t).map_or(false, |c| c.contains_key(&entity))`), write `entity` into `pending.per_component[t].removed`. Also write `entity` into `pending.despawned`. Then despawn.
- **Direct world mutations** outside the apply path (e.g. `world.spawn` called between phases for test setup, `world.insert` for initialization) are silent — they do not write to `pending`. This matches the contract bullet in "What stays the same."

### D7 — Storage cost / opt-in scope

`description.md` question 7: always-on, opt-in per component type, or opt-in per system?

- **Always-on** simplifies the API (no registration step) but charges every consumer the per-component bookkeeping cost regardless of whether anyone reads. For a 100k-entity world with even a handful of writeable components, the per-step HashSet maintenance is real (microseconds per step, but allocated and gc'd each tick).
- **Opt-in per component type** charges only consumers who asked. Common shape in adjacent ECSs (Bevy's `App::register_type` and similar component-level opt-ins).
- **Opt-in per system** is too granular — events are world-level state; "this system tracks Position" doesn't compose with "this other system also reads Position-changed events". You'd end up tracking it always or unifying the registration anyway.

Opt-in per component type is the right granularity. Open: *where* is the registration?

- `World::track::<C>()` — registered on the world, before any step. Simple; the world owns the log, so the world owns the opt-in.
- `Schedule::with_tracking::<C>()` — registered on the schedule. The schedule has to push it down to the world somehow (or the schedule's `step` consults its tracking set on each iteration).
- `Phase::with_tracking::<C>()` — registered on the phase. Same problem at finer grain.

The events live on the world; the per-step build/clear happens in `Phase::step` which reads from world-side state. Registration on `World` keeps the data and the opt-in in the same place. A schedule-level helper could be sugar on top (`Schedule::with_tracking::<C>()` that calls `world.track::<C>()` on first invocation), but that's a one-liner if anyone asks for it later — not part of the first cut.

**Recommendation: opt-in per component type via `World::track::<C>()`** (plus a builder-style `World::with_tracked::<C>()` mirroring `with_resource` / `with_entity`).

If a system queries `.changed::<Untracked>()` or calls `world.removed::<Untracked>()` without prior tracking, panic with a clear message naming the type. (Loud and helpful, like the missing-reducer panic in `Phase::step`.)

Spawn and despawn are entity-level and *always* tracked (no per-type cost — two `HashSet<EntityId>` for the whole world, regardless of how many component types exist). The opt-in is only for the per-component sets.

### D8 — Interaction with `parallel()` and `parallel_reduce()`

Feature 3 makes systems and the reduce loop optionally concurrent. Events are computed in the apply step, which is still serial — the parallel reduce loop returns a `Vec<(TypeId, EntityId, Option<AnyComponent>)>` that the main thread iterates to apply. The event-log writes happen inside that serial iterator, so no synchronization is needed and no contention is added on the parallel paths.

System fan-out under `.parallel()` is also unaffected: systems read events through `&World`, which is `Sync`. Both `published` and `pending` are stable for the duration of system execution — `published` is mutated only by `flush_events` (called once at the start of `Schedule::step`, before any phase runs), and `pending` is mutated only inside the serial apply step (after all the parallel systems in a phase have joined). No data race; no lock needed.

**Confirmed: no interaction.** Events compose cleanly with `parallel()` and `parallel_reduce()`. Tests should include one combined-mode case per window to prove it, but no design change is required.

### D9 — `Phase::step` early-return on empty phase

Under D4 (per-`Schedule::step` swap, not per-phase), this is no longer a decision. `Phase::step` doesn't touch the event log at all — it only writes to `pending` during apply, and an empty phase has nothing to apply. The `published` view is unchanged by an empty phase by construction; the next `Schedule::step` swap happens regardless of how many empty phases ran inside the tick.

**Confirmed: no special-case needed.** Empty phases are noops at every observable level, including events.

### D10 — Reuse vs replace the buffer allocation across swaps

Under D4 the two buffers swap each tick. Naively we'd allocate a fresh `pending` per tick; instead we can swap the two buffers (`std::mem::swap`) and then clear the new `pending` in place (`HashSet::clear` / `HashMap::clear` keep capacity). After the swap and clear, `published` holds the events the user wrote during the last tick, and `pending` is empty with retained capacity ready for the new tick's writes.

The clear-in-place form is a small constant-factor improvement, well-supported by std. Zero ergonomic difference at the public API.

**Recommendation: swap + clear in place.** Implemented inside `World::flush_events()` so both the `Schedule::step` automatic path and the direct-caller manual path share the same code. The `per_component` `HashMap`'s entries stay around (one entry per tracked type, regardless of activity); each `ComponentEvents` inside has its three sets cleared. Tracking-toggle (`World::track::<C>()` after some ticks have run) ensures the entry exists going forward but does not retroactively populate.

### D11 — Test coverage

The events must (a) accurately reflect the previous tick's transitions, (b) be the *same snapshot* for every phase within a tick, (c) cost nothing for non-tracked types, (d) compose correctly with parallel mode, (e) panic loudly on misuse, (f) survive the `Schedule::step`-owned swap and the manual `world.flush_events()` escape hatch. Coverage:

1. **Existing tests pass unchanged.** None touch event APIs; no regression risk.
2. **`Query::changed::<C>()` returns entities whose `C` was set in the previous tick via `(Some → Some)`.** Excludes first-time `(None → Some)` (those appear in `added` only). Visible only after a `flush_events`/`Schedule::step` boundary.
3. **`Query::added::<C>()` returns only entities where `C` first appeared in the previous tick.** Excludes `(Some → Some)` transitions. Disjoint from `changed::<C>()` — asserted by collecting both into `HashSet`s and checking their intersection is empty for the same tick.
4. **`World::removed::<C>()` returns entities that lost `C` in the previous tick.** Includes `(Some → None)` via `Remove` proposal and component-loss via `Despawn` for entities that had `C`.
5. **`World::despawned()` returns entities removed entirely in the previous tick** via a `Despawn` proposal. Does *not* include direct out-of-`Phase::step` `world.despawn()` calls between schedule steps (those aren't proposal-driven and don't go through the apply path that writes events).
5b. **Direct world mutations are silent.** Call `world.spawn(...)`, `world.despawn(e)`, `world.insert::<C>(e, ...)`, `world.remove::<C>(e)` directly (outside any `Phase::step`), then `flush_events`. Assert all five bare read accessors are empty in the next tick.
6. **`World::spawned()` returns entities created in the previous tick via a `Spawn` proposal.** Symmetric with despawned. Each tracked component in the spawn bundle also appears in `added::<C>()` for the new entity.
7. **Same-tick consistent snapshot across phases.** Schedule with phase A (writes Position to e1) → phase B (reads `changed::<Position>`). Assert phase B sees the *previous* schedule step's writes, **not** phase A's writes from this tick — the snapshot is identical for every phase in tick N. Run a second `Schedule::step` and confirm both phases now see e1.
8. **Visibility cleared on next `Schedule::step`.** Run schedule step T (writes e1), then step T+1 (writes e2). In step T+1's systems, `published` has e1. In step T+2's systems, `published` has only e2 — e1 was swapped out.
9. **`World::flush_events()` is the explicit boundary.** Build a world, call `phase.step(&mut world)` directly (no schedule). Confirm no events visible until `world.flush_events()`; after the call, the published log has the writes. A second direct `phase.step` plus another `flush_events` confirms the cycle.
10. **Untracked component panics on query.** `query().changed::<Untracked>()` panics with a message naming the type.
11. **Untracked component panics on world-side read.** `world.removed::<Untracked>()` panics with a message naming the type.
12. **`(Some → Some)` reducer no-op still fires `changed`.** A reducer that returns the same value the world already has produces a `changed` event (the documented value-blind behavior from D3). The entity does *not* appear in `added::<C>()` (it was already present).
13. **Cost-proportional to change.** 1000 entities, one updates between two schedule steps: `changed::<Position>().into_iter().count() == 1` in the next tick.
14. **Composes with `Phase::parallel()`.** The same schedule run under `.parallel()` and serial produces the same `published` event sets (asserted via collected `HashSet<EntityId>` equality after one `Schedule::step`).
15. **Composes with `Phase::parallel_reduce()`.** Same shape; event-log writes happen in the post-reduce serial apply loop, so this is a regression test for that.
16. **`world.pending().removed::<C>()` / `query().pending().changed::<C>()` see this tick's writes.** Schedule with phase A (writes Position) → phase B (reads `pending().changed::<Position>`). Assert phase B sees phase A's *this-tick* writes via the pending accessor — distinct from the previous-tick semantics of the bare reads.
17. **Bare reads and pending reads are disjoint.** Same schedule shape as test 16; in phase B assert that `changed::<Position>()` (bare = published) does NOT contain phase A's this-tick writes, while `pending().changed::<Position>()` does. Confirms the two windows don't bleed into each other.
18. **`pending().*` reads same panic semantics as bare reads.** `pending().removed::<Untracked>()` and `query().pending().changed::<Untracked>()` both panic with the same untracked-type message.
19. **Composes with `Phase::parallel()` for pending reads.** Under `.parallel()` every system in the phase sees the same `pending` snapshot (writes from prior phases, not from sibling parallel systems). Assert a parallel phase's `pending().changed::<C>()` reads return exactly the prior-phase writes, regardless of mode.
20. **Tracking is opt-in: untracked types impose no per-entity cost.** Implicitly enforced by the storage shape (no entry in `per_component`). Skip as a behavioral test; covered by code review.

**Recommendation:** new file `tests/it-lifecycle-events.rs` for tests 2–19 (plus 5b). Test 1 is the existing suite continuing to pass. Test 20 is implicit in the storage shape; skip.

### D12 — Naming

Public API names need to land before plan; bikeshed-style discussion below.

- **Query filters (previous-tick window):** `.added::<C>()`, `.changed::<C>()`. Both consume `self`, return `Self`, mirror existing `.with` / `.without` shape.
- **World accessors (previous-tick window):** `world.removed::<C>()`, `world.despawned()`, `world.spawned()`. Each returns `impl Iterator<Item = EntityId> + '_`. (`removed` is per-type, `spawned` / `despawned` are entity-level.)
- **Intra-step window** (see D13): `world.pending() -> PendingEvents<'_>` and `query().pending() -> PendingQuery<'_>`, each exposing the same shape of read methods but against the `pending` buffer.
- **Tracking opt-in:** `world.track::<C>()` (no return) and builder `World::with_tracked::<C>(self) -> Self`. Alternative: `track_changes::<C>()` for clarity, but `track` is short and the verb is unambiguous given the context.
- **Tick boundary:** `world.flush_events()` performs the swap-and-clear (publishes `pending` and resets it). Called automatically at the start of every `Schedule::step`; available publicly for direct-`Phase::step` callers and tests. Alternative names considered: `advance_tick` (overloaded — implies time), `publish_events` (asymmetric with the also-clears side), `swap_events` (implementation detail leaks). `flush_events` matches the std `BufWriter::flush` precedent — "make pending state observable."
- **Internal types:** `ChangeLog`, `ChangeLogBuffer`, `ComponentEvents` — all `pub(crate)`, all in a new module `src/change_log.rs` (or inline at the bottom of `src/world.rs` if it stays small; ~80 lines is the rough estimate). Naming follows the framework's existing "minimum surface" pattern.
- **Public wrapper types:** `PendingEvents<'w>` and `PendingQuery<'w>` — both shallow references into the world / query, both `pub`. Stored in `src/change_log.rs` next to their backing buffers, or alongside `World` / `Query` respectively (TBD in plan).

**Recommendation:** as above. `track` over `track_changes` for brevity (single-method noise level matters; the method is going to appear in every consumer's setup code). `pending` over `unflushed` / `incoming` / `live` — short, matches the internal buffer name, and the symmetry with the implementation reduces cognitive load.

### D13 — Intra-step visibility API (Shape B, namespaced)

Per the request to expose intra-step reads in this feature (evolution sim has a same-tick consumer in mind), the bare read methods stay bound to `published` (previous-tick events) and a namespaced sibling surface reads `pending` (this-tick events so far). This keeps the common cross-tick case short and forces the same-tick case to be explicit at the call site.

**Shape:**

```rust
// Cross-tick (existing in D1):
for e in world.query().with::<Microbe>().changed::<Position>() { ... }
for e in world.removed::<Position>() { ... }

// Intra-step (new in D13):
for e in world.query().with::<Microbe>().pending().changed::<Position>() { ... }
for e in world.pending().removed::<Position>() { ... }
```

`World::pending(&self) -> PendingEvents<'_>` returns a thin reference type carrying `&World`; methods on it (`removed::<C>`, `despawned`, `spawned`) read from `pending` instead of `published`. Otherwise identical to the bare methods (same return type, same panic-on-untracked semantics).

`Query::pending(self) -> PendingQuery<'_>` returns a thin wrapper around the in-progress `Query`. Its methods (`added::<C>`, `changed::<C>`) push a "filter against pending" predicate into the query and return `Query<'w>` — so chaining back into `into_iter()` works identically.

**Semantic contract:**

- Bare reads (`changed`, `added`, `removed`, `despawned`, `spawned`) ↔ `published` ↔ "previous tick."
- `pending().*` reads ↔ `pending` ↔ "this tick so far, up to whatever phase is currently running."
- The two windows are disjoint by construction — `published` and `pending` are separate buffers. A consumer that wants both windows reads both APIs and unions the result client-side. (No `combined()` accessor; that would re-introduce the double-processing ambiguity from Shape A.)
- `pending` reads reflect writes from every phase that has already finished apply in this tick, and *no* writes from systems still running in the current phase (writes go into `pending` only during the post-reduce serial apply step). Today phase order within a `Schedule` is fixed (registration order), so consecutive ticks produce the same `pending` snapshot at the same phase boundary; a future feature that reorders phases or adds schedule-level parallelism would break that — flagged here so it stays in mind.

**Composition with `Phase::parallel()`:** under `.parallel()` the phase's systems all run concurrently and *all* see the same `pending` snapshot — namely, the writes from every *prior* phase in the schedule, but not the writes from any other system in the same parallel phase (which haven't run apply yet). This is consistent with how cross-tick reads work under parallel: every system sees the same `published`. The mental model: writes become observable in `pending` only after apply, which is serial regardless of `.parallel()` setting.

**Why namespaced over a separate verb set** (`changing` / `adding` / `removing`):

- Namespaced reuses the existing read vocabulary — the user doesn't memorize a second set of verb names with subtly different tenses.
- The namespace word (`pending`) is the same word as the internal buffer, so anyone reading the framework code sees a 1:1 mapping between the API and the storage.
- The accessor pattern (`world.pending().removed::<C>()`) makes the window explicit and visually distinct at the call site — the same way `world.resource::<R>()` makes resource access visually distinct from component access.

**Recommendation:** Shape B with namespaced accessors as drafted above. Adds five new methods (three on `PendingEvents`, two on `PendingQuery`) plus the two accessor methods (`World::pending`, `Query::pending`) and the two wrapper types. No change to bare read semantics.

## Sequencing notes / risk

Bounded feature. No new traits, no public-trait reshape, no parallelism story to ratify. The work is:

1. New `pub(crate)` `ChangeLog` on `World` holding two `ChangeLogBuffer`s (`published` and `pending`), plus `HashSet<TypeId>` of tracked types.
2. New `World::track::<C>()` + builder `World::with_tracked::<C>()`, and `World::flush_events()` (swap + clear in place).
3. `Schedule::step` calls `world.flush_events()` once at the start of each step (before the first phase runs).
4. `Phase::step`'s apply loop writes transitions into `pending` for tracked types — 4 `HashSet::insert` call sites (one per transition kind, conditional on tracked).
5. New `World::removed::<C>()`, `World::despawned()`, `World::spawned()` reading from `published` and returning `impl Iterator<Item = EntityId> + '_`. Untracked-type reads on `removed` panic.
6. New `Query::added::<C>()` and `Query::changed::<C>()` filters: each pushes a `(TypeId, EventKind)` predicate carrying the source buffer (published or pending). `QueryIter` intersects matched entities with the matching set from the named buffer. Untracked-type filter constructors panic.
7. New `PendingEvents<'_>` wrapper + `World::pending()` accessor; new `PendingQuery<'_>` wrapper + `Query::pending()` accessor. The pending-side read methods are thin redirects through the same predicate machinery as step 5/6, parameterized to read from `pending` instead of `published`.

**Risk:** low. No safety story to relitigate; no order-independence question (events are sets); no parallelism interaction (proven in D8). Performance impact is bounded to "per-tracked-type-per-tick bookkeeping cost," which the user controls via opt-in. The only behavior change to existing code paths is the new `Schedule::step` flush call and the apply-side event writes — both are structurally invisible to consumers that never call the event read APIs (no end-state difference; only a small constant overhead from clearing the always-tracked spawn/despawn sets and from one pre-apply presence check per resolved component group).

**Public API delta:**

- **New on `Query`:** `.added::<C>()`, `.changed::<C>()`, `.pending() -> PendingQuery<'_>`.
- **New on `World`:** `.track::<C>()`, `.with_tracked::<C>()`, `.flush_events()`, `.removed::<C>()`, `.despawned()`, `.spawned()`, `.pending() -> PendingEvents<'_>`.
- **New public types:** `PendingEvents<'w>` (carries `&World`, exposes `removed`/`despawned`/`spawned`), `PendingQuery<'w>` (wraps a `Query`, exposes `added`/`changed` that return `Query<'w>`).
- **New in prelude:** `PendingEvents` and `PendingQuery` re-exported alongside `Query` and `World`.
- **Changed:** `Schedule::step` calls `world.flush_events()` at the start of each step — observable only if a consumer reads events; no existing signature changes.
- **Unchanged:** every system / reducer / proposal / phase type and trait. The feature is purely additive at the public boundary.

**Internal delta:**

- New `pub(crate)` `ChangeLog`, `ChangeLogBuffer`, `ComponentEvents` structs (one new module `src/change_log.rs`).
- Two new `World` fields: `change_log: ChangeLog` and `tracked: HashSet<TypeId>`.
- `Phase::step`'s apply loop gains 4 `HashSet::insert` call sites (one per transition kind, conditional on tracked).
- `Schedule::step` gains a single `world.flush_events()` call at the start.
- `Query` gains a filter list (tagged with target buffer + event kind + type id) so the same `QueryIter` code path can intersect against either buffer.

## What `plan.md` will contain

Assuming recommendations stand, `plan.md` lays out:

1. **`ChangeLog` skeleton + `World` opt-in + `flush_events`.** Add `pub(crate)` `ChangeLog`, `ChangeLogBuffer`, `ComponentEvents` structs in a new `src/change_log.rs`. Add `change_log: ChangeLog` and `tracked: HashSet<TypeId>` fields to `World`. Add `World::track::<C>()`, builder `World::with_tracked::<C>()`, and `World::flush_events()` (swap + clear in place). No reads yet, no writes yet — pure plumbing. One commit; ends green.
2. **`Phase::step` writes events into `pending`.** In the apply loop, for each tracked transition kind, insert into the right set on `pending`. Same for spawn/despawn proposals. Writes are unobservable from the public API until step 4 lands. One commit; ends green.
3. **`Schedule::step` calls `flush_events` at start.** One extra line; no other change. Existing tests pass — nothing reads events, so the swap is a no-op end-state-wise. One commit; ends green.
4. **Previous-tick reads (bare API).** `World::removed::<C>()`, `World::despawned()`, `World::spawned()` reading from `published`; `Query::added::<C>()`, `Query::changed::<C>()` filters intersecting against `published`. Panic in `removed` and in the query filter constructors when the type isn't tracked. One commit.
5. **Intra-step reads (pending API, D13).** `PendingEvents<'_>` and `PendingQuery<'_>` wrapper types; `World::pending()` and `Query::pending()` accessors. The pending-side read methods reuse the predicate machinery from step 4, parameterized to read from `pending`. Same panic semantics. Prelude re-export of the two new types. One commit.
6. **Tests.** New `tests/it-lifecycle-events.rs` covering D11's tests 2–19 (including the intra-step and disjoint-windows tests 16–19). One commit.
7. **Doc pass.** Documentation for the new `World` / `Query` methods + wrapper types + tracking opt-in + the `Schedule::step` flush contract + the two-windows model (bare = published / previous tick; `pending()` = intra-step). Cross-reference between the two windows so users understand they're disjoint. Note the `World::track::<C>` requirement. One commit.

Each step ends green under `cargo test`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, and `cargo fmt --check`.
