use bevy::log::warn;
use bevy::prelude::*;
use bevy::time::Fixed;
use frontide_combat::{Health, WeaponSpec, WeaponState};
use frontide_core::{SimIdComponent, SimTick};
use frontide_render::{
    flags, FrameSnapshot, InterpConfig, NetEntityId, RenderProxy, RenderScalarChannels,
    RenderTransform, ScalarChannel, SnapshotInbox, SnapshotTime, TransformSample, UnitSnapshot,
};

use crate::components::{Creep, Path, Position};
use crate::geometry::iso_from_sim;
use frontide_net_client::{NetClientEndpoint, NetConfig, NetFrameState, NetReadyState};
use frontide_snapshot::take_snapshot;
use smallvec::SmallVec;
use std::collections::{HashMap, VecDeque};
use xxhash_rust::xxh3::xxh3_64;

pub(crate) const MOVING_SPEED_THRESHOLD: f32 = 0.4;
const MOVING_SPEED_THRESHOLD_SQ: f32 = MOVING_SPEED_THRESHOLD * MOVING_SPEED_THRESHOLD;

#[derive(Resource, Default)]
pub(crate) struct RenderVelocityCache {
    entries: HashMap<u64, (Vec3, f64)>,
}

impl RenderVelocityCache {
    pub fn sample(&mut self, net_id: NetEntityId, pos: Vec3, secs: f64) -> Vec3 {
        let entry = self.entries.insert(net_id.0, (pos, secs));
        if let Some((prev_pos, prev_secs)) = entry {
            let dt = (secs - prev_secs).max(f64::EPSILON);
            let dt_f32 = dt as f32;
            if dt_f32 > f32::EPSILON {
                return (pos - prev_pos) / dt_f32;
            }
        }
        Vec3::ZERO
    }
}

#[derive(Resource, Default)]
pub(crate) struct StateHashBuffer {
    entries: VecDeque<StateHashEntry>,
}

impl StateHashBuffer {
    pub fn push(&mut self, tick: u32, hash: u64) {
        self.entries.push_back(StateHashEntry { tick, hash });
        // keep buffer from growing unbounded
        while self.entries.len() > 256 {
            self.entries.pop_front();
        }
    }

    pub fn pop_front(&mut self) -> Option<StateHashEntry> {
        self.entries.pop_front()
    }

