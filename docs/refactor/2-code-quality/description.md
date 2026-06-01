# Refactoring - Description: Code-Quality Sweep

A pass over `src/` looking for smells, outdated idioms, duplicated logic, and quick-win
refactors — the things `cargo clippy --all-targets -- -D warnings` does **not** catch (the
lint gate is already clean, and idiom-wise the code is current: edition 2024, let-chains,
`Box::<T>::default()`, no `match … { Some => true, None => false }` antipatterns).

Everything here is **behavior-preserving**. The findings are grouped: cheap mechanical wins
first (they sharpen the sites the later items touch), then the two larger de-duplications,
then two behavior-equivalent hot-path cleanups, then items noted but deliberately deferred.
Every item names its sites so the diff is bounded.

## 1. `ComponentId` accessors: `index()` and `mask()`

`ComponentId(pub(crate) u16)` (`src/component.rs:18`) is poked at through its raw field
everywhere:

- `id.0 as usize` — **18 sites** indexing `columns` / `per_component` / `buckets` /
  `reducer_by_id` across `world.rs`, `phase.rs`, `query.rs`, `change_log.rs`.
- `1u64 << id.0` — **6 sites** building signature / tracked / query masks across
  `world.rs` (`set_signature_bit`, `clear_signature_bit`, `is_tracked`, `track`) and
  `query.rs` (`with`, `without`).

Two one-line methods centralize the "id → array slot" and "id → bitmask" intent:

```rust
impl ComponentId {
    fn index(self) -> usize { self.0 as usize }
    fn mask(self) -> u64 { 1u64 << self.0 }
}
```

Pure mechanical, internal-only, and it makes the bit-twiddling in `record_despawn_events`
(`src/world.rs:537-547`) read in terms of the domain instead of raw shifts. This is the
highest-touch, lowest-risk item, so it goes first.

## 2. Extract the first-panic-wins result collector

`run_systems_parallel` (`src/phase.rs:582-594`) and `run_reduce_parallel`
(`src/phase.rs:631-642`) contain the **identical** 11-line block: walk `Vec<Result<T, Box<dyn
Any + Send>>>`, push every `Ok`, keep the first `Err`, `resume_unwind` it after the loop.
Extract one generic helper:

```rust
fn collect_or_resume_first_panic<T>(results: Vec<Result<T, Box<dyn Any + Send>>>) -> Vec<T>
```

Isolated, mechanical, and it documents the "first panic wins, rest dropped" policy in one
place instead of two.

## 3. Extract the typed-column downcast in `World`

`World::insert` (`src/world.rs:428-431`) and `World::remove` (`src/world.rs:444-447`) both
spell out `self.columns[id.0 as usize].as_any_mut().downcast_mut::<TypedColumn<C>>()
.expect("BUG: column type mismatch")`. Fold into a private
`typed_column_mut::<C>(&mut self, id: ComponentId) -> &mut TypedColumn<C>`. Small, but it
removes a copy-pasted invariant.

## 4. Align `Resources` downcast panics with the crate convention

`Resources::insert` (`src/resource.rs:24`) and `Resources::remove` (`src/resource.rs:43`)
use bare `.downcast::<R>().unwrap()`. Every **other** type-erasure downcast in the crate (13
sites) carries an `.expect("BUG: …")` message. These two should match, so a violated
invariant produces the same forensic message as everywhere else.

## 5. Collapse `ErasedMut1..4` with a declarative macro

`src/erased.rs:195-506` is four near-identical blocks — `ErasedMut1`, `ErasedMut2`,
`ErasedMut3`, `ErasedMut4`. Each repeats: the struct, `new`, the `sealed::Sealed` impl, the
`TYPE_IDS` const, the full `ErasedMutSystem` impl (`take_resources` / `run_taken` /
`put_back` / `resource_type_ids`), and the `IntoErasedMutSystem` impl. ~220 lines that differ
only in the resource-tuple arity (1–4).

A declarative macro — `impl_erased_mut!(ErasedMut2, (R1, r1, 0), (R2, r2, 1))` or similar —
collapses this to the macro plus four invocations. It is the single largest block of
duplication in the crate. It is also load-bearing and well-tested, so it is the one item that
most wants a reviewed plan before the edit.

## 6. De-duplicate the `Changes<C>` / `Proposals` unordered-bag boilerplate

