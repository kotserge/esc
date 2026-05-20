mod component;
mod entity;
mod erased;
mod proposal;
mod query;
mod reducer;
mod resource;
mod schedule;
mod system;
mod world;

pub use crate::component::{Component, ComponentChange, Components};
pub use crate::entity::EntityId;
pub use crate::proposal::Proposal;
pub use crate::query::Query;
pub use crate::reducer::Reducer;
pub use crate::resource::Resource;
pub use crate::schedule::Schedule;
pub use crate::system::System;
pub use crate::world::World;

pub mod prelude {
    pub use crate::component::{Component, ComponentChange, Components};
    pub use crate::entity::EntityId;
    pub use crate::proposal::Proposal;
    pub use crate::query::Query;
    pub use crate::reducer::Reducer;
    pub use crate::resource::Resource;
    pub use crate::schedule::Schedule;
    pub use crate::system::System;
    pub use crate::world::World;
}
