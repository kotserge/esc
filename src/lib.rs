mod bundle;
mod component;
mod entity;
mod erased;
mod query;
mod reducer;
mod resource;
mod schedule;
mod system;
mod world;

pub use crate::bundle::ComponentBundle;
pub use crate::component::Component;
pub use crate::entity::EntityId;
pub use crate::query::Query;
pub use crate::reducer::{ComponentChange, Reducer};
pub use crate::resource::Resource;
pub use crate::schedule::Schedule;
pub use crate::system::{Proposal, System};
pub use crate::world::World;

pub mod prelude {
    pub use crate::bundle::ComponentBundle;
    pub use crate::component::Component;
    pub use crate::entity::EntityId;
    pub use crate::query::Query;
    pub use crate::reducer::{ComponentChange, Reducer};
    pub use crate::resource::Resource;
    pub use crate::schedule::Schedule;
    pub use crate::system::{Proposal, System};
    pub use crate::world::World;
}
