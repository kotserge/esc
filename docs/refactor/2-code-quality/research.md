# Refactoring - Research: Code-Quality Sweep

## Goal of this pass

Behavior-preserving cleanup. After it:

- No copy-pasted invariant: the first-panic-wins collector and the typed-column downcast
  each live in exactly one place (§2, §3).
- The raw `ComponentId` field stops leaking as `id.0 as usize` / `1u64 << id.0` across five
  files — the "id → slot / mask" intent is named (§1).
- Type-erasure downcast panics speak with one voice (`expect("BUG: …")`) (§4).
- The two largest near-identical code families — `ErasedMut1..4` and the `Changes`/`Proposals`
  unordered bag — are single-sourced through a macro, without changing any public signature
  (§5, §6).
- Read-only phases stop allocating a `String` (and the spawn loop stops allocating a
  `Vec<TypeId>` when nothing is tracked) per step (§7, §8).
- The crate-root and prelude re-export surfaces stop disagreeing — `esc::StepReport` resolves
  like every other public type — and no internal repo path renders in user-facing docs
  (§11, §12).
- Every `README.md` example compiles and runs (registration threaded through, a Registration
  section added), and a gate keeps it from silently drifting again (§13).

Every step is observably a no-op: same public API, same panics, same results. The lint gate
is already clean, so the success criterion is "the diff reads better and the tests are
unchanged," not "clippy goes quiet."

## Non-goals

- **Any observable behavior change.** No new/removed panics, no signature changes, no timing
  guarantees. (§7/§8 remove allocations whose only effect is allocation.)
- **The per-step pipeline allocations** (`buckets` / `seen` / `group_at` / `reducer_by_id`,
  description §10). That is perf work with a measurement obligation; it belongs to
  `docs/migration/2-write-pipeline-bucketing/` and `docs/idea/3-component-storage-performance/`,
  not a behavior-only sweep.
- **Relaxing the public bag contracts.** The §6 macro must reproduce `Changes` / `Proposals`
  method-for-method (no `Index`, no `sort`, no `Deref`); it is a refactor of the impls, not a
  redesign.

## Guiding principle

Carry forward the API-surface discipline from `docs/refactor/1-structure/`: internals stay
closed, the public surface does not move. Concretely for this pass:

- New helpers (§1 `ComponentId::index`/`mask`, §2 `collect_or_resume_first_panic`, §3
  `typed_column_mut`) are private — `pub(crate)` at most, no re-exports.
- The §5/§6 macros are crate-private and expand to the **same** items that exist today; a
  `cargo public-api`-style diff of the crate root and prelude is empty.
- Each step lands green under `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo doc` (warnings denied), and `cargo test`, and is one commit.

## In scope — mechanical, no decision needed

These land as-is unless a note below redirects them.

| description.md § | Item | Why it's safe |
|---|---|---|
| §2 | Extract `collect_or_resume_first_panic<T>` | Identical 11-line block in two private fns; pure lift. |
| §3 | Extract `World::typed_column_mut::<C>` | Copy-pasted downcast+`expect` in two methods; pure lift. |
| §4 | `Resources` `.unwrap()` → `.expect("BUG: …")` | Message-only change on an already-infallible downcast. |

## Out of scope (deferred)

- **description §10 — per-step pipeline allocations.** Perf track; needs benches.
- **description §9 — test-side `last_write_wins` duplication.** See D5; recommendation is to
  leave it.

## Open decisions

A recommendation is offered for each; reply inline with `Note:` before `plan.md`.

### D1 — `ComponentId` accessors: add `index()` / `mask()`, or leave the raw field?

`ComponentId(pub(crate) u16)` is consumed as `id.0 as usize` (18 sites) and `1u64 << id.0`
(6 sites) across `world.rs`, `phase.rs`, `query.rs`, `change_log.rs`.

- **Option A — Add two private methods** `index(self) -> usize` and `mask(self) -> u64`, and
  replace all 24 sites. Names the intent; the `record_despawn_events` bit-loop reads in domain
  terms.
- **Option B — Leave `id.0` as-is.** The raw field is `pub(crate)`; the casts are obvious in
  context. Zero churn.

