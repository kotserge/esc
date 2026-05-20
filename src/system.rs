use crate::{proposal::Proposal, world::World};

pub trait System: Send + Sync {
    fn run(&self, world: &World) -> Vec<Proposal>;
}

impl<F> System for F
where
    F: Fn(&World) -> Vec<Proposal> + Send + Sync,
{
    fn run(&self, w: &World) -> Vec<Proposal> {
        self(w)
    }
}
