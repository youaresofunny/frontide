//! FRONTIDE Render Layer – smooth client-side playback for authoritative snapshots.

use bevy_ecs::{schedule::ScheduleLabel, system::Resource};

/// Canonical snapshot flag names shared between producer and consumer.
pub mod flags {
    pub const MOVING: &str = "moving";
    pub const BLOCK_EXTRAPOLATION: &str = "block_extrapolation";
    pub const FOW_EDGE: &str = "fow_edge";
    pub const ATTACKING: &str = "attacking";
}

mod components;
mod systems;
mod timeline;
mod types;

#[cfg(feature = "debug_overlay")]
mod debug;

#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub struct RenderSchedule;

#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct RenderHeadState {
    pub apply_head: u64,
    pub render_head: u64,
}

pub use components::{
    InterpConfig, NetEntityId, RenderAnimState, RenderProxy, RenderScalarChannels, RenderSettings,
    RenderTransform, ScalarChannel, TransformPolicy,
};
pub use systems::{
    enqueue_sim_snapshot, enqueue_snapshot, FrontideRenderPlugin, RenderDebugSettings,
};
pub use timeline::{
    InterpMode, RenderDelayMetrics, RenderDelayState, RenderStallState, RenderTimeline,
    RenderTimelineMetrics, SampleWindow, SnapshotInbox,
};
pub use types::{AnimSample, FrameSnapshot, SnapshotTime, TransformSample, UnitSnapshot};

#[cfg(feature = "debug_overlay")]
pub use debug::RenderDebugPlugin;
