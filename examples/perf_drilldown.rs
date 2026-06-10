//! Attribution harness for the performance findings in `docs/idea/4-codebase-review/`
//! (P1–P6 plus the discovery probes D1–D7; see `fixes.md` there for which costs have
//! since been fixed — sections measuring fixed paths now report the *after* numbers).
//! Not a benchmark — a dep-free diagnostic in the same mould as
//! `write_path_attribution.rs`: a counting global allocator measures allocations per
//! operation and `Instant` gives wall-clock, so each finding's claimed cost is
//! measured rather than asserted from code reading.
//!
//! Run: `cargo run --release --example perf_drilldown`

use esc::prelude::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

/// System allocator that tallies allocation calls + requested bytes.
struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size() as u64, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(new_size as u64, Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static A: Counting = Counting;

#[derive(Clone, Copy)]
struct C0(i64);
#[derive(Clone, Copy)]
struct C1(i64);
#[derive(Clone, Copy)]
struct Ev(#[allow(dead_code)] i64);

fn populate(n: usize, with_c1: bool) -> (World, Vec<EntityId>) {
    let mut world = World::new()
        .with_component::<C0>()
        .with_component::<C1>()
        .with_component::<Ev>();
    let mut ids = Vec::with_capacity(n);
    for i in 0..n {
        let v = i as i64;
        let bundle = if with_c1 {
            ComponentBundle::new().with(C0(v)).with(C1(v))
        } else {
            ComponentBundle::new().with(C0(v))
        };
        ids.push(world.spawn(bundle));
    }
    (world, ids)
}

/// Averaged wall-clock of `f` over `reps` runs; the u64 result is black-boxed.
fn timed<F: FnMut() -> u64>(reps: u32, mut f: F) -> u64 {
    let start = Instant::now();
    for _ in 0..reps {
        black_box(f());
    }
    start.elapsed().as_nanos() as u64 / reps as u64
}

/// Allocation calls + bytes during one run of `f`.
fn alloc_counted<F: FnMut()>(mut f: F) -> (u64, u64) {
    let (a0, b0) = (ALLOCS.load(Relaxed), BYTES.load(Relaxed));
    f();
    (ALLOCS.load(Relaxed) - a0, BYTES.load(Relaxed) - b0)
}

fn reps_for(n: usize) -> u32 {
    ((4_000_000 / n).max(3)) as u32
}

/// P1 — an `added::<Ev>()` query with no `with` filter scans every live entity,
/// even when the event set holds only K=16 ids. The `with::<Ev>()` variant shows
/// the cost an event-driven candidate set would have.
fn p1_event_scan() {
    println!("\n[P1] added-event query: K=16 events, cost vs live-entity count N");
    println!(
        "{:>9} | {:>14} {:>11} | {:>16}",
        "N", "bare added ns", "ns/entity", "with::<Ev>() ns"
    );
    for &n in &[10_000usize, 100_000, 1_000_000] {
        let (mut world, ids) = populate(n, false);
        world.track::<Ev>();
        let step_size = n / 16;
        let targets: Vec<EntityId> = ids.iter().step_by(step_size).copied().take(16).collect();
        let set_ev = move |_w: &World| -> Proposals {
            targets.iter().map(|&e| Proposal::set(e, Ev(1))).collect()
        };
        let schedule = Schedule::new().with_phase(
            Phase::new("ev")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(set_ev),
        );
        schedule.step(&mut world);
        world.flush_events(); // publish the 16 added events

        let reps = reps_for(n);
        let bare = timed(reps, || {
            world.query().added::<Ev>().into_iter().count() as u64
        });
        let narrowed = timed(reps, || {
            world.query().with::<Ev>().added::<Ev>().into_iter().count() as u64
        });
        println!(
            "{n:>9} | {bare:>14} {:>11.1} | {narrowed:>16}",
            bare as f64 / n as f64
        );
    }
}

/// P2 — per-step scratch sized by the largest column: a phase whose systems propose
/// nothing (and one proposing a single Set) still pays O(max column) allocation +
/// zeroing every step.
fn p2_scratch_per_step() {
    println!("\n[P2] fixed work per step, growing world: per-step cost vs largest column N");
    println!(
        "{:>9} | {:>12} {:>10} {:>12} | {:>12} {:>10} {:>12}",
        "N", "noop ns", "allocs", "bytes", "1-set ns", "allocs", "bytes"
    );
    for &n in &[10_000usize, 100_000, 1_000_000] {
        let (mut world, ids) = populate(n, false);
        let e = ids[0];

        let noop = |_w: &World| Proposals::new();
        let noop_schedule = Schedule::new().with_phase(
            Phase::new("noop")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(noop),
        );
        let one_set = move |_w: &World| Proposals::from_iter([Proposal::set(e, C0(7))]);
        let set_schedule = Schedule::new().with_phase(
            Phase::new("one-set")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(one_set),
        );

        for s in [&noop_schedule, &set_schedule] {
            for _ in 0..3 {
                s.step(&mut world);
            }
        }
        let reps = reps_for(n).min(100);
        let noop_ns = timed(reps, || {
            noop_schedule.step(&mut world);
            0
        });
        let (noop_allocs, noop_bytes) = alloc_counted(|| {
            noop_schedule.step(&mut world);
        });
        let set_ns = timed(reps, || {
            set_schedule.step(&mut world);
            0
        });
        let (set_allocs, set_bytes) = alloc_counted(|| {
            set_schedule.step(&mut world);
        });
        println!(
            "{n:>9} | {noop_ns:>12} {noop_allocs:>10} {noop_bytes:>12} | {set_ns:>12} {set_allocs:>10} {set_bytes:>12}"
        );
    }
}

/// P3 — candidate iteration: the no-filter path walks the live-entity HashSet
/// through a boxed iterator; the `with` path walks a dense column.
fn p3_iteration_containers() {
    println!("\n[P3] iteration container: all-entities (HashSet) vs with::<C0>() (dense column)");
    println!(
        "{:>9} | {:>12} {:>11} | {:>12} {:>11}",
        "N", "all ns", "ns/entity", "column ns", "ns/entity"
    );
    for &n in &[100_000usize, 1_000_000] {
        let (world, _ids) = populate(n, false);
        let reps = reps_for(n);
        let all = timed(reps, || world.query().into_iter().count() as u64);
        let col = timed(reps, || {
            world.query().with::<C0>().into_iter().count() as u64
        });
        println!(
            "{n:>9} | {all:>12} {:>11.1} | {col:>12} {:>11.1}",
            all as f64 / n as f64,
            col as f64 / n as f64
        );
    }
}

/// P4 — per-access cost of `EntityView::get`: candidate type (dense fast path)
/// vs non-candidate type (registry hash + sparse probe per call).
fn p4_get_paths() {
    println!("\n[P4] EntityView::get per access: candidate (dense) vs non-candidate (hash)");
    println!(
        "{:>9} | {:>14} {:>11} | {:>14} {:>11}",
        "N", "get C0 ns", "ns/access", "get C1 ns", "ns/access"
    );
    for &n in &[100_000usize, 1_000_000] {
        let (world, _ids) = populate(n, true);
        let reps = reps_for(n);
        let candidate = timed(reps, || {
            let mut sum = 0i64;
            for view in world.query().with::<C0>() {
                sum += view.get::<C0>().unwrap().0;
            }
            sum as u64
        });
        let other = timed(reps, || {
            let mut sum = 0i64;
            for view in world.query().with::<C0>() {
                sum += view.get::<C1>().unwrap().0;
            }
            sum as u64
        });
        println!(
            "{n:>9} | {candidate:>14} {:>11.1} | {other:>14} {:>11.1}",
            candidate as f64 / n as f64,
            other as f64 / n as f64
        );
    }
}

/// P6 — fixed per-step overhead of a mut phase (resource lock String + HashSet
/// clone + take/put-back boxes) vs a read-only phase, on an empty world.
fn p6_mut_phase_overhead() {
    struct R(u64);

    let mut world = World::new().with_resource(R(0));
    let read_only = Schedule::new().with_phase(
        Phase::new("read")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(|_w: &World| Proposals::new()),
    );
    let mutating = Schedule::new().with_phase(
        Phase::new("mut")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_mut_system(|_w: &World, r: &mut R| {
                r.0 += 1;
                Proposals::new()
            }),
    );

    for s in [&read_only, &mutating] {
        for _ in 0..3 {
            s.step(&mut world);
        }
    }
    let (ro_allocs, ro_bytes) = alloc_counted(|| {
        read_only.step(&mut world);
    });
    let (mut_allocs, mut_bytes) = alloc_counted(|| {
        mutating.step(&mut world);
    });
    let ro_ns = timed(1000, || {
        read_only.step(&mut world);
        0
    });
    let mut_ns = timed(1000, || {
        mutating.step(&mut world);
        0
    });

    println!("\n[P6] per-step fixed overhead on an empty world (steady state)");
    println!("  read-only phase: {ro_ns:>6} ns/step, {ro_allocs} allocs, {ro_bytes} bytes");
    println!("  mut phase:       {mut_ns:>6} ns/step, {mut_allocs} allocs, {mut_bytes} bytes");
}

/// D1 — `World::resource` cost per call, unlocked vs inside a phase that holds a
/// mut lock on a *different* resource (the lock adds a HashSet probe per read).
fn d1_resource_reads() {
    struct Hot(u64);
    struct Other(u64);

    let mut world = World::new().with_resource(Hot(1)).with_resource(Other(0));

    const READS: u64 = 1_000_000;
    let unlocked = timed(5, || {
        let mut sum = 0u64;
        for _ in 0..READS {
            sum += black_box(world.resource::<Hot>().unwrap().0);
        }
        sum
    });

    // Reading Hot from a system while another system holds &mut Other: the
    // phase-scope lock is set, so every read also probes the locked-type set.
    let reader = move |w: &World| {
        let start = Instant::now();
        let mut sum = 0u64;
        for _ in 0..READS {
            sum += black_box(w.resource::<Hot>().unwrap().0);
        }
        black_box(sum);
        println!(
            "  locked (mut phase): {:>6.1} ns/read",
            start.elapsed().as_nanos() as f64 / READS as f64
        );
        Proposals::new()
    };
    let schedule = Schedule::new().with_phase(
        Phase::new("locked")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_mut_system(|_w: &World, o: &mut Other| {
                o.0 += 1;
                Proposals::new()
            })
            .with_system(reader),
    );

    println!("\n[D1] World::resource per read");
    println!(
        "  unlocked:           {:>6.1} ns/read",
        unlocked as f64 / READS as f64
    );
    schedule.step(&mut world);
}

/// D2 — lifecycle tracking cost per Set: every Set on a tracked type does a
/// per-event HashSet insert in the apply pass.
fn d2_tracking_per_set() {
    println!("\n[D2] per-Set cost at N=100k sets/step: untracked vs tracked component");
    for tracked in [false, true] {
        let n = 100_000usize;
        let (mut world, ids) = populate(n, false);
        if tracked {
            world.track::<C0>();
        }
        let setter = move |_w: &World| -> Proposals {
            ids.iter().map(|&e| Proposal::set(e, C0(1))).collect()
        };
        let schedule = Schedule::new().with_phase(
            Phase::new("set")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(setter),
        );
        for _ in 0..3 {
            schedule.step(&mut world);
        }
        let ns = timed(10, || {
            schedule.step(&mut world);
            0
        });
        let (allocs, _bytes) = alloc_counted(|| {
            schedule.step(&mut world);
        });
        println!(
            "  tracked={tracked:<5} {:>7.1} ns/set, {:>4.2} allocs/set",
            ns as f64 / n as f64,
            allocs as f64 / n as f64
        );
    }
}

/// D3 — spawn-proposal cost: `record_spawn_events` inserts into the `spawned`
/// HashSet unconditionally, and with any tracked type the bundle's TypeIds are
/// collected into a fresh Vec per spawn.
fn d3_spawn_proposals() {
    println!("\n[D3] 10k spawn proposals/step: no tracking vs one (unrelated) tracked type");
    for tracked in [false, true] {
        let mut world = World::new().with_component::<C0>().with_component::<Ev>();
        if tracked {
            world.track::<Ev>(); // Ev is never in the bundles
        }
        let spawner = |_w: &World| -> Proposals {
            (0..10_000)
                .map(|i| Proposal::spawn(ComponentBundle::new().with(C0(i))))
                .collect()
        };
        let schedule = Schedule::new().with_phase(
            Phase::new("spawn")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(spawner),
        );
        for _ in 0..3 {
            schedule.step(&mut world);
        }
        let ns = timed(5, || {
            schedule.step(&mut world);
            0
        });
        let (allocs, _bytes) = alloc_counted(|| {
            schedule.step(&mut world);
        });
        println!(
            "  tracked={tracked:<5} {:>7.1} ns/spawn, {:>4.2} allocs/spawn",
            ns as f64 / 10_000.0,
            allocs as f64 / 10_000.0
        );
    }
}

/// D4 — reduce-group contention: 16 systems all setting the same 1k entities
/// (16 changes per group, the `ErasedChanges` spill path) vs 1 system.
fn d4_contention() {
    println!("\n[D4] reduce contention on 1k entities: changes-per-group 1 vs 16");
    for systems in [1usize, 16] {
        let n = 1_000usize;
        let (mut world, ids) = populate(n, false);
        let mut phase = Phase::new("contend").with_default_strategy(DefaultStrategy::LastWriteWins);
        for s in 0..systems {
            let ids = ids.clone();
            phase = phase.with_system(move |_w: &World| -> Proposals {
                ids.iter()
                    .map(|&e| Proposal::set(e, C0(s as i64)))
                    .collect()
            });
        }
        let schedule = Schedule::new().with_phase(phase);
        for _ in 0..3 {
            schedule.step(&mut world);
        }
        let sets = (n * systems) as f64;
        let ns = timed(50, || {
            schedule.step(&mut world);
            0
        });
        let (allocs, _bytes) = alloc_counted(|| {
            schedule.step(&mut world);
        });
        println!(
            "  systems={systems:<3} {:>7.1} ns/set, {:>4.2} allocs/set ({} groups)",
            ns as f64 / sets,
            allocs as f64 / sets,
            n
        );
    }
}

/// A distinct component type per `N`, for worlds with many registered types.
#[derive(Clone, Copy)]
struct Slot<const N: usize>(#[allow(dead_code)] i64);

/// Registers (and optionally tracks) `Slot<0..16>` × 4 = 61 extra types on `world`.
macro_rules! register_slots {
    ($w:expr, $track:expr, $($n:literal),+) => {
        $(
            $w.register::<Slot<$n>>();
            if $track { $w.track::<Slot<$n>>(); }
        )+
    };
}

fn world_with_61_extra_types(track: bool) -> World {
    let mut world = World::new()
        .with_component::<C0>()
        .with_component::<C1>()
        .with_component::<Ev>();
    register_slots!(
        world, track, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21,
        22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44,
        45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60
    );
    world
}

/// D5 — `TypeId → ComponentId` resolution per call (`World::get` of a non-candidate
/// type) at minimal vs maximal registered-type count. The registry probe is paid per
/// entity per non-candidate access in every multi-component scan (P4's hash share).
fn d5_registry_resolution() {
    println!("\n[D5] registry resolution: World::get::<C1> per call vs registered types");
    for (label, mut world) in [
        ("3 types ", populate(0, false).0),
        ("64 types", world_with_61_extra_types(false)),
    ] {
        let e = world.spawn(ComponentBundle::new().with(C0(1)).with(C1(2)));
        const CALLS: u64 = 1_000_000;
        let ns = timed(5, || {
            let mut sum = 0i64;
            for _ in 0..CALLS {
                sum += black_box(world.get::<C1>(black_box(e)).unwrap().0);
            }
            sum as u64
        });
        println!("  {label}  {:>6.1} ns/get", ns as f64 / CALLS as f64);
    }
}

/// D6 — the tick boundary: `World::flush_events` per call. Swaps the buffers and
/// clears 3 HashSets per registered component (plus spawn/despawn sets) — probed at
/// max type count, untracked vs tracked, and after a 100k-event spike (whose
/// HashSet capacity lingers in the buffers).
fn d6_flush_overhead() {
    println!("\n[D6] flush_events per call (the per-tick boundary)");
    for (label, track) in [
        ("64 types, untracked", false),
        ("64 types, tracked  ", true),
    ] {
        let mut world = world_with_61_extra_types(track);
        world.flush_events();
        let ns = timed(20, || {
            for _ in 0..1_000 {
                world.flush_events();
            }
            0
        });
        println!("  {label}      {:>8.1} ns/flush", ns as f64 / 1_000.0);
    }

    // Spike residue: one tick with 100k added events, then idle ticks forever after.
    let mut world = World::new().with_component::<C0>();
    world.track::<C0>();
    let mut ids = Vec::new();
    for i in 0..100_000 {
        ids.push(world.spawn(ComponentBundle::new()));
        let _ = i;
    }
    let setter =
        move |_w: &World| -> Proposals { ids.iter().map(|&e| Proposal::set(e, C0(1))).collect() };
    let schedule = Schedule::new().with_phase(
        Phase::new("spike")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(setter),
    );
    schedule.step(&mut world); // 100k added events into pending
    world.flush_events(); // publish the spike
    world.flush_events(); // clear it; capacity is now resident
    let ns = timed(20, || {
        for _ in 0..1_000 {
            world.flush_events();
        }
        0
    });
    println!(
        "  after a 100k-event spike  {:>8.1} ns/flush (steady state, no events)",
        ns as f64 / 1_000.0
    );
}

/// D7 — `World::exists` per call: the liveness probe is a `HashSet<EntityId>` hash,
/// paid on every add-path proposal, every event-sourced query candidate, and every
/// proposal-driven despawn (P3's write-path share).
fn d7_liveness_probe() {
    println!("\n[D7] World::exists per call (N=1M live)");
    let (world, ids) = populate(1_000_000, false);
    let ns = timed(3, || {
        let mut live = 0u64;
        for &e in &ids {
            live += world.exists(black_box(e)) as u64;
        }
        live
    });
    println!("  {:>6.1} ns/exists", ns as f64 / ids.len() as f64);
}

fn main() {
    p1_event_scan();
    p2_scratch_per_step();
    p3_iteration_containers();
    p4_get_paths();
    p6_mut_phase_overhead();
    d1_resource_reads();
    d2_tracking_per_set();
    d3_spawn_proposals();
    d4_contention();
    d5_registry_resolution();
    d6_flush_overhead();
    d7_liveness_probe();
}
