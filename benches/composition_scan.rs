//! Entity × component-type composition scan (idea-3 storage rewrite coverage).
//!
//! The rest of the suite parameterizes the two axes separately: `component_scan`
//! sweeps entities (1k/10k/100k) but only 1–2 component *types*, and
//! `spawn_despawn_churn` sweeps components-per-entity (1/5/10) but only ≤1k entities
//! and only on the churn path. This bench crosses them on the **read** path —
//! `N ∈ {1k, 10k, 100k}` entities each carrying `M ∈ {1, 4, 16}` component types —
//! to stress exactly what D2/D3 changed: per-type dense columns + sparse-set
//! indices multiply with `M`, and a multi-`with` query does one slot lookup per
//! constrained column per entity.
//!
//! Two shapes:
//! - `lead`: world holds `M` columns, but the query constrains/reads **one**
//!   (`with::<C0>()`, read `C0`). Probes whether mere column multiplicity slows a
//!   single-type scan — it should stay ~flat, since the candidate column isolates
//!   the work.
//! - `full`: query intersects **all `M`** `with` filters and reads all `M`. Probes
//!   how query intersection + per-column reads scale with the constraint count.
//!
//! Iterated directly (not through `Schedule::step`) to isolate storage/query cost,
//! matching `component_scan`. criterion measures wall-clock only; for cache/alloc
//! attribution run under `perf stat` / `dhat` out of band (see `benches/README.md`).

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use esc::prelude::*;

macro_rules! components {
    ($($name:ident),+ $(,)?) => {
        $(#[derive(Clone, Copy)] struct $name(i64);)+
    };
}
components!(
    C0, C1, C2, C3, C4, C5, C6, C7, C8, C9, C10, C11, C12, C13, C14, C15
);

/// Builds `n` entities each carrying the first `m` component types (m ∈ {1,4,16}),
/// every field seeded with the entity's index so reads do real work.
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

/// Queries with one `with` per listed type and sums every listed component's field.
macro_rules! scan_with {
    ($world:expr, $($t:ty),+) => {{
        let mut acc = 0i64;
        for view in $world.query()$(.with::<$t>())+ {
            acc += 0 $(+ view.get::<$t>().unwrap().0)+;
        }
        acc
    }};
}

const ENTITIES: [usize; 3] = [1_000, 10_000, 100_000];
const COMPONENTS: [usize; 3] = [1, 4, 16];

/// `with::<C0>()` + read `C0`, in a world where each entity carries `M` types.
fn composition_scan_lead(c: &mut Criterion) {
    let mut group = c.benchmark_group("composition_scan/lead");
    for &n in &ENTITIES {
        for &m in &COMPONENTS {
            let world = populate(n, m);
            group.bench_with_input(
                BenchmarkId::from_parameter(format!("n{n}_m{m}")),
                &(),
                |b, _| b.iter(|| scan_with!(world, C0)),
            );
        }
    }
    group.finish();
}

/// Intersect all `M` `with` filters + read all `M` components.
fn composition_scan_full(c: &mut Criterion) {
    let mut group = c.benchmark_group("composition_scan/full");
    for &n in &ENTITIES {
        for &m in &COMPONENTS {
            let world = populate(n, m);
            group.bench_with_input(
                BenchmarkId::from_parameter(format!("n{n}_m{m}")),
                &(),
                |b, _| {
                    b.iter(|| match m {
                        1 => scan_with!(world, C0),
                        4 => scan_with!(world, C0, C1, C2, C3),
                        16 => scan_with!(
                            world, C0, C1, C2, C3, C4, C5, C6, C7, C8, C9, C10, C11, C12, C13, C14,
                            C15
                        ),
                        _ => unreachable!(),
                    })
                },
            );
        }
    }
    group.finish();
}

criterion_group!(benches, composition_scan_lead, composition_scan_full);
criterion_main!(benches);
