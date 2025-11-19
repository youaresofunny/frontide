use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

/// Stable identifier used for deterministic ordering when entity indices are insufficient.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SimId(pub u64);

#[derive(Resource, Default)]
pub struct SimIdAllocator {
    counter: AtomicU64,
}

impl SimIdAllocator {
    pub fn next(&self) -> SimId {
        SimId(self.counter.fetch_add(1, Ordering::Relaxed))
    }

    pub fn reset(&self) {
        self.counter.store(0, Ordering::Relaxed);
    }

    pub fn set_next(&self, next: u64) {
        self.counter.store(next, Ordering::Relaxed);
    }
}

/// Wrapper component storing a `SimId` directly on entities.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SimIdComponent(pub SimId);

/// Utility system that assigns `SimIdComponent` to any entity missing the component.
pub fn assign_sim_ids(
    mut commands: Commands,
    allocator: Res<SimIdAllocator>,
    query: Query<Entity, Without<SimIdComponent>>,
) {
    for entity in &query {
        let id = allocator.next();
        commands.entity(entity).insert(SimIdComponent(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocator_assigns_monotonic_ids() {
        let allocator = SimIdAllocator::default();
        let a = allocator.next();
        let b = allocator.next();
        assert!(b.0 > a.0);
    }
}
