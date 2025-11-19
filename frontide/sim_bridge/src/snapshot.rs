#![allow(missing_docs)]

use std::fmt::Debug;
use std::sync::{Arc, Mutex};

use bevy_ecs::world::World;
use frontide_snapshot::{self, SnapshotError as EngineSnapshotError};
use thiserror::Error;

/// Default number of bytes per snapshot payload chunk.
pub const DEFAULT_SNAPSHOT_CHUNK_SIZE: usize = 8 * 1024;

/// Chunked snapshot payload passed to the networking layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotData {
    /// Tick represented by the snapshot.
    pub base_tick: u32,
    /// Binary chunks comprising the snapshot payload.
    pub chunks: Vec<Vec<u8>>,
}

/// Errors returned by snapshot producers.
#[derive(Debug, Error)]
pub enum SnapshotCaptureError {
    /// Underlying snapshot subsystem failed.
    #[error(transparent)]
    Engine(#[from] EngineSnapshotError),
    /// Snapshot source could not be accessed (e.g., poisoned lock).
    #[error("failed to access world for snapshot: {0}")]
    Access(String),
    /// Snapshot meta verified against the requested tick failed.
    #[error("snapshot tick mismatch (requested {requested}, captured {captured})")]
    TickMismatch { requested: u32, captured: u32 },
    /// Captured tick cannot be represented in networking range.
    #[error("snapshot tick {captured} exceeds networking range")]
    TickOutOfRange { captured: u64 },
    /// Snapshot produced no payload data.
    #[error("snapshot payload is empty")]
    Empty,
}

/// Trait implemented by simulation hosts that can materialise snapshots on demand.
pub trait SnapshotProducer: Send + Debug {
    /// Captures a snapshot for the given `base_tick` and returns chunked payload data.
    fn capture_snapshot(&mut self, base_tick: u32) -> Result<SnapshotData, SnapshotCaptureError>;
}

/// Snapshot producer that wraps a Bevy `World` and uses the `frontide_snapshot` crate.
#[derive(Debug)]
pub struct WorldSnapshotProducer {
    world: Arc<Mutex<World>>,
    chunk_size: usize,
}

impl WorldSnapshotProducer {
    /// Creates a producer using the default chunk size (8&nbsp;KiB).
    pub fn new(world: Arc<Mutex<World>>) -> Self {
        Self::with_chunk_size(world, DEFAULT_SNAPSHOT_CHUNK_SIZE)
    }

    /// Creates a producer with a custom chunk size (minimum 512 bytes).
    pub fn with_chunk_size(world: Arc<Mutex<World>>, chunk_size: usize) -> Self {
        let chunk_size = chunk_size.max(512);
        Self { world, chunk_size }
    }
}

impl SnapshotProducer for WorldSnapshotProducer {
    fn capture_snapshot(&mut self, base_tick: u32) -> Result<SnapshotData, SnapshotCaptureError> {
        let mut world = self
            .world
            .lock()
            .map_err(|err| SnapshotCaptureError::Access(err.to_string()))?;

        let (meta, bytes) = frontide_snapshot::take_snapshot(&mut *world)?;

        // Ensure the captured tick matches the scheduler's expectation when provided.
        let captured = meta.tick.0;
        let captured_u32 = u32::try_from(captured)
            .map_err(|_| SnapshotCaptureError::TickOutOfRange { captured })?;
        if base_tick != 0 && base_tick != captured_u32 {
            return Err(SnapshotCaptureError::TickMismatch {
                requested: base_tick,
                captured: captured_u32,
            });
        }

        if bytes.is_empty() {
            return Err(SnapshotCaptureError::Empty);
        }

        let chunks = bytes
            .chunks(self.chunk_size)
            .map(|chunk| chunk.to_vec())
            .collect();

        Ok(SnapshotData {
            base_tick: captured_u32,
            chunks,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::world::World;
    use frontide_core::{rng::RngSeed, SimTick, SnapshotComponentRegistry};
    use frontide_snapshot::{SnapshotArena, SnapshotMetadata};

    fn world_with_registry() -> Arc<Mutex<World>> {
        let mut world = World::default();
        world.insert_resource(SimTick(1));
        world.insert_resource(RngSeed(123));
        world.insert_resource(SnapshotArena::default());
        world.insert_resource(SnapshotMetadata::default());
        world.insert_resource(SnapshotComponentRegistry::default());
        Arc::new(Mutex::new(world))
    }

    #[test]
    fn producer_captures_and_chunks() {
        let world = world_with_registry();
        let chunk_size = 512;
        let mut producer = WorldSnapshotProducer::with_chunk_size(world, chunk_size);
        let data = producer.capture_snapshot(0).expect("snapshot captured");
        assert_eq!(data.base_tick, 1);
        assert!(!data.chunks.is_empty());
        assert!(data.chunks.iter().all(|chunk| chunk.len() <= chunk_size));
    }
}
