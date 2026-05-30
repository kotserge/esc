//! ESC — an ECS variant built around **proposal-based mutation with per-component reducers**.
//!
//! Systems are read-only: a [`System`] inspects the [`World`] and emits [`Proposal`]s
//! instead of mutating it. A [`Schedule`] collects every proposal, groups the changes
//! per `(component type, entity)`, and lets the registered [`Reducer`] collapse each
//! group into the next value. Mutation is applied once, after reduction.
//!
//! The integration tests are worked examples; `tests/it-conway-game-of-life.rs` is the
//! canonical one. Import the public API from the crate root or the [`prelude`].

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

pub use crate::change_log::PendingEvents;
pub use crate::component::{Changes, Component, ComponentBundle, ComponentChange};
pub use crate::entity::EntityId;
pub use crate::erased::IntoErasedMutSystem;
pub use crate::phase::{DefaultStrategy, Phase};
pub use crate::proposal::{Proposal, Proposals};
pub use crate::query::{PendingQuery, Query};
pub use crate::reducer::Reducer;
pub use crate::report::PhaseReport;
pub use crate::resource::Resource;
pub use crate::schedule::Schedule;
pub use crate::system::{Conditional, System, SystemExt};
pub use crate::world::World;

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
