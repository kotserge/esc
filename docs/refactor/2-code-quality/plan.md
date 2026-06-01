# Refactoring - Plan: Code-Quality Sweep

Concrete steps implementing the decisions from `research.md`. Each step is one commit and ends
green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo doc`
(warnings denied), and `cargo test`. Every step is behavior-preserving — same public API
(except the additive `esc::StepReport`), same panics, same results.

Decisions baked in (from `research.md`):

- **D1**: add `ComponentId::index()` / `mask()`; replace the 24 raw-field sites.
- **D2**: collapse `ErasedMut1..4` with an `impl_erased_mut!` macro (own commit; fall back to
  the four hand-written blocks if `cargo expand` isn't a clean 1:1).
- **D3 = B**: leave `Changes<C>` and `Proposals` as they are — the `unordered_bag!` macro is
  not pursued in this pass.
- **D4**: fix §7 and §8 here (behavior-equivalent, nothing to measure).
- **D5**: leave the test reducers; spin C (a public `last_write_wins` reducer) out as an
  `idea/` item — see Out-of-this-plan.
- **D6 = A**: single source of truth for re-exports — the `prelude` holds the explicit list, the
  crate root becomes `pub use crate::prelude::*;`. `esc::StepReport` starts resolving (additive).
- **D7 = A**: reword only the one user-facing doc leak (`Phase::step`); leave internal
  traceability references on `pub(crate)`/private items.
- **D8 = A**: full README content pass — add a Registration section, thread registration through
  every example, fix the two stale prose lines.
- **D9 = A**: make the README the crate front page via `#![doc = include_str!("../README.md")]`;
  convert reference-style links to intra-doc links; reconcile the existing `lib.rs` `//!`.

Guiding principle (from `research.md`): internals stay closed and the public surface does not
move; new helpers are `pub(crate)` at most, and the macros expand to the items that exist today.

---

## Step 1 — `ComponentId::index()` / `mask()` (D1)

Goal: name the "id → array slot" and "id → bitmask" intent; stop poking `id.0` across five files.

Changes:

- `src/component.rs`: on `ComponentId`, add
  ```rust
  impl ComponentId {
      pub(crate) fn index(self) -> usize { self.0 as usize }
      pub(crate) fn mask(self) -> u64 { 1u64 << self.0 }
  }
  ```
- Replace the 18 `id.0 as usize` indexing sites — `src/world.rs` (`:393,428,444,461,472,482,492,503,523,562,577,591`), `src/phase.rs` (`:330,336,364,528`), `src/query.rs:291`, `src/change_log.rs:108` — with `id.index()` (or `cid.index()`).
- Replace the 6 `1u64 << id.0` sites — `src/query.rs:59,70`, `src/world.rs:152,158,164,259` — with `id.mask()` (e.g. `self.tracked_mask & id.mask() != 0`, `*sig &= !id.mask()`).
- Leave the `trailing_zeros()`-derived `usize` in `record_despawn_events` (`world.rs:540-543`) as-is — it is a bit-scan index, not a `ComponentId` value.

Verify: full gate. Pure mechanical; no behavior change.

---

## Step 2 — Extract `collect_or_resume_first_panic` (§2)

Goal: one definition of the first-panic-wins join policy.

Changes:

