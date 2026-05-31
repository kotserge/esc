//! Write-path attribution harness for `docs/idea/3-component-storage-performance/`
//! D5 (write pipeline at scale). Not a benchmark — a dep-free diagnostic.
//!
//! `perf` / `valgrind`/`dhat` aren't available in the dev sandbox, so this stands in:
//! a counting global allocator measures **allocations per step**, and `Instant`
//! gives **ns per step**, across the `composition_step/full` matrix (N entities ×
//! M component types, each set every tick). The question it answers: as the total
//! set count T = N·M grows, does the per-set cost balloon because of *allocation*
//! (allocs/set rises) or *memory hierarchy* (allocs/set flat, ns/set rises with T)?
//!
//! Run: `cargo run --release --example write_path_attribution`

use esc::prelude::*;
use std::alloc::{GlobalAlloc, Layout, System};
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

macro_rules! components {
    ($($name:ident),+ $(,)?) => {
        $(#[derive(Clone, Copy)] struct $name(#[allow(dead_code)] i64);)+
    };
}
components!(
    C0, C1, C2, C3, C4, C5, C6, C7, C8, C9, C10, C11, C12, C13, C14, C15
);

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
            _ => unreachable!(),
        };
        world.spawn(bundle);
    }
    world
}

fn build_schedule(ids: Vec<EntityId>, m: usize) -> Schedule {
    let setter = move |_w: &World| {
        let mut p = Proposals::new();
        for &e in &ids {
            p.push(Proposal::set(e, C0(1)));
            if m >= 4 {
                p.push(Proposal::set(e, C1(1)));
                p.push(Proposal::set(e, C2(1)));
                p.push(Proposal::set(e, C3(1)));
            }
            if m >= 16 {
                p.push(Proposal::set(e, C4(1)));
                p.push(Proposal::set(e, C5(1)));
                p.push(Proposal::set(e, C6(1)));
                p.push(Proposal::set(e, C7(1)));
                p.push(Proposal::set(e, C8(1)));
                p.push(Proposal::set(e, C9(1)));
                p.push(Proposal::set(e, C10(1)));
                p.push(Proposal::set(e, C11(1)));
                p.push(Proposal::set(e, C12(1)));
                p.push(Proposal::set(e, C13(1)));
                p.push(Proposal::set(e, C14(1)));
                p.push(Proposal::set(e, C15(1)));
            }
        }
        p
    };
    Schedule::new().with_phase(
        Phase::new("set")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(setter),
    )
}

fn main() {
    // (N, M); T = N*M is the total sets per step. Spread across splits so we can
    // see whether per-set cost tracks T or the individual axes.
    let points = [
        (1_000usize, 1usize),
        (10_000, 1),
        (1_000, 16),
        (100_000, 1),
        (10_000, 16),
        (100_000, 4),
        (100_000, 16),
    ];

    println!(
        "{:>8} {:>3} {:>10} | {:>10} {:>9} | {:>10} {:>9} {:>10}",
        "N", "M", "sets(T)", "ns/step", "ns/set", "allocs", "allocs/set", "bytes/set"
    );

    for (n, m) in points {
        let mut world = populate(n, m);
        let ids: Vec<EntityId> = world.entities().collect();
        let schedule = build_schedule(ids, m);
        let t = (n * m) as u64;

        // Warm up (prime column/proposal capacities), then time several steps.
        for _ in 0..3 {
            schedule.step(&mut world);
        }
        let reps = 5u32;
        let start = Instant::now();
        for _ in 0..reps {
            schedule.step(&mut world);
        }
        let ns_step = start.elapsed().as_nanos() as u64 / reps as u64;

        // Allocations for exactly one step.
        let (a0, b0) = (ALLOCS.load(Relaxed), BYTES.load(Relaxed));
        schedule.step(&mut world);
        let allocs = ALLOCS.load(Relaxed) - a0;
        let bytes = BYTES.load(Relaxed) - b0;

        println!(
            "{n:>8} {m:>3} {t:>10} | {ns_step:>10} {:>9} | {allocs:>10} {:>9} {:>10}",
            ns_step / t,
            allocs / t,
            bytes / t,
        );
    }
}
