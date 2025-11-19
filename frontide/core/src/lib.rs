//! FRONTIDE Core – deterministic RTS primitives (time, numerics, RNG, determinism helpers).

pub mod determinism;
pub mod ids;
pub mod num;
pub mod rng;
pub mod snapshot;
pub mod time;

pub use determinism::{DeterminismConfig, DeterminismLog, DeterminismRecord};
pub use ids::{assign_sim_ids, SimId, SimIdAllocator, SimIdComponent};
pub use num::{sim_clamp, sim_clamp_unit, SimNum, SimVec2};
pub use rng::{DeterministicRng, RngStreamId};
pub use snapshot::{
    register_snapshot_component, SnapshotComponentEntry, SnapshotComponentId,
    SnapshotComponentRegistry,
};
pub use time::{
    flag_main_schedule_violation, FixedCoreSet, FixedSimConfig, FixedSimPlugin, FixedSimSchedule,
    SimTick,
};
