//! Entity × component-type composition *step* (idea-3 storage rewrite coverage).
//!
//! The write-path companion to `composition_scan`: same `N ∈ {1k, 10k, 100k}`
//! entities × `M ∈ {1, 4, 16}` component-types matrix, but driving
//! `Schedule::step` (collect → reduce → apply) instead of a bare query. A system
//! re-`Set`s components each tick and `DefaultStrategy::LastWriteWins` resolves
//! every type, so the proposal → reduce → apply pipeline runs across `M` distinct
//! columns. Steady-state: the sets are idempotent, so the world neither grows nor
//! shrinks between iterations.
//!
//! Two shapes:
//! - `lead`: the world holds `M` columns, but the system `Set`s **one** (`C0`).
//!   Probes whether mere column multiplicity slows a single-type write — it should
//!   stay ~flat (only `C0`'s column is touched).
//! - `full`: the system `Set`s **all `M`** components every entity, every tick —
//!   `N × M` proposals/reductions/applies. Probes how the write pipeline scales
//!   with the per-entity component count.
//!
//! criterion measures wall-clock only; for cache/alloc attribution run under
//! `perf stat` / `dhat` out of band (see `benches/README.md`).

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

macro_rules! components {
    ($($name:ident),+ $(,)?) => {
        // The field is stored/moved through the pipeline but never read back in
        // this bench (we only `Set`), so allow the dead-code lint — same as
        // `proposal_allocation_density`'s payload structs.
        $(#[derive(Clone, Copy)] struct $name(#[allow(dead_code)] i64);)+
    };
}
components!(
    C0, C1, C2, C3, C4, C5, C6, C7, C8, C9, C10, C11, C12, C13, C14, C15
);

/// Builds `n` entities each carrying the first `m` component types (m ∈ {1,4,16}).
fn populate(n: usize, m: usize) -> World {
    let mut world = World::new()
        .with_component::<C0>()
        .with_component::<C1>()
        .with_component::<C2>()
        .with_component::<C3>()
        .with_component::<C4>()
        .with_component::<C5>()
        .with_component::<C6>()
        .with_component::<C7>()
        .with_component::<C8>()
        .with_component::<C9>()
        .with_component::<C10>()
        .with_component::<C11>()
        .with_component::<C12>()
        .with_component::<C13>()
        .with_component::<C14>()
        .with_component::<C15>();
    for i in 0..n {
        let v = i as i64;
        let bundle = match m {
            1 => ComponentBundle::new().with(C0(v)),
            4 => ComponentBundle::new()
                .with(C0(v))
                .with(C1(v))
                .with(C2(v))
                .with(C3(v)),
            16 => ComponentBundle::new()
                .with(C0(v))
                .with(C1(v))
                .with(C2(v))
                .with(C3(v))
                .with(C4(v))
                .with(C5(v))
                .with(C6(v))
                .with(C7(v))
                .with(C8(v))
                .with(C9(v))
                .with(C10(v))
                .with(C11(v))
                .with(C12(v))
                .with(C13(v))
                .with(C14(v))
                .with(C15(v)),
            _ => unreachable!("m must be one of {{1, 4, 16}}"),
        };
        world.spawn(bundle);
    }
    world
}

const ENTITIES: [usize; 3] = [1_000, 10_000, 100_000];
const COMPONENTS: [usize; 3] = [1, 4, 16];

/// `LastWriteWins` schedule whose system re-sets the first `set_count` components
/// (1, 4, or 16) on every captured entity each tick.
fn build_schedule(ids: Vec<EntityId>, set_count: usize) -> Schedule {
    let setter = move |_w: &World| {
        let mut proposals = Proposals::new();
        for &e in &ids {
            proposals.push(Proposal::set(e, C0(1)));
            if set_count >= 4 {
                proposals.push(Proposal::set(e, C1(1)));
                proposals.push(Proposal::set(e, C2(1)));
                proposals.push(Proposal::set(e, C3(1)));
            }
            if set_count >= 16 {
                proposals.push(Proposal::set(e, C4(1)));
                proposals.push(Proposal::set(e, C5(1)));
                proposals.push(Proposal::set(e, C6(1)));
                proposals.push(Proposal::set(e, C7(1)));
                proposals.push(Proposal::set(e, C8(1)));
                proposals.push(Proposal::set(e, C9(1)));
                proposals.push(Proposal::set(e, C10(1)));
                proposals.push(Proposal::set(e, C11(1)));
                proposals.push(Proposal::set(e, C12(1)));
                proposals.push(Proposal::set(e, C13(1)));
                proposals.push(Proposal::set(e, C14(1)));
                proposals.push(Proposal::set(e, C15(1)));
            }
        }
        proposals
    };
    Schedule::new().with_phase(
        Phase::new("set")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(setter),
    )
}

/// World holds `M` columns; the step sets only `C0`.
fn composition_step_lead(c: &mut Criterion) {
    let mut group = c.benchmark_group("composition_step/lead");
    for &n in &ENTITIES {
        for &m in &COMPONENTS {
            let mut world = populate(n, m);
            let ids: Vec<EntityId> = world.entities().collect();
            let schedule = build_schedule(ids, 1);
            group.bench_with_input(
                BenchmarkId::from_parameter(format!("n{n}_m{m}")),
                &(),
                |b, _| b.iter(|| schedule.step(&mut world)),
            );
        }
    }
    group.finish();
}

/// The step sets all `M` components on every entity each tick.
fn composition_step_full(c: &mut Criterion) {
    let mut group = c.benchmark_group("composition_step/full");
    for &n in &ENTITIES {
        for &m in &COMPONENTS {
            let mut world = populate(n, m);
            let ids: Vec<EntityId> = world.entities().collect();
            let schedule = build_schedule(ids, m);
            group.bench_with_input(
                BenchmarkId::from_parameter(format!("n{n}_m{m}")),
                &(),
                |b, _| b.iter(|| schedule.step(&mut world)),
            );
        }
    }
    group.finish();
}

criterion_group!(benches, composition_step_lead, composition_step_full);
criterion_main!(benches);
