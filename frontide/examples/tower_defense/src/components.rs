use std::collections::HashSet;
use std::f32::consts::TAU;

use bevy::prelude::*;
use bevy::render::mesh::Mesh;
use bevy::sprite::{ColorMaterial, TextureAtlasLayout};
use frontide_core::SimVec2;
use serde::{Deserialize, Serialize};

use crate::{
    constants::CAMERA_ZOOM_LEVELS,
    data::{TowerKind, WaveDefinition},
};
use frontide_orders::PlayerId;

pub(crate) const SPATIAL_LAYER_CREEP: u32 = 0b0001;
pub(crate) const SPATIAL_LAYER_TOWER: u32 = 0b0010;

#[derive(Resource, Clone)]
pub(crate) struct TowerDefenseSprites {
    pub texture: Handle<Image>,
    pub layout: Handle<TextureAtlasLayout>,
}

#[derive(Component, Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Position(pub SimVec2);

#[derive(Component)]
pub(crate) struct IsometricCamera;

#[derive(Component)]
pub(crate) struct HealthBarRoot {
    pub max_width: f32,
    pub max_hp: i32,
    pub smoothed_fraction: f32,
}

#[derive(Component)]
pub(crate) struct HealthBarFill;

#[derive(Component)]
pub(crate) struct LanePressureContainer;

#[derive(Component)]
pub(crate) struct LanePressureLabel {
    pub lane: usize,
}

#[derive(Component)]
pub(crate) struct LanePressureFill {
    pub lane: usize,
}

#[derive(Component)]
pub(crate) struct LaneMinimapMarker {
    pub lane: usize,
    pub base_size: f32,
    pub base_color: Color,
}

#[derive(Resource)]
pub(crate) struct IsoTileAssets {
    pub mesh: Handle<Mesh>,
    pub background: Handle<ColorMaterial>,
    pub build: Handle<ColorMaterial>,
    pub road: Handle<ColorMaterial>,
    pub goal: Handle<ColorMaterial>,
}

#[derive(Resource, Default)]
pub(crate) struct IsoColorCache {
    entries: Vec<([u8; 4], Handle<ColorMaterial>)>,
}

impl IsoColorCache {
    pub(crate) fn material_handle(
        &mut self,
        materials: &mut Assets<ColorMaterial>,
        color: Color,
    ) -> Handle<ColorMaterial> {
        let key = encode_color(color);
        if let Some((_, handle)) = self.entries.iter().find(|(existing, _)| *existing == key) {
            return handle.clone();
        }
        let handle = materials.add(ColorMaterial::from(color));
        self.entries.push((key, handle.clone()));
        handle
    }
}

#[derive(Component, Debug, Serialize, Deserialize)]
pub(crate) struct Creep {
    pub lane: usize,
    pub waypoint_index: usize,
    pub leaked: bool,
    pub bounty: i32,
    pub leak_damage: i32,
    pub max_hp: i32,
    pub boss: bool,
}

#[derive(Component, Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Tower {
    pub kind: TowerKind,
    pub level: usize,
    pub owner: PlayerId,
}

#[derive(Component, Clone)]
pub(crate) struct TowerVisual {
    pub projectile_color: Color,
    pub projectile_index: usize,
    pub material: Handle<ColorMaterial>,
}

#[derive(Component)]
pub(crate) struct MuzzleFlash {
    pub life: f32,
    pub max_life: f32,
}

#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct PendingRemoval {
    pub remaining_ticks: u8,
}

#[derive(Resource)]
pub(crate) struct Path {
    pub lanes: Vec<Vec<SimVec2>>,
}

#[derive(Resource)]
pub(crate) struct IsoCameraState {
    pub target: Vec3,
    pub zoom_index: usize,
    position: Vec3,
    velocity: Vec2,
    idle_phase: f32,
    idle_amplitude: f32,
}

impl IsoCameraState {
    pub fn new(target: Vec3, zoom_index: usize) -> Self {
        Self {
            target,
            zoom_index,
            position: target,
            velocity: Vec2::ZERO,
            idle_phase: 0.0,
            idle_amplitude: 6.0,
        }
    }

    pub(crate) fn current_zoom(&self) -> f32 {
        CAMERA_ZOOM_LEVELS[self.zoom_index]
    }

    pub fn integrate(&mut self, dt: f32, stall_boost: bool) {
        let dt = dt.clamp(0.0, 0.1);
        let frequency = if stall_boost { 5.0 } else { 4.0 };
        let damping = 2.0 * frequency;
        let delta = Vec2::new(
            self.target.x - self.position.x,
            self.target.y - self.position.y,
        );
        let accel = delta * (frequency * frequency) - self.velocity * damping;
        self.velocity += accel * dt;
        self.position.x += self.velocity.x * dt;
        self.position.y += self.velocity.y * dt;
        self.position.z = self.target.z;

        let idle_speed = if stall_boost { 0.7 } else { 0.35 };
        self.idle_phase = (self.idle_phase + idle_speed * dt).fract();
        self.idle_amplitude = if stall_boost { 8.0 } else { 6.0 };
    }

