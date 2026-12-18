# AGENTS.md

Instructions for coding agents working in this repository.
Explicit instructions in the prompt override this file; the tools (rustfmt, clippy, rustdoc) override any style rule here.

## Project overview

`esc` is an ECS for time-stepped simulations whose distinguishing feature is **proposal-based mutation with per-component reducers**.
The name is a working title, a typo of "ECS" that stuck; not an acronym.

A tick runs the phases of a `Schedule` in order; each `Phase::step` is one cycle:

1. **Collect**: every system reads the same `&World` and returns `Proposals` (`Proposal::set`, `remove`, `spawn`, `despawn`); no system mutates the world.
2. **Bucket**: `Set` and `Remove` proposals are grouped per `(component type, entity)`.
3. **Reduce**: each group goes to the phase's `Reducer<C>` for that type, or to its `DefaultStrategy`, which returns the next value.
4. **Apply**: despawns, then reductions, then spawns, in one serial pass.

`Phase::parallel()` runs the systems and `Phase::parallel_reduce()` the reduction groups on rayon's pool; both are off by default and compose.
`tests/it-conway-game-of-life.rs` is the canonical usage example; read it before changing systems, proposals or scheduling.

Each module's `//!` doc states its contract; this list only places them:

- `world.rs`: `World`, entities, component columns, resources, lifecycle tracking.
- `query.rs`: `Query` filters and iteration (`EntityView`).
- `system.rs`: `System`, `SystemExt::when` predicates.
- `proposal.rs`: `Proposal`, `Proposals`.
- `reducer.rs`: `Reducer<C>`.
- `phase.rs`: `Phase` and its collect, reduce, apply step.
- `schedule.rs`: `Schedule`; `report.rs`: `PhaseReport`, `StepReport`, metric producers.
- `component.rs`, `entity.rs`, `resource.rs`: `Component`, `ComponentBundle`, `Changes<C>`, `EntityId`, `Resource`.
- `column.rs`, `changelog.rs`, `erased.rs`: crate-private storage, lifecycle event buffers and type erasure.

The public API is the crate root, which re-exports exactly `esc::prelude`; modules are private.

## Commands

- Full gate, before proposing a commit: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, `cargo test`
- Single test: `cargo test --test it-conway-game-of-life blinker_oscillates_with_period_two`
- Format: `cargo fmt`

Never relax a check to make it pass; an `#[allow(...)]` carries its reason in a comment on the line above.

## Principles

They hold for code, tests, docs, comments and commit messages.

- **KISS**: the plainest thing that works; flat control flow, standard idioms and libraries; in prose, the fewest words that stay precise.
- **YAGNI**: build for today's callers; no speculative parameters, abstractions, placeholder sections or "future work" notes.
- **DRY**: every fact has one home and everything else references it; duplication beats the wrong abstraction.

## Structure

- Follow the ecosystem: rustfmt, clippy and rustdoc; their settings live in `Cargo.toml`.
- Section banners (`// __ Name _______`: name, then 7 underscores, one blank line above and below) split a file into regions; not inside ordinary functions.
- Blank lines separate the stages within a function.
- Guard clauses first, happy path un-indented, shallow nesting.
- Small units: orchestration is a sequence of single-purpose calls.
- Rule of three: extract on the third occurrence, never for a single caller.
- Named constants or enums instead of magic values; a `match` over a fixed set is exhaustive.
- No bare boolean arguments: an enum, a builder method, or two functions.
- A function's name states its effect; panic messages name the offending type or value and the fix.
- Lower layers never reach up; callers go through public interfaces.
- API surface: if a user can build, observe or consume an item through public constructors and methods, its internals stay closed (variant fields, internal ids, helper modules, type-erasure boxes).

## Comments and docs

- Exactly three kinds of comment: doc comments, section banners, one-line inline comments.
- rustdoc on every non-trivial unit: inputs, output, and `# Panics` stated as conditions; a module's `//!` doc states its contract and its neighbours; a one-line doc is enough when the signature says the rest.
- An inline comment leads a block of at least 3 complex calls whose names and docs do not say what happens, or marks a surprise: a hidden assumption, a gotcha, or a shortcut (`TODO`, `FIXME`, `HACK`).
- A comment over a constant says what its name cannot (units, contract, coupling); no comment restates code.
- Comments state inputs and outputs, not virtues ("safe", "guards"); a second line is rationale and moves to the doc comment.
- No history in code or docs: no plan ids, no "replaced the former ...", no measurements.
- READMEs hold only what changes what someone does.
- Prose files: one sentence per line, never hard-wrapped.
- Math in Markdown is LaTeX, not Unicode or backticks; identifiers stay in backticks.
- No unusual symbols (such as a section sign) in docs, comments or commit messages; code, doc comments and comments are ASCII.

## Correctness

- Explicit types at public boundaries; an `expect` stating the invariant for internal invariants (`"BUG: ..."`), `panic!` with a message for contract violations a caller can make.
- Systems and reducers are plain functions or closures; tests drive them through `World`, `Phase` and `Schedule`.
- Tests under `tests/` assert observable behaviour through the public API and spell out expected values.
- No `HACK` on the main path; one that must land is isolated behind a seam and marked.

## Gotchas

- Component types must be registered (`World::register`, `with_component`) before any use; reading, writing, querying or tracking an unregistered type panics.
- A world holds at most 64 component types (`MAX_COMPONENTS`, the width of the `u64` signature); `register` panics on the 65th.
- Reducers must be order-independent: no order is guaranteed between systems' contributions.
- A `Set` or `Remove` for a type with no reducer and no default strategy panics in `Phase::step`, before any mutation; so does a reducer for a type the world never registered.
- Despawns apply before reduction, so changes proposed to an entity despawned in the same step are dropped; spawns apply last, so a spawned entity is first visible to the next phase.
- A `&mut R` resource may be declared by one mut system per phase; while the phase runs, any other read of `R` through `World::resource` panics.
- Lifecycle events come only from the proposal pipeline; direct `World::spawn`, `insert`, `remove` and `despawn` are silent.
- Bare lifecycle reads see the previous tick and `pending()` reads the current one; `World::flush_events` is the boundary and only `Schedule::step` calls it, so driving `Phase::step` directly never publishes.
- Lifecycle reads on a type not opted in via `World::track` panic.
- `Phase::step` returns a `PhaseReport` with zero `elapsed`; only an instrumented `Schedule` stamps timing.

## Commits and workflow

- Conventional Commits, lowercase, imperative: `type(scope): summary` with `feat`, `fix`, `refactor`, `test`, `docs`, `chore`; breaking changes per spec; no trailers.
- A trailing `?` on the summary marks an exploratory change: verify before building on it.
- Finish the pass in the working tree, show `git diff --stat` and what changed with a proposed message, and wait for an explicit ok; an ok covers that commit only.
- Use the exact commit message when one is given.
- Change only what was asked: no unrequested files, moves, renames or README rewrites; propose further cleanups instead of folding them in.
- Keep mechanical changes (reflow, rename, comment removal) apart from content changes, and verify them: unchanged code apart from comments for Rust, unchanged rendered Markdown for a reflow.
- Run `git fetch` before inspecting or claiming anything about history or remote state.