**Recommendation: A.** 24 sites is past the threshold where the cast is noise; centralizing it
also means a future widening of the signature word (the `MAX_COMPONENTS` note already
anticipates this) touches `mask()` once instead of six call sites. Open to a different method
name than `index`/`mask` if either reads better to you.

### D2 — `ErasedMut1..4`: collapse with a declarative macro?

`src/erased.rs:195-506` — four ~55-line blocks differing only in arity (1–4 resource tuples).

- **Option A — `macro_rules! impl_erased_mut`** generating the struct, `new`, `Sealed`,
  `TYPE_IDS`, the `ErasedMutSystem` impl, and the `IntoErasedMutSystem` impl per arity. ~220
  lines → macro + 4 invocations. Behavior identical; the macro is crate-private.
- **Option B — Leave the four blocks.** They are stable and well-tested; a macro is harder to
  step through in a debugger and trades line-count for a layer of indirection.

**Recommendation: A**, but as its own reviewable commit, because this is the load-bearing
parallel-mut path. The macro should expand to byte-for-byte the current items (verifiable by
diffing `cargo expand` against today's source) so the only risk is the macro definition
itself, which the existing `it-mutable-resources` / `it-parallel-systems` suites cover. If the
expansion isn't a clean 1:1, fall back to B.

### D3 — `Changes<C>` / `Proposals`: share impls via a `unordered_bag!` macro?

Both are `{ items: Vec<T> }` with the same ten-ish impls and the same documented contract.

- **Option A — `macro_rules! unordered_bag!(Type, Item)`** generating `new` / `push` /
  `extend` / `len` / `is_empty` / `iter` / `Default` / `IntoIterator`×2 / `FromIterator`. Each
  type keeps its own `struct` + doc comment; only the impls are generated. Public signatures
  unchanged.
- **Option B — Leave both.** They are public types whose duplication is "honest" — each reads
  top-to-bottom without chasing a macro, and they may diverge later (e.g. `Proposals` could
  grow a `Spawn`-only fast path).

**Recommendation: A, weakly.** The dedup is real and the macro is simple, but the win is
smaller than §5 and the divergence argument in B is plausible. If you expect these two to grow
apart, B is the better call — flag your intent and I'll follow it.

Note: Option B — keep `Proposals` and `Changes` as they are for now; the `unordered_bag!` macro
is not pursued in this pass.

### D4 — §7 + §8 (hot-path allocations): fix in this behavior-only pass, or send to the perf track?

Both remove an allocation whose only effect is the allocation: the read-only-phase `String`
(§7) and the untracked-spawn `Vec<TypeId>` (§8). Neither needs a benchmark to justify — they
are unobservable — unlike the §10 pipeline allocations, which do.

- **Option A — Fix here.** They are small, behavior-equivalent, and fit "remove needless
  work." No measurement obligation because there is no behavior or API change to defend.
- **Option B — Move to a perf/migration item.** Keep this pass purely structural and let the
  perf track own anything allocation-related, with before/after benches.

**Recommendation: A.** The repo reserves `migration/` for changes that close a loop with
*measurement* (the four-file shape exists for exactly that). §7/§8 have nothing to measure —
the allocation is removable with a guard and the result is identical — so they are cleanups,
not migrations. §10 stays in the perf track precisely because it does carry a measurement
obligation.

### D5 — §9 test-reducer duplication: dedupe how, given the crate has *no* built-in reducer?

The repeated `lww_position` is a per-type `Reducer`. It is **not** the crate's
`DefaultStrategy::LastWriteWins`: the strategy is a fallback (`with_default_strategy`) whose
`into_last()` logic lets a trailing `Remove` win, whereas the test reducer ignores `Remove`;
and the lifecycle tests register a reducer on purpose, to drive the `reducer_by_id` path rather
than the default-strategy fallback. The crate deliberately ships no built-in reducer, so there
is nothing public to call instead.

- **Option A — Leave it.** Self-contained integration tests are this repo's norm; the helper is
  three lines and a `tests/common/` module can't reach the doctests anyway.
- **Option B — `tests/common/mod.rs`** with a shared `last_write_wins`. Dedupes the integration
  tests only; doctests still each define their own.
- **Option C — Ship a public `last_write_wins` reducer** (or make `DefaultStrategy::LastWriteWins`
  usable as a per-type reducer). The real dedup — tests, doctests, *and* user code collapse onto
  one definition. But it is a **public-API addition that reverses the "no built-in reducers"
  stance**, so it is a design decision, not a behavior-preserving cleanup.

**Recommendation: A for this pass, and split C out as its own `idea/` (or `feature/`) item.**
This sweep is behavior-preserving; C adds public surface and overturns a documented stance, so
it does not belong here. C is the genuinely interesting question your "doesn't the crate define
a LWW?" raises — worth capturing as a shelved idea (the `DefaultStrategy` already *has* the
logic; the question is whether to expose it as a `Reducer` and what its `Remove` semantics
should be), but on its own track. B is not worth it — it covers only half the call sites.