    pub fn camera_translation(&self) -> Vec3 {
        let bob = (self.idle_phase * TAU).sin() * self.idle_amplitude;
        Vec3::new(self.position.x, self.position.y + bob, self.position.z)
    }

    pub fn snap_to(&mut self, target: Vec3) {
        self.target = target;
        self.position = target;
        self.velocity = Vec2::ZERO;
    }
}

#[derive(Resource, Default)]
pub(crate) struct IntroFlyover {
    pub active: bool,
    pub segments: Vec<Vec3>,
    pub ticks_per_segment: u32,
    pub tick_in_segment: u32,
    pub current_index: usize,
}

impl IntroFlyover {
    pub(crate) fn new(segments: Vec<Vec3>, ticks_per_segment: u32) -> Self {
        let active = segments.len() > 1;
        Self {
            active,
            segments,
            ticks_per_segment: ticks_per_segment.max(1),
            tick_in_segment: 0,
            current_index: 0,
        }
    }
}

#[derive(Resource)]
pub(crate) struct Road {
    pub lanes: Vec<Vec<(i32, i32)>>,
    pub build_tiles: Vec<(i32, i32)>,
    pub build_tile_set: HashSet<(i32, i32)>,
    #[allow(dead_code)]
    pub goal: (i32, i32),
    pub world_min: Vec2,
    pub world_max: Vec2,
    pub iso_center: Vec2,
    pub lane_focus_points: Vec<Vec3>,
}

impl Road {
    pub(crate) fn is_build_tile(&self, tile: (i32, i32)) -> bool {
        self.build_tile_set.contains(&tile)
    }
}

pub(crate) struct LaneSnapshot {
    pub counts: Vec<u32>,
    pub integrity: Vec<f32>,
    pub alive: u32,
}

#[derive(Resource)]
pub(crate) struct SpawnGate {
    pub cooldown: u32,
    pub intermission: u32,
    pub waves: Vec<WaveDefinition>,
    pub current_wave: usize,
    pub group_index: usize,
    pub spawned_in_group: u32,
}

impl SpawnGate {
    pub(crate) fn all_finished(&self) -> bool {
        self.current_wave >= self.waves.len()
    }
}

#[derive(Resource, Default)]
pub(crate) struct Telemetry {
    pub defeated: u32,
    pub leaks: u32,
    pub total_waves: usize,
    pub completed_waves: usize,
    pub current_wave: Option<usize>,
    pub next_wave_ticks: Option<u32>,
    pub upcoming_wave: Option<String>,
    pub upcoming_description: Option<String>,
    pub upcoming_boss: bool,
}

#[derive(Resource, Default)]
pub(crate) struct BuildQueue {
    pub pending: Vec<BuildRequest>,
}

pub(crate) struct BuildRequest {
    pub position: SimVec2,
    pub kind: TowerKind,
    pub owner: PlayerId,
}

#[derive(Resource, Clone, Copy)]
pub(crate) struct BuildSelection {
    pub current: TowerKind,
}

impl Default for BuildSelection {
    fn default() -> Self {
        Self {
            current: TowerKind::Arrow,
        }
    }
}

#[derive(Resource)]
pub(crate) struct FieldEconomy {
    pub credits: i32,
    pub last_income: i32,
    pub last_interest: i32,
}

#[derive(Resource)]
pub(crate) struct BaseHealth {
    pub hp: i32,
    pub max: i32,
}

#[derive(Resource, Default)]
pub(crate) struct TowerSelection {
    pub selected: Option<Entity>,
}

#[derive(Component)]
pub(crate) struct HoverGhost {
    pub invalid_material: Handle<ColorMaterial>,
    pub base_scale: Vec3,
    pub base_rotation: Quat,
}

#[derive(Component)]
pub(crate) struct ProjectileVisual {
    pub start: SimVec2,
    pub end: SimVec2,
    pub total_ticks: u32,
    pub elapsed_ticks: u32,
}

#[derive(Event)]
pub(crate) struct MuzzleFlashEvent {
    pub position: SimVec2,
    pub color: Color,
}

#[derive(Event)]
pub(crate) struct BuildRejectedEvent {
    pub position: SimVec2,
}

#[derive(Component)]
pub(crate) struct BuildRejectionFlash {
    pub life: f32,
    pub max_life: f32,
}

#[derive(Component)]
pub(crate) struct SelectionMarker {
    pub base_scale: Vec3,
    pub active_scale: Vec3,
    pub base_rotation: Quat,
}

fn encode_color(color: Color) -> [u8; 4] {
    let s = color.to_srgba();
    [
        (s.red.clamp(0.0, 1.0) * 255.0).round() as u8,
        (s.green.clamp(0.0, 1.0) * 255.0).round() as u8,
        (s.blue.clamp(0.0, 1.0) * 255.0).round() as u8,
        (s.alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}
