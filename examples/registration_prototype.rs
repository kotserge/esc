//! Decision aid for `docs/feature/10-component-registration/`. **Not the framework** —
//! a standalone model isolating the *type axis* cost of two designs:
//!
//! - **hashed** (today): a column is found by hashing its `TypeId` (128-bit) into a
//!   map; a multi-component query tests membership by hashing each filter's `TypeId`
//!   per entity.
//! - **indexed** (registration): a column is an array index by a dense
//!   `ComponentId`; an entity's component set is a bitmask, so a multi-filter query
//!   is one `AND` per entity regardless of filter count.
//!
//! Everything else (the dense value writes, the entity→slot indirection) is
//! identical, so the delta is purely the type-axis routing/matching. Caveat: the
//! dense access here is sequential (cache-cheap), which *inflates* the relative
//! routing win vs the real pipeline's cache-missing writes — so the write delta is
//! an upper bound. The query experiment is faithful (per-filter cost is real).
//!
//! Run: `cargo run --release --example registration_prototype`

#![allow(clippy::needless_range_loop)]

use std::any::TypeId;
use std::collections::HashMap;
use std::hint::black_box;
use std::time::Instant;

macro_rules! marker_types {
    ($($name:ident),+ $(,)?) => {
        $(#[allow(dead_code)] struct $name;)+
        fn type_ids() -> Vec<TypeId> { vec![$(TypeId::of::<$name>()),+] }
    };
}
marker_types!(
    T0, T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11, T12, T13, T14, T15
);

/// A dense column: entity `e` lives at slot `sparse[e]`, value in `dense[slot]`.
/// (Here slot == e, so writes are sequential — see the module-doc caveat.)
struct Column {
    sparse: Vec<u32>,
    dense: Vec<i64>,
}

impl Column {
    fn new(n: usize) -> Self {
        Column {
            sparse: (0..n as u32).collect(),
            dense: vec![0; n],
        }
    }
}

/// Write every component of every entity, routing the column by `TypeId` hash.
fn write_hashed(map: &mut HashMap<TypeId, Column>, tids: &[TypeId], n: usize, m: usize) {
    for e in 0..n {
        for c in 0..m {
            let col = map.get_mut(&tids[c]).unwrap();
            let s = col.sparse[e] as usize;
            col.dense[s] = col.dense[s].wrapping_add(1);
        }
    }
}

/// Same, routing the column by `ComponentId` array index.
fn write_indexed(cols: &mut [Column], n: usize, m: usize) {
    for e in 0..n {
        for c in 0..m {
            let col = &mut cols[c];
            let s = col.sparse[e] as usize;
            col.dense[s] = col.dense[s].wrapping_add(1);
        }
    }
}

/// Count entities that have all `m` components, testing each filter by `TypeId` hash.
fn query_hashed(map: &HashMap<TypeId, Column>, tids: &[TypeId], n: usize, m: usize) -> usize {
    let mut count = 0;
    for e in 0..n {
        if (0..m).all(|c| (map[&tids[c]].sparse[e] as usize) < n) {
            count += 1;
        }
    }
    count
}

/// Same, testing all `m` filters with a single bitmask `AND` per entity.
fn query_bitset(sigs: &[u32], mask: u32) -> usize {
    sigs.iter().filter(|&&s| s & mask == mask).count()
}

fn time(reps: u32, mut f: impl FnMut()) -> u64 {
    for _ in 0..3 {
        f();
    }
    let start = Instant::now();
    for _ in 0..reps {
        f();
    }
    start.elapsed().as_nanos() as u64 / reps as u64
}

fn main() {
    let tids = type_ids();
    let reps = 20u32;

    println!(
        "{:>8} {:>3} | {:>10} {:>10} {:>6} | {:>12} {:>12} {:>6}",
        "N", "M", "wr-hash", "wr-idx", "x", "q-hash/ent", "q-bits/ent", "x"
    );

    for &n in &[10_000usize, 100_000] {
        for &m in &[1usize, 4, 16] {
            let mut hmap: HashMap<TypeId, Column> =
                (0..m).map(|c| (tids[c], Column::new(n))).collect();
            let mut cols: Vec<Column> = (0..m).map(|_| Column::new(n)).collect();
            let mask: u32 = (1u32 << m) - 1;
            let sigs: Vec<u32> = vec![mask; n];

            let t = (n * m) as u64;
            let wr_hash = time(reps, || write_hashed(&mut hmap, &tids, n, m)) / t;
            let wr_idx = time(reps, || write_indexed(&mut cols, n, m)) / t;
            black_box(&hmap);
            black_box(&cols);

            let q_hash = time(reps, || {
                black_box(query_hashed(&hmap, &tids, n, m));
            }) / n as u64;
            let q_bits = time(reps, || {
                black_box(query_bitset(&sigs, mask));
            }) / n as u64;

            let wr_x = wr_hash as f64 / wr_idx.max(1) as f64;
            let q_x = q_hash as f64 / q_bits.max(1) as f64;
            println!(
                "{n:>8} {m:>3} | {wr_hash:>10} {wr_idx:>10} {wr_x:>5.1}x | {q_hash:>12} {q_bits:>12} {q_x:>5.1}x"
            );
        }
    }
}