### D6 — `lib.rs` re-export drift: how to fix the `StepReport` asymmetry?

The crate-root `pub use` list and the prelude list are duplicates that have already drifted —
the prelude carries `StepReport`, the crate root does not (description §11).

- **Option A — Single source of truth.** Keep the explicit list in `prelude`, and make the
  crate root re-export it: `pub use prelude::*;`. The crate root then automatically gains
  everything the prelude has (including `StepReport`), the two can never drift again, and there
  is no self-referential glob (the crate root globs the prelude, not vice-versa).
- **Option B — Fix the line, keep two lists.** Add `StepReport` to the crate-root `report`
  line so the two lists match. Minimal diff, but the duplication remains and can re-drift the
  next time a type is added.

**Recommendation: A.** It fixes the bug and removes the duplication that caused it in one
move. The only behavior change is that `esc::StepReport` starts resolving — additive, and the
correct outcome, since `StepReport` is a type users legitimately name. (If you'd rather the
crate root stay an explicit hand-curated list for readability, B is fine — but then it's worth
a one-line doc-test asserting the two surfaces agree.)

### D7 — Internal task-id jargon in doc comments: scrub how widely?

13 doc comments reference internal artifacts ("feature 10", "idea-3 D2b", "D12", "feature 4
D16", a `docs/...` path). Exactly one renders in user-facing docs: `Phase::step`'s `docs/...md`
citation (description §12); the rest are on `pub(crate)`/private items.

- **Option A — Fix only the public leak.** Reword the one `Phase::step` sentence to drop the
  repo path; leave the `pub(crate)`/private references as maintainer traceability.
- **Option B — Scrub everything.** Remove all internal task ids from every doc comment, public
  and internal.

**Recommendation: A.** The internal references are deliberate — refactor/1 D13 added them as a
design-record trail, and they help a maintainer jump from code to the doc that explains it.
They cost nothing because they never render publicly. Only the user-facing leak is a defect.
B would erase useful provenance to fix a problem that only exists on one line.

### D8 — `README.md` content: thread registration through every example?

The README predates mandatory registration (description §13); its headline examples panic.

- **Option A — Full content pass.** Add a **Registration** concept section (components must be
  registered up front; the 64-type ceiling; the set is fixed at build time), thread
  `.register::<C>()` / `.with_component::<C>()` through every example, and fix the two stale
  prose lines (§13: the "no trait to implement" caveat and `docs/feature/*` → `docs/`).
- **Option B — Minimal patch.** Add registration only to the examples that panic at runtime
  (Entities, the worked example, Lifecycle), leave the illustrative blocks and prose.

**Recommendation: A.** A reader copies the illustrative blocks too; teaching the setup without
registration is the same defect whether or not that particular snippet happens to call `.step()`.
The Registration section is the missing concept that ties them together, and it is the first
thing a new user hits in practice. This is content-only and mechanical once the shape is agreed.

### D9 — Gate the README so it can't silently re-drift?

The README compiles nowhere today — the root cause of this whole item.

- **Option A — Crate-level front page.** `#![doc = include_str!("../README.md")]` on `lib.rs`,
  so the README *is* the crate's docs.rs landing page and every block is a real doctest. Highest
  value, but couples crate docs to the README and requires converting the reference-style links
  (`[`World`]: src/world.rs`) to intra-doc links (`crate::World`) or they're dead on docs.rs.
- **Option B — Hidden gating module.** `#[doc = include_str!("../README.md")] mod readme {}`
  (hidden / `#[cfg(doc)]`) in `lib.rs`, so `cargo test --doc` compiles the blocks but the README
  does **not** replace the crate front page. The existing explicit-URL links stay as plain links
  (rustdoc doesn't resolve them, so no `-D warnings` breakage). Gates the examples with minimal
  collateral.
- **Option C — Fix content only, no gate.** Cheapest now; guarantees the next feature re-breaks
  it exactly as feature 10 did.

**Recommendation: B.** It buys the durable gate — every README example becomes a doctest that
`cargo test` runs — without the link-rewriting churn of A, and the crate is unpublished (0.1.0,
working title) so the docs.rs front-page benefit of A isn't pressing yet. Promote to A if/when
the crate is published. C is a non-starter given the whole finding is "it drifted because nothing
checked it." Note that B obligates the §13 examples to actually compile, which is the point — a
few will need hidden `# world.register::<…>();` lines and `# fn main()` wrappers.

Note: Option A — make the README the crate front page via `#![doc = include_str!("../README.md")]`
on `lib.rs`. This pulls in two extra pieces of work beyond B, both now in scope:
- **Link conversion.** The reference-style definitions at the bottom of the README
  (`[`World`]: src/world.rs`, etc.) point at relative source paths that are dead on docs.rs.
  Convert them to intra-doc links (`[`World`]: crate::World`, …) so they resolve and are
  validated under `cargo doc -D warnings`. (These aren't flagged by `broken_intra_doc_links`
  today only because they carry explicit URLs — i.e. they're silently broken, not checked.)
- **Crate-doc reconciliation.** The README's `# ECS Framework` H1 becomes the docs.rs landing
  page, so the existing `//!` overview in `lib.rs:1-9` is either replaced by the include or
  trimmed to avoid duplicating the README intro. `plan.md` decides replace-vs-prepend; default
  is to replace the prose `//!` with the `#![doc = include_str!]` so there is a single source.

## Sequencing notes / risk

- §1–§4 are independent and order-free; doing §1 first means §2/§3 are written against the new
  `index()` accessor from the start (one fewer follow-up edit).
- §5 (ErasedMut macro) and §6 (bag macro) are independent of each other and of §1–§4. §5 is the
  one with real risk surface — isolate it in its own commit and lean on the existing
  mutable-resource / parallel suites.
- §7 and §8 are last and trivial; they touch `Phase::step` and `World::lock_resources`, both
  also touched by nothing else here, so no ordering constraint.
- Nothing in this pass is observable downstream, so unlike refactor/1 there is no "do it before
  users exist" urgency — the only cost of deferring an item is that the duplication lingers.

## What `plan.md` will contain

Assuming the recommendations stand:

1. §1 — `ComponentId::index` / `mask`, replace all 24 sites.
2. §2 — extract `collect_or_resume_first_panic`.
3. §3 — extract `World::typed_column_mut`.
4. §4 — `Resources` downcast `expect("BUG: …")`.
5. §5 — `impl_erased_mut!` macro (own commit).
6. §6 — *dropped: D3 = B, `Changes` / `Proposals` stay as they are.*
7. §7 — guard `lock_resources` on non-empty `mut_resources`.
8. §8 — guard the spawn `type_ids` collect on `tracked_mask != 0`.
9. §11 — `lib.rs` re-export single-sourced; `esc::StepReport` resolves (pending D6).
10. §12 — reword `Phase::step`'s `# Consistency` note to drop the repo-path citation (pending D7).
11. §13 — README content pass (D8) plus the gating mechanism (D9 = **Option A**), landed
    together so the rewritten examples are verified by `cargo test` in the same commit. Under
    Option A this step also: (a) converts the reference-style `src/*.rs` link definitions to
    intra-doc links (`crate::World`, …); (b) adds `#![doc = include_str!("../README.md")]` to
    `lib.rs`, reconciling it with the existing `//!` overview (default: replace the prose `//!`).

Each step is one commit and leaves `cargo fmt --check`, `cargo clippy --all-targets -- -D
warnings`, `cargo doc` (warnings denied), and `cargo test` green. §9 and §10 (description) are
recorded as out-of-scope and do not appear in the plan.
