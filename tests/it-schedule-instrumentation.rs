//! Schedule instrumentation (feature 9): `StepReport` timing, apply-pass counts,
//! and type-keyed metric producers. Covers `research.md` D12 cases 2–10.

use esc::prelude::*;

fn world() -> World {
    World::default()
        .with_component::<Position>()
        .with_component::<Tag>()
}
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Debug)]
struct Position(i32, i32);

#[derive(Clone, Copy)]
struct Tag;

// `Position` resolves through each phase's default strategy below — no custom
// reducer is needed for these tests.

// D12.2 — cold path is inert: a non-instrumented schedule returns an empty report.
#[test]
fn uninstrumented_schedule_returns_empty_report() {
    let mut world = world();
    let report = Schedule::new()
        .with_phase(
            Phase::new("p")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(|_w: &World| Proposals::new()),
        )
        .step(&mut world);

    assert_eq!(report.total(), Duration::ZERO);
    assert_eq!(report.phases().count(), 0);
    assert!(report.phase("p").is_none());
    assert!(report.metric::<Position>().is_none());
}

// D12.3 — per-phase reports are attributed by name, in registration order.
#[test]
fn instrumented_schedule_reports_phases_by_name() {
    let mut world = world();
    let report = Schedule::new()
        .instrumented()
        .with_phase(
            Phase::new("a")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(|_w: &World| Proposals::new()),
        )
        .with_phase(
            Phase::new("b")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(|_w: &World| Proposals::new()),
        )
        .step(&mut world);

    assert!(report.phase("a").is_some());
    assert!(report.phase("b").is_some());
    assert!(report.phase("missing").is_none());
    let names: Vec<&str> = report.phases().map(|(n, _)| n).collect();
    assert_eq!(names, ["a", "b"]);
}

// D12.4 — counts reflect the apply pass, including the despawn-driven group drop.
#[test]
fn phase_report_counts_match_apply_pass() {
    let mut world = world();
    let e1 = world.spawn(ComponentBundle::new().with(Tag));
    let e2 = world.spawn(ComponentBundle::new().with(Tag));

    let set_both = move |_w: &World| {
        Proposals::from_iter([
            Proposal::set(e1, Position(1, 1)),
            Proposal::set(e2, Position(2, 2)),
        ])
    };
    let spawn_and_despawn = move |_w: &World| {
        Proposals::from_iter([
            Proposal::spawn(ComponentBundle::new().with(Tag)),
            Proposal::despawn(e2),
        ])
    };

    let report = Schedule::new()
        .instrumented()
        .with_phase(
            Phase::new("counts")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(set_both)
                .with_system(spawn_and_despawn),
        )
        .step(&mut world);

    let p = report.phase("counts").expect("phase ran");
    assert_eq!(p.proposals(), 4); // 2 sets + 1 spawn + 1 despawn
    assert_eq!(p.spawns(), 1);
    assert_eq!(p.despawns(), 1);
    assert_eq!(p.groups(), 1); // e2's Position group dropped (despawned); e1 remains
}

// D12.5 — derived metrics round-trip by type; two distinct newtypes coexist.
#[test]
fn metrics_round_trip_by_type() {
    struct TagCount(usize);
    struct Doubled(usize);

    let mut world = world();
    world.spawn(ComponentBundle::new().with(Tag));
    world.spawn(ComponentBundle::new().with(Tag));

    let report = Schedule::new()
        .with_metric(|w: &World| TagCount(w.query().with::<Tag>().into_iter().count()))
        .with_metric(|w: &World| Doubled(w.query().with::<Tag>().into_iter().count() * 2))
        .step(&mut world);

    assert_eq!(report.metric::<TagCount>().map(|m| m.0), Some(2));
    assert_eq!(report.metric::<Doubled>().map(|m| m.0), Some(4));
}

// D12.6 — registering a second producer for the same type replaces the first.
#[test]
fn duplicate_metric_type_last_registration_wins() {
    struct Count(usize);

    let mut world = world();
    let report = Schedule::new()
        .with_metric(|_w: &World| Count(1))
        .with_metric(|_w: &World| Count(2))
        .step(&mut world);

    assert_eq!(report.metric::<Count>().map(|m| m.0), Some(2));
}

