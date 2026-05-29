//! Shared bench harness bits.
//!
//! Behind the `mimalloc` feature, installs mimalloc as the global allocator so the
//! allocation-heavy benches can be re-run for the `docs/idea/3-component-storage-performance`
//! D1 comparison (thread-caching allocator vs the system allocator):
//!
//! ```text
//! cargo bench --bench phase_step_baseline                      # system allocator
//! cargo bench --bench phase_step_baseline --features mimalloc  # mimalloc
//! ```
//!
//! The library itself never sets a `#[global_allocator]` — that stays a
//! binary-level choice for consumers. This is bench-measurement scaffolding only.
//!
//! **Provisional:** kept on the `idea/3` branch to re-measure D4's allocation
//! reduction against the same allocator. Do NOT land on `main` without further
//! consideration — see `docs/idea/3-component-storage-performance/description.md`
//! (D1 "Status"). The likely resolution is to drop this dep and document D1 as a
//! consumer-side recommendation instead.
//!
//! `#[global_allocator]` is per-binary, so each bench that wants the comparison
//! declares `mod common;`; the static below then governs that bench binary.

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