- `src/phase.rs`: add
  ```rust
  fn collect_or_resume_first_panic<T>(results: Vec<Result<T, Box<dyn Any + Send>>>) -> Vec<T> {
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
- Replace the duplicated blocks in `run_systems_parallel` (`:582-594`) and `run_reduce_parallel` (`:631-642`) with `collect_or_resume_first_panic(results)`.

Verify: full gate; `it-parallel-systems` covers both call sites (panic-propagation tests included).

---

## Step 3 — Extract `World::typed_column_mut` (§3)

Goal: one definition of the typed-column downcast.

Changes:

- `src/world.rs`: add a private
  ```rust
  fn typed_column_mut<C: Component>(&mut self, id: ComponentId) -> &mut TypedColumn<C> {
      self.columns[id.index()]
          .as_any_mut()
          .downcast_mut::<TypedColumn<C>>()
          .expect("BUG: column type mismatch")
  }
  ```
- Rewrite `insert` (`:426-435`) and `remove` (`:442-453`) to call it, then `.insert(...)` / `.remove_typed(...)` on the result.

Verify: full gate. Behavior identical (uses the new `index()` from Step 1).

---

## Step 4 — `Resources` downcast `expect("BUG: …")` (§4)

Goal: one voice for type-erasure invariant violations.

Changes:

- `src/resource.rs:24` and `:43`: `.downcast::<R>().unwrap()` → `.downcast::<R>().expect("BUG: resource type mismatch")`.

Verify: full gate. Message-only change on an already-infallible path.

---

## Step 5 — `impl_erased_mut!` macro (D2)

Goal: collapse the four near-identical `ErasedMut*` blocks.

Changes:

- `src/erased.rs`: introduce a `macro_rules! impl_erased_mut` that, given the wrapper name and the per-arity resource type params + tuple positions, generates: the struct + `PhantomData` marker, `new`, `sealed::Sealed`, the `TYPE_IDS` const, the full `ErasedMutSystem` impl (`take_resources` / `run_taken` / `put_back` / `resource_type_ids`), and the matching `IntoErasedMutSystem` impl. Invoke it for arities 1–4.
- Delete the four hand-written blocks (`:195-506`); keep `take_or_panic`, `sealed`, the `ErasedMutSystem` trait, and `IntoErasedMutSystem` trait definitions as-is.

Verify: full gate, **plus** `cargo expand --lib erased` diffed against the pre-step source to confirm a 1:1 expansion (the D2 safety check). `it-mutable-resources` and `it-parallel-systems` exercise arities and panic-cleanup. Fall back to the hand-written blocks if the expansion isn't clean. Own commit.

---

## Step 6 — Skip the resource lock on phases with no `&mut R` (§7 / D4)

Goal: stop allocating a `String` per step on read-only phases.

Changes:

- `src/phase.rs:275`: guard the lock — `if !self.mut_resources.is_empty() { world.lock_resources(&self.name, &self.mut_resources); }`. Leave `world.unlock_resources()` unconditional (`None → None` is a no-op).

Verify: full gate. Behavior-equivalent — `assert_unlocked` only panics for a declared resource, which an empty set never holds. `it-mutable-resources` confirms the lock still fires when a mut system *is* present.

---

## Step 7 — Don't build the spawn `type_ids` vector when nothing is tracked (§8 / D4)

Goal: drop a per-spawn `Vec<TypeId>` allocation in the untracked case.

Changes:

- `src/phase.rs:485-489`: only build `type_ids` when `world.tracked_mask != 0`; otherwise pass `&[]` to `record_spawn_events` (which already no-ops per type). Keep the capture-before-spawn ordering.

Verify: full gate. `it-lifecycle-events` confirms spawn `added` events still fire when tracking *is* on.

---

## Step 8 — Single-source the re-exports; `esc::StepReport` resolves (D6 = A)

Goal: kill the crate-root/prelude duplication that let `StepReport` drift out of the crate root.

Changes:

- `src/lib.rs`: keep the explicit `pub use` list **inside** `pub mod prelude { … }` (it already carries `StepReport`). Replace the crate-root block (`:26-38`) with a single `pub use crate::prelude::*;`.
- Net effect: the crate root gains everything the prelude exports, including `StepReport`; the two surfaces can no longer disagree.

Verify: full gate. Add a one-line assertion that the surface is reachable — e.g. a doctest or test naming `esc::StepReport` and `esc::World` directly. Existing crate-root imports in tests/examples keep working.

---

## Step 9 — Reword the one public-doc internal-path leak (D7 = A)

Goal: no repo-relative path renders on docs.rs.

Changes:

- `src/phase.rs:244-249`: in `Phase::step`'s `# Consistency` section, drop the trailing "see `docs/feature/4-mutable-resources/research.md` D16" and state the behavior directly (e.g. "…may still leave component state half-applied (a known limitation of the reduce/apply pass)."). Leave every other internal reference (the `pub(crate)`/private-item jargon) untouched.

