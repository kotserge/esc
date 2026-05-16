pub mod component;
pub mod entity;
pub mod query;
pub mod reducer;
pub mod schedule;
pub mod system;
pub mod world;

pub mod prelude {
    pub use crate::component::Component;
    pub use crate::entity::EntityId;
    pub use crate::query::Query;
    pub use crate::reducer::{ComponentChange, Reducer};
    pub use crate::schedule::Schedule;
    pub use crate::system::{Proposal, System};
    pub use crate::world::{BoundaryConditions, Metadata, World};
}
