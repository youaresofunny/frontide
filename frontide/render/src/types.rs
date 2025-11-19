use bevy_math::{Quat, Vec3};
use hashbrown::HashMap;
use smallvec::SmallVec;

use crate::components::NetEntityId;

/// Authoritative snapshot timestamp in both tick space and seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapshotTime {
    /// Simulation tick index.
    pub tick: u64,
    /// Authoritative monotonic time in seconds.
    pub secs: f64,
}

/// Transform sample captured from the authoritative simulation.
#[derive(Clone, Debug, PartialEq)]
pub struct TransformSample {
    pub pos: Vec3,
    pub rot: Quat,
    pub vel: Vec3,
}

impl TransformSample {
    /// Convenience constructor.
    pub fn new(pos: Vec3, rot: Quat, vel: Vec3) -> Self {
        Self { pos, rot, vel }
    }
}

/// Animation clip sample (clip identifier + normalised playback position).
#[derive(Clone, Debug, PartialEq)]
pub struct AnimSample {
    pub clip: &'static str,
    pub normalized_time: f32,
}

/// Snapshot for a single entity at a given tick.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UnitSnapshot {
    pub transform: Option<TransformSample>,
    pub scalars: SmallVec<[(&'static str, f32); 8]>,
    pub anim: Option<AnimSample>,
    pub flags: SmallVec<[(&'static str, bool); 8]>,
}

/// Authoritative frame snapshot containing all relevant entity channels.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameSnapshot {
    pub time: SnapshotTime,
    pub units: HashMap<NetEntityId, UnitSnapshot>,
}

impl FrameSnapshot {
    /// Creates an empty snapshot for the specified tick/time.
    pub fn new(time: SnapshotTime) -> Self {
        Self {
            time,
            units: HashMap::new(),
        }
    }
}
