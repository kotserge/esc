//! Guards that the public surface is reachable from the **crate root**, not only the prelude.
//! This test is a compile-time assertion: if any name below stops resolving at `esc::`, it fails to build.
// The imports are the assertion; nothing uses them
#![allow(unused_imports)]

use esc::{
    Changes, Component, ComponentBundle, ComponentChange, Conditional, DefaultStrategy, EntityId,
    IntoErasedMutSystem, PendingEvents, PendingQuery, Phase, PhaseReport, Proposal, Proposals,
    Query, Reducer, Resource, Schedule, StepReport, System, SystemExt, World,
};

#[test]
fn crate_root_and_prelude_name_the_same_surface() {
    // Names the formerly prelude-only types through the crate-root path directly.
    fn _resolves(_: Option<esc::StepReport>, _: Option<esc::PhaseReport>, _: Option<esc::World>) {}
}