`Changes<C>` (`src/component.rs:66-130`) and `Proposals` (`src/proposal.rs:71-135`) are the
same newtype: `{ items: Vec<T> }` with identical `new` / `push` / `extend` / `len` /
`is_empty` / `iter` / `Default` / `IntoIterator` (owned **and** `&`) / `FromIterator`. The
documented "unordered bag — no `Index`, no `sort`, no `Deref`" contract is the same for both.

(`ErasedChanges` in `erased.rs` is the deliberately inline-optimized `Empty`/`One`/`Many`
variant — leave it alone.)

A `unordered_bag!(Type, Item)` macro can generate the shared impls while each type keeps its
own definition and doc comment — both stay distinct public types with their own contracts,
only the mechanical impls are shared. This touches the public surface, so the macro must
reproduce the exact same method set and signatures.

## 7. Skip the resource lock on phases with no `&mut R`

`Phase::step` calls `world.lock_resources(&self.name, &self.mut_resources)`
(`src/phase.rs:275`) on **every** step, and `lock_resources` (`src/world.rs:308-313`) does
`phase_name.to_string()` + `self.type_ids.clone()` unconditionally. For a read-only phase
(`mut_resources` empty — Conway, most benches), that is a `String` allocation per phase per
step guarding nothing: `assert_unlocked` only ever panics when a resource is **in** the
locked set, so an empty set is a no-op guard.

Guard the call (`if !self.mut_resources.is_empty()`), leaving `unlock_resources` unconditional
(`None → None` is harmless). Behavior-equivalent — the lock's only observable effect is the
declared-resource panic, which an empty set never triggers — and it removes a per-step
allocation from the documented hot path.

## 8. Don't build the spawn `type_ids` vector when nothing is tracked

The spawn-apply loop (`src/phase.rs:485-489`) collects `bundle.parts.iter().map(|(t, _)| *t)
.collect::<Vec<TypeId>>()` for **every** spawn before calling `record_spawn_events`, even when
`world.tracked_mask == 0` (no component type opted into tracking). `record_spawn_events`
already no-ops per type on the untracked case — the wasted work is the `Vec` itself. Guard the
collect on `world.tracked_mask != 0` (pass `&[]` otherwise). Minor, behavior-equivalent.

## 9. Test-side reducer duplication — noted; real fix is a design decision

A `lww_position` / `lww_velocity` per-type **`Reducer`** (keep the last `Set`, ignore `Remove`)
is redefined in `tests/it-dense-columns.rs:29`, `tests/it-lifecycle-events.rs:20,30`, and a
`lww` appears in the `World::track` doctest. These are *not* redundant with the crate's
`DefaultStrategy::LastWriteWins` (`phase.rs:49`):

- The default strategy is a phase fallback (`with_default_strategy`), used only when a type has
  no registered reducer; its logic is `changes.into_last()`, so a trailing `Remove` yields
  `None`. The test reducers ignore `Remove` (a trailing `Remove` keeps the last `Set`) — a
  genuine semantic difference, not a restatement.
- The lifecycle tests register a *reducer* on purpose, to exercise the `reducer_by_id` path
  rather than the default-strategy fallback. The same files already use the built-in strategy
  where that is the intent (e.g. `it-write-pipeline.rs:76`, `it-lifecycle-events.rs:184`).

The crate ships **no built-in reducer** by design (CLAUDE.md: "There are no built-in reducers").
So a `tests/common/` helper would only share three lines across integration tests (and can't
reach doctests anyway), while the *real* dedup — a public `last_write_wins` reducer that tests,
doctests, and users could all call — is a **public-API addition that reverses that stance**.
That is a design decision for `idea/` or `feature/`, not a behavior-preserving item in this
sweep. Flag only; see research D5.

## 10. Per-step pipeline allocations — out of scope (perf track)

`Phase::step` allocates `buckets`, `seen`, `group_at`, and `reducer_by_id` sized to the
component/column count every step (`src/phase.rs:313-380`). This is the
write-pipeline-balloon territory already owned by `docs/migration/2-write-pipeline-bucketing/`
and `docs/idea/3-component-storage-performance/`, and it needs before/after bench
measurement rather than an eyeball refactor. Explicitly **not** part of this behavior-only
sweep — listed so the boundary is on record.

## 11. `lib.rs` re-export drift: `StepReport` reachable via prelude but not the crate root

