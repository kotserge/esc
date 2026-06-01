#![doc = include_str!("../README.md")]

mod change_log;
mod column;
mod component;
mod entity;
mod erased;
mod phase;
mod proposal;
mod query;
mod reducer;
mod report;
mod resource;
mod schedule;
mod system;
mod world;

// The `prelude` below is the single source of truth for the public surface. Re-export it at the
// crate root so `use esc::World;` and `use esc::prelude::*;` name exactly the same set — there is
// no second list to drift out of sync (this is what once left `StepReport` prelude-only).
pub use crate::prelude::*;

/// Re-exports the full public API for `use esc::prelude::*;`.
pub mod prelude {
    pub use crate::change_log::PendingEvents;
    pub use crate::component::{Changes, Component, ComponentBundle, ComponentChange};
    pub use crate::entity::EntityId;
    pub use crate::erased::IntoErasedMutSystem;
    pub use crate::phase::{DefaultStrategy, Phase};
    pub use crate::proposal::{Proposal, Proposals};
    pub use crate::query::{PendingQuery, Query};
    pub use crate::reducer::Reducer;
    pub use crate::report::{PhaseReport, StepReport};
    pub use crate::resource::Resource;
    pub use crate::schedule::Schedule;
    pub use crate::system::{Conditional, System, SystemExt};
    pub use crate::world::World;
}