    pub fn peek(&self) -> Option<StateHashEntry> {
        self.entries.front().copied()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct StateHashEntry {
    pub tick: u32,
    pub hash: u64,
}

#[derive(Resource, Default, Clone, Copy, Debug)]
pub(crate) struct StateHashStatus {
    pub last_reported_tick: Option<u32>,
    pub last_reported_hash: Option<u64>,
}

/// Exclusive system that captures the canonical world hash via the snapshot registry.
pub(crate) fn capture_world_hash_system(world: &mut World) {
    let capture = {
        let net_config = world
            .get_resource::<NetConfig>()
            .map(|cfg| cfg.is_client())
            .unwrap_or(false);
        if !net_config {
            if let Some(mut buffer) = world.get_resource_mut::<StateHashBuffer>() {
                buffer.clear();
            }
            return;
        }
        let ready = world
            .get_resource::<NetReadyState>()
            .map(|state| state.running())
            .unwrap_or(false);
        if !ready {
            if let Some(mut buffer) = world.get_resource_mut::<StateHashBuffer>() {
                buffer.clear();
            }
            return;
        }
        let interval = world
            .get_resource::<NetReadyState>()
            .map(|state| u32::from(state.state_hash_interval()))
            .unwrap_or(0);
        interval
    };

    if capture == 0 {
        if let Some(mut buffer) = world.get_resource_mut::<StateHashBuffer>() {
            buffer.clear();
        }
        return;
    }

    let entry = match compute_world_state_hash(world) {
        Some(entry) => entry,
        None => return,
    };

    if let Some(mut buffer) = world.get_resource_mut::<StateHashBuffer>() {
        buffer.push(entry.tick, entry.hash);
    }
}

pub(crate) fn compute_world_state_hash(world: &mut World) -> Option<StateHashEntry> {
    let (meta, bytes) = match take_snapshot(world) {
        Ok(result) => result,
        Err(err) => {
            warn!("failed to capture world snapshot for hashing: {err}");
            return None;
        }
    };
    let tick_u64 = meta.tick.0;
    let tick = u32::try_from(tick_u64).unwrap_or(u32::MAX);
    let hash = xxh3_64(&bytes);
    Some(StateHashEntry { tick, hash })
}

/// Ensure all simulation entities with a `SimIdComponent` are tagged for render interpolation.
pub(crate) fn ensure_render_proxies(
    mut commands: Commands,
    query: Query<
        (Entity, &SimIdComponent),
        (
            With<Position>,
            Without<RenderProxy>,
            Without<RenderTransform>,
            Without<RenderScalarChannels>,
        ),
    >,
) {
    for (entity, sim_id) in &query {
        commands.entity(entity).insert((
            RenderProxy {
                net_id: NetEntityId(sim_id.0 .0),
            },
            RenderTransform,
            InterpConfig::default(),
            RenderScalarChannels::default(),
        ));
    }
}

/// Ensures scalar channels exist for render-managed interpolation.
pub(crate) fn ensure_render_scalar_channels(
    mut query: Query<(
        &mut RenderScalarChannels,
        Option<&Health>,
        Option<&WeaponState>,
    )>,
) {
    for (mut channels, health, weapon_state) in &mut query {
        if health.is_some() {
            ensure_channel(&mut channels.entries, "health");
        }
        if weapon_state.is_some() {
            ensure_channel(&mut channels.entries, "cooldown");
        }
    }
}

fn ensure_channel(entries: &mut SmallVec<[ScalarChannel; 4]>, name: &'static str) {
    if entries.iter().any(|entry| entry.name == name) {
        return;
    }
    entries.push(ScalarChannel::new(name));
}

/// Capture authoritative positions after each fixed-tick and enqueue a render snapshot.
#[allow(clippy::too_many_arguments)]
pub(crate) fn capture_render_snapshots(
    mut inbox: ResMut<SnapshotInbox>,
    sim_tick: Res<SimTick>,
    time: Res<Time<Fixed>>,
    mut velocity_cache: ResMut<RenderVelocityCache>,
    path: Res<Path>,
    query: Query<(
        &SimIdComponent,
        &Position,
        Option<&Health>,
        Option<&Creep>,
        Option<&WeaponSpec>,
        Option<&WeaponState>,
    )>,
) {
    if query.is_empty() {
        return;
    }

    let time = SnapshotTime {
        tick: sim_tick.0,
        secs: time.elapsed_seconds_f64(),
    };
    let mut render_frame = FrameSnapshot::new(time);

    for (sim_id, position, health, creep, weapon_spec, weapon_state) in &query {
        let iso = iso_from_sim(position.0);
        let net_id = NetEntityId(sim_id.0 .0);
        let pos = Vec3::new(iso.x, iso.y, 0.0);
        let velocity = velocity_cache.sample(net_id, pos, time.secs);
        let transform_sample = TransformSample::new(pos, Quat::IDENTITY, velocity);

        let mut render_unit = UnitSnapshot::default();
        render_unit.transform = Some(transform_sample.clone());
        if let (Some(health), Some(creep_data)) = (health, creep) {
            let max_hp = creep_data.max_hp.max(1) as f32;
            let hp = health.hp.max(0) as f32;
            let fraction = (hp / max_hp).clamp(0.0, 1.0);
            render_unit.scalars.push(("health", fraction));
            render_unit.flags.push(("boss", creep_data.boss));
            if is_near_fog_edge(creep_data, &path) {
                render_unit.flags.push((flags::FOW_EDGE, true));
                render_unit.flags.push((flags::BLOCK_EXTRAPOLATION, true));
            }
        }
        if velocity.length_squared() >= MOVING_SPEED_THRESHOLD_SQ {
            render_unit.flags.push((flags::MOVING, true));
        }
        if let (Some(spec), Some(state)) = (weapon_spec, weapon_state) {
            let cadence = spec.cadence.max(1);
            let ratio = (state.cooldown.min(cadence) as f32) / cadence as f32;
            render_unit.scalars.push(("cooldown", ratio));
            if !state.is_ready() {
                render_unit.flags.push((flags::ATTACKING, true));
            }
        }

        render_frame.units.insert(net_id, render_unit);
    }

    if !render_frame.units.is_empty() {
        inbox.push(render_frame);
    }
}

pub(crate) fn is_near_fog_edge(creep: &Creep, path: &Path) -> bool {
    let lane = match path.lanes.get(creep.lane) {
        Some(lane) => lane,
        None => return true,
    };
    let len = lane.len().max(1);
    creep.waypoint_index <= 1 || creep.waypoint_index + 2 >= len
}

/// Reports hashed state entries to the networking runtime based on the negotiated interval.
pub(crate) fn report_state_hashes(
    net_config: Option<Res<NetConfig>>,
    ready_state: Option<Res<NetReadyState>>,
    frame_state: Option<Res<NetFrameState>>,
    endpoint: Option<NonSendMut<NetClientEndpoint>>,
    buffer: Option<ResMut<StateHashBuffer>>,
    mut status: ResMut<StateHashStatus>,
) {
    let Some(net_config) = net_config else {
        return;
    };
    if !net_config.is_client() {
        return;
    }
    let Some(ready_state) = ready_state else {
        return;
    };
    if !ready_state.running() {
        return;
    }
    let interval = u32::from(ready_state.state_hash_interval());
    if interval == 0 {
        if let Some(mut buf) = buffer {
            buf.clear();
        }
        return;
    }
    let Some(frame_state) = frame_state else {
        return;
    };
    let mut endpoint = match endpoint {
        Some(endpoint) => endpoint,
        None => return,
    };
    let mut buffer = match buffer {
        Some(buffer) => buffer,
        None => return,
    };
    let max_tick = frame_state.last_applied();
    while let Some(entry) = buffer.peek() {
        if entry.tick > max_tick {
            break;
        }
        let entry = buffer.pop_front().expect("state hash entry");
        if entry.tick == 0 || entry.tick % interval != 0 {
            continue;
        }
        endpoint.report_state_hash(entry.tick, entry.hash);
        endpoint.record_world_hash(SimTick(entry.tick as u64), entry.hash);
        status.last_reported_tick = Some(entry.tick);
        status.last_reported_hash = Some(entry.hash);
    }
}