`src/lib.rs:26-38` (crate-root `pub use`) and `src/lib.rs:42-54` (the `prelude`) are
verbatim-duplicate 13-line blocks **except one line**: the crate root exports
`crate::report::PhaseReport`, the prelude exports `crate::report::{PhaseReport, StepReport}`.

So `StepReport` — the return type of the public `Schedule::step` — is namable as
`esc::prelude::StepReport` but **not** as `esc::StepReport`. A user who imports types
individually (`use esc::{Schedule, World};`, the crate-root path the docs present as
co-equal with the prelude) cannot name the value their own `.step()` call returns. This is a
real inconsistency, and it is exactly the drift two copy-pasted lists invite — `StepReport`
was added to one block and not the other.

Fix the asymmetry and remove the duplication in one move (see research D6). `StepReport` is a
type users legitimately name (storing a report, writing a `-> StepReport` function), so the
resolution is to make it reachable from the crate root too, not to drop it from the prelude.

## 12. Scrub the one internal repo-path reference that renders in public docs

`Phase::step`'s `# Consistency` section (`src/phase.rs:249`) ends with "see
`docs/feature/4-mutable-resources/research.md` D16." `Phase` and `step` are both public, so
this renders on docs.rs / `cargo doc`, where a reader cannot resolve a repo-relative path or a
"D16" task id. The sentence already states the behavior ("the missing-reducer panic may leave
component state half-applied"); just drop the citation (or soften to "by design").

This is the **only** user-facing leak. Every other internal reference — "feature 10",
"idea-3 D2b", "D12", the `feature 4 D16` on the `pub(crate)` `run_systems_parallel`, the
`docs/...` path in the private `column` module's `//!` — sits on a non-public item and never
renders. Those are maintainer traceability (the design-record convention from refactor/1 D13)
and stay. Likewise the repeated "Panics if `C` was not registered" blocks are standard
per-method rustdoc, not duplication to fix. (See research D7.)

## 13. `README.md` is outdated — it predates mandatory component registration

The `README.md` examples are gated **nowhere** — no `include_str!` doctest, no test harness
compiles them — which is precisely why they have drifted. The README never mentions
`World::register::<C>()` / `with_component::<C>()`, but registration became mandatory in
feature 10: `spawn`, `track`, and `query` all **panic** on an unregistered type. The
consequence is several *runnable* examples that panic against current behavior:

- **Entities** (`README.md:57-66`) — `world.spawn(ComponentBundle::new().with(Position…)
  .with(Velocity…))` panics; neither type is registered.
- **Worked example** (`README.md:193-247`) — the `fn main()` spawn panics for the same reason,
  so the headline end-to-end sample does not run.
- **Lifecycle Events** (`README.md:381` and `392-394`) — `World::new().with_tracked::<Position>()`
  panics; `track` requires a prior `register`.

The illustrative-only blocks (Systems, Query Filters, Default Strategies, Conditional, Parallel)
define a function or build a phase without stepping it, so they don't panic *today* — but they
still teach a setup that omits the required registration call.

Two prose claims are also stale:

- `README.md:28` — "Any `Send + Sync + 'static` type is a component via a blanket impl — there
  is no derive macro and no trait to implement." True about the blanket impl, but now
  misleading: a component must be **registered** before use. Needs the registration caveat.
- `README.md:439` — "the design history lives under `docs/feature/*`." There are now
  `docs/{bug,feature,refactor,test,migration,idea}/`; should read `docs/`.

The content fix is to add a **Registration** concept section and thread `.register::<C>()` /
`.with_component::<C>()` through every example (see research D8). The durable fix is to **gate**
the README so it can't silently drift again (see research D9) — without a gate, the next
feature will re-break it the same way feature 10 did.

(Out of scope as drift, but worth noting: the README does not document the instrumentation
surface — `Schedule::instrumented` / `with_metric` / `StepReport`. That is a coverage gap, not
an inaccuracy; fold it in only if D8 is already opening the file.)

## Suggested ordering

1. §1–§4 in any order — small, mechanical, independent; §1 sharpens the sites the rest touch.
2. §5 and §6 — the two macro de-duplications; each is self-contained.
3. §7 and §8 — behavior-equivalent micro-cleanups; trivial once the rest is in.
4. §11, §12, §13 — documentation fixes; independent of all the above and of each other. §13 is
   the largest and is best gated (D9) in the same commit so it lands verified.
5. §9 stays a note; §10 stays with the perf/migration track; the internal traceability jargon
   in §12 stays as-is.
