use bevy_app::prelude::*;
use bevy_ecs::prelude::*;
use bevy_ecs::schedule::ScheduleLabel;
use bevy_time::prelude::*;
use serde::{Deserialize, Serialize};

use crate::ids::{assign_sim_ids, SimIdAllocator};
use crate::snapshot::SnapshotComponentRegistry;

/// Schedule label that hosts all fixed-step simulation systems.
#[derive(ScheduleLabel, Debug, Clone, PartialEq, Eq, Hash)]
pub struct FixedSimSchedule;

/// Resource tracking the current simulation tick.
#[derive(Resource, Default, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SimTick(pub u64);

impl SimTick {
    pub fn advance(&mut self) {
        self.0 = self.0.wrapping_add(1);
    }
}

/// Deterministic clock shared across all fixed-schedule timers.
#[derive(Resource, Default, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SimClock {
    pub tick: u64,
    pub seed: u64,
}

/// Configuration describing how the fixed simulation schedule should tick.
#[derive(Clone, Copy, Debug)]
pub struct FixedSimConfig {
    pub ticks_per_second: u32,
}

impl Default for FixedSimConfig {
    fn default() -> Self {
        Self {
            ticks_per_second: 30,
        }
    }
}

impl FixedSimConfig {
    pub fn as_hz(self) -> f64 {
        self.ticks_per_second as f64
    }
}

/// System ordering for the fixed simulation schedule. Systems must opt into the
/// correct set to make ordering deterministic and explicit.
#[derive(SystemSet, Debug, Hash, PartialEq, Eq, Clone, Copy)]
pub enum FixedCoreSet {
    NetlockRecvWindow,
    NetlockValidate,
    NetlockResync,
    Snapshot,
    TerrainRuntime,
    ApplyCommands,
    Spatial,
    StateMachine,
    StatusEffects,
    TerrainEffects,
    Stats,
    Economy,
    Tech,
    Grid,
    CollisionBroadphase,
    CollisionResolve,
    Pathing,
    Combat,
    Fow,
    Cleanup,
    AdvanceTick,
    RecordTelemetry,
    NetlockSend,
    InspectorCapture,
}

/// Marker resource used as a guard to ensure that no systems in the `Update`
/// schedule mutate simulation state. Mutating systems should live in the fixed
/// schedule where ordering is deterministic.
#[derive(Resource, Default)]
pub struct MainScheduleGuard {
    violated: bool,
}

/// Plugin that sets up the fixed-step simulation schedule and enforces the
/// deterministic workflow.
pub struct FixedSimPlugin {
    pub config: FixedSimConfig,
}

impl Default for FixedSimPlugin {
    fn default() -> Self {
        Self {
            config: FixedSimConfig::default(),
        }
    }
}

impl Plugin for FixedSimPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Time::<Fixed>::from_hz(self.config.as_hz()))
            .init_resource::<SimTick>()
            .init_resource::<SimClock>()
            .init_resource::<MainScheduleGuard>()
            .init_resource::<SimIdAllocator>()
            .init_resource::<SnapshotComponentRegistry>()
            .init_schedule(FixedSimSchedule)
            .configure_sets(
                FixedSimSchedule,
                (
                    (
                        FixedCoreSet::NetlockRecvWindow,
                        FixedCoreSet::NetlockValidate,
                        FixedCoreSet::NetlockResync,
                        FixedCoreSet::Snapshot,
                        FixedCoreSet::TerrainRuntime,
                        FixedCoreSet::ApplyCommands,
                        FixedCoreSet::Spatial,
                        FixedCoreSet::StateMachine,
                        FixedCoreSet::StatusEffects,
                        FixedCoreSet::TerrainEffects,
                        FixedCoreSet::Stats,
                    )
                        .chain(),
                    (
                        FixedCoreSet::Economy.after(FixedCoreSet::Stats),
                        FixedCoreSet::Tech,
                        FixedCoreSet::Grid,
                        FixedCoreSet::CollisionBroadphase,
                        FixedCoreSet::CollisionResolve,
                        FixedCoreSet::Pathing,
                        FixedCoreSet::Combat,
                        FixedCoreSet::Fow,
                        FixedCoreSet::Cleanup,
                        FixedCoreSet::AdvanceTick,
                        FixedCoreSet::RecordTelemetry,
                        FixedCoreSet::NetlockSend,
                        FixedCoreSet::InspectorCapture,
                    )
                        .chain(),
                ),
            )
            .add_systems(
                FixedSimSchedule,
                advance_tick.in_set(FixedCoreSet::AdvanceTick),
            )
            .add_systems(
                FixedSimSchedule,
                assign_sim_ids.in_set(FixedCoreSet::Cleanup),
            )
            .add_systems(Update, reset_main_schedule_guard)
            .add_systems(PostUpdate, assert_main_schedule_pure);
    }
}

pub fn advance_tick(mut tick: ResMut<SimTick>, mut clock: ResMut<SimClock>) {
    tick.advance();
    clock.tick = tick.0;
}

/// Mark the guard indicating that a system in the main schedule mutated
/// simulation state. This will trigger a debug assertion after the frame in
/// development builds, making violations obvious during agent runs.
pub fn flag_main_schedule_violation(world: &mut World) {
    if let Some(mut guard) = world.get_resource_mut::<MainScheduleGuard>() {
        guard.violated = true;
    }
}

fn reset_main_schedule_guard(mut guard: ResMut<MainScheduleGuard>) {
    guard.violated = false;
}

fn assert_main_schedule_pure(guard: Res<MainScheduleGuard>) {
    debug_assert!(
        !guard.violated,
        "Simulation state mutated from Update schedule; hook systems into FixedSimSchedule instead",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_resource_advances() {
        let mut tick = SimTick(41);
        tick.advance();
        assert_eq!(tick.0, 42);
    }

    #[test]
    fn sim_clock_tracks_tick() {
        let mut tick = SimTick(5);
        let mut clock = SimClock { tick: 0, seed: 7 };
        tick.advance();
        clock.tick = tick.0;
        assert_eq!(clock.tick, tick.0);
        assert_eq!(clock.seed, 7);
    }
}