// D12.7 — with_metric implies instrumentation: timing is populated without an
// explicit instrumented() call.
#[test]
fn with_metric_implies_instrumented() {
    struct Count(usize);

    let mut world = world();
    let report = Schedule::new()
        .with_phase(
            Phase::new("only")
                .with_default_strategy(DefaultStrategy::LastWriteWins)
                .with_system(|_w: &World| Proposals::new()),
        )
        .with_metric(|_w: &World| Count(7))
        .step(&mut world);

    assert!(
        report.phase("only").is_some(),
        "registering a metric must turn on per-phase timing"
    );
    assert_eq!(report.metric::<Count>().map(|m| m.0), Some(7));
}

// D12.8 — a producer sees the fully-applied, unlocked world at the step boundary.
#[test]
fn metric_producer_sees_applied_unlocked_world() {
    struct Counter(i32);
    struct Seen(i32);

    let mut world = world();
    world.insert_resource(Counter(0));

    let bump = |_w: &World, c: &mut Counter| {
        c.0 += 1;
        Proposals::new()
    };

    let report = Schedule::new()
        .with_phase(Phase::new("tick").with_mut_system(bump))
        // Reading `Counter` here would panic if the phase lock were still held,
        // and would see the pre-step value if the producer ran before apply.
        .with_metric(|w: &World| Seen(w.resource::<Counter>().map_or(-1, |c| c.0)))
        .step(&mut world);

    assert_eq!(report.metric::<Seen>().map(|m| m.0), Some(1));
    assert_eq!(world.resource::<Counter>().map(|c| c.0), Some(1));
}

// D12.9 — counts and metric values are identical under serial and parallel modes.
#[test]
fn parallel_matches_serial_for_counts_and_metrics() {
    struct Live(usize);

    let run = |parallel: bool| -> StepReport {
        let mut world = world();
        let ids: Vec<EntityId> = (0..4)
            .map(|_| world.spawn(ComponentBundle::new().with(Tag)))
            .collect();

        let set_pos = move |_w: &World| {
            Proposals::from_iter(ids.iter().map(|&e| Proposal::set(e, Position(1, 1))))
        };

        let mut phase = Phase::new("act")
            .with_default_strategy(DefaultStrategy::LastWriteWins)
            .with_system(set_pos);
        if parallel {
            phase = phase.parallel().parallel_reduce();
        }

        Schedule::new()
            .instrumented()
            .with_phase(phase)
            .with_metric(|w: &World| Live(w.query().with::<Tag>().into_iter().count()))
            .step(&mut world)
    };

    let serial = run(false);
    let parallel = run(true);

    assert_eq!(
        serial.phase("act").map(|p| p.proposals()),
        parallel.phase("act").map(|p| p.proposals()),
    );
    assert_eq!(
        serial.phase("act").map(|p| p.groups()),
        parallel.phase("act").map(|p| p.groups()),
    );
    assert_eq!(
        serial.metric::<Live>().map(|m| m.0),
        parallel.metric::<Live>().map(|m| m.0),
    );
}

// D12.10 — calling Phase::step directly returns counts with a zero elapsed (the
// phase does not time itself).
#[test]
fn direct_phase_step_reports_counts_with_zero_elapsed() {
    let mut world = world();
    let e = world.spawn(ComponentBundle::new().with(Tag));

    let set = move |_w: &World| Proposals::from_iter([Proposal::set(e, Position(1, 1))]);

    let report = Phase::new("p")
        .with_default_strategy(DefaultStrategy::LastWriteWins)
        .with_system(set)
        .step(&mut world);

    assert_eq!(report.elapsed(), Duration::ZERO);
    assert_eq!(report.proposals(), 1);
    assert_eq!(report.spawns(), 0);
    assert_eq!(report.despawns(), 0);
    assert_eq!(report.groups(), 1);
}