Verify: full gate, including `cargo doc -D warnings`. No code change.

---

## Step 10 — README content pass + intra-doc links (D8 = A, link half of D9)

Goal: every example shows registration and is correct; links are docs.rs-ready. (Not yet gated — Step 11 flips the gate.)

Changes:

- `README.md` content:
  - Add a **Registration** concept section (after Components / before World, or alongside World): components must be registered up front via `World::register::<C>()` / `with_component::<C>()`; the set is fixed at build time; reading/writing/querying/tracking an unregistered type panics; ≤ 64 types per world.
  - Thread `.register::<C>()` / `.with_component::<C>()` into every example that spawns, tracks, or queries — explicitly the Entities (`:57-66`), worked example (`:193-247`), and Lifecycle (`:381`, `:392-394`) blocks, and the illustrative System/Query/Default-Strategy blocks.
  - `:28`: add the registration caveat to the "no trait to implement" sentence.
  - `:439`: `docs/feature/*` → `docs/`.
  - Optionally add a short instrumentation note (`instrumented` / `with_metric` / `StepReport`) since the file is open (coverage, not drift).
- `README.md` links (`:441-455`): convert the reference-style `[`X`]: src/foo.rs` definitions to intra-doc links — `[`World`]: crate::World`, `[`Schedule::step`]: crate::Schedule::step`, `[`Changes<C>`]: crate::Changes`, etc.

Verify: full gate. (The README still isn't compiled here, so this commit is green under the existing gates; the examples get *verified* in Step 11.)

---

## Step 11 — Gate the README as the crate front page (gate half of D9 = A)

Goal: the README becomes docs.rs's landing page and every example becomes a doctest, so it can't silently re-drift.

Changes:

- `src/lib.rs`: add `#![doc = include_str!("../README.md")]` and reconcile with the existing `//!` overview (`:1-9`) — default is to **replace** the prose `//!` so the README is the single source; keep any `//!` lines the README doesn't cover.
- Make every README ```rust block compile as a doctest: add hidden `# world.register::<…>();` lines and `# fn main() { … }` wrappers where needed; mark a block `no_run` / `ignore` only if it genuinely can't run (none expected — the parallel/conditional blocks build phases without stepping; the lifecycle blocks iterate empty sets).

Verify: full gate. `cargo test` now compiles+runs the README doctests; `cargo doc -D warnings` validates the intra-doc links from Step 11. If a link or example fails, fix it here — this is the step that surfaces it. Update the `cargo doc` note in `CLAUDE.md` if the gate wording needs it.

---

## Out-of-this-plan items

- **D5 / C — a public `last_write_wins` reducer.** Spin out as `docs/idea/N-builtin-lww-reducer/description.md`: the use case (tests, doctests, user code share one definition), the open question (expose `DefaultStrategy::LastWriteWins` as a `Reducer`, and what its `Remove` semantics should be — the strategy honors a trailing `Remove`, the test reducers ignore it), and why it's shelved (reverses the documented "no built-in reducers" stance; needs a real consumer). Not part of this behavior-preserving sweep.
- **description §9 — test-reducer duplication.** Left as-is (D5 = A).
- **description §10 — per-step pipeline allocations.** Stays with the perf/migration track (`docs/migration/2-write-pipeline-bucketing/`, `docs/idea/3-component-storage-performance/`); needs benches.

## Sequencing rationale

Steps 1–4 are the cheap mechanical wins; Step 1 lands first so Steps 2/3 are written against the
new `index()` accessor. Step 5 is the `impl_erased_mut!` de-duplication, isolated in its own
commit for the `cargo expand` 1:1 check. Steps 6–7 are the behavior-equivalent micro-cleanups.
Steps 8–9 are the in-crate doc fixes. Steps 10–11 are the README: content + links land first
(green under existing gates), then the gate flip verifies them — splitting keeps each commit
green and isolates the moment the README starts being compiled.

Each step ends green. One commit per step.
