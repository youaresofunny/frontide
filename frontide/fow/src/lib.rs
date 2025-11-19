use bevy_app::prelude::*;
use bevy_ecs::{prelude::*, system::RunSystemOnce};
use bevy_math::IVec2;
use frontide_core::{
    num::SimNum,
    time::{FixedCoreSet, FixedSimSchedule},
};
use frontide_io::FoWGrid;
use frontide_replay::{hash_with_u64, SnapshotHasher};
use std::collections::VecDeque;

const CLIFF_DIFF_MIN: i32 = 5;
const RAMP_DIFF_MAX: i32 = 2;
const DIRECTIONS: [(i32, i32); 8] = [
    (0, -1),
    (1, 0),
    (0, 1),
    (-1, 0),
    (1, -1),
    (1, 1),
    (-1, 1),
    (-1, -1),
];

/// Configuration for the fog-of-war update pass.
#[derive(Resource, Clone, Copy, Debug)]
pub struct FoWConfig {
    /// Maximum number of steps a ray can travel from the origin sensor.
    pub ray_max_len: u16,
    /// Minimum elevation advantage (in tile-height units) required to see down a cliff.
    pub elev_adv_threshold: SimNum,
    /// Number of ticks a tile remains in memory after losing direct visibility.
    pub memory_ttl_ticks: u32,
}

impl Default for FoWConfig {
    fn default() -> Self {
        Self {
            ray_max_len: 64,
            elev_adv_threshold: SimNum::from_num(1),
            memory_ttl_ticks: 120,
        }
    }
}

/// Plugin wiring the fog-of-war update system into the fixed simulation schedule.
#[derive(Default)]
pub struct FogOfWarPlugin;

impl Plugin for FogOfWarPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<FoWConfig>().add_systems(
            FixedSimSchedule,
            update_fog_of_war.in_set(FixedCoreSet::Fow),
        );
    }
}

/// Component tagging entities that reveal fog-of-war for the owning player.
#[derive(Component, Debug, Clone)]
pub struct FogSensor {
    /// Player index that owns the sensor.
    pub owner: u8,
    /// Radius in tiles.
    pub radius: u32,
    /// Maximum fog weight that this sensor can pierce.
    pub max_weight: u8,
    /// Maximum height difference (in map height units) the sensor can see over.
    pub height_tolerance: u8,
    /// Tile-space origin. Consumers should update this each tick when the
    /// underlying entity moves.
    pub origin: IVec2,
}

impl FogSensor {
    pub fn new(owner: u8, radius: u32, max_weight: u8, height_tolerance: u8) -> Self {
        Self {
            owner,
            radius,
            max_weight,
            height_tolerance,
            origin: IVec2::ZERO,
        }
    }
}

/// Visibility state tracked per player.
#[derive(Clone, Debug)]
struct PlayerFog {
    visible: FogBits,
    memory: Vec<u32>,
}

impl PlayerFog {
    fn new(tile_count: usize) -> Self {
        Self {
            visible: FogBits::new(tile_count),
            memory: vec![0; tile_count],
        }
    }

    fn begin_tick(&mut self) {
        self.visible.clear();
        for ttl in &mut self.memory {
            if *ttl > 0 {
                *ttl -= 1;
            }
        }
    }

    fn mark_visible(&mut self, idx: usize, ttl: u32) {
        self.visible.set(idx);
        self.memory[idx] = ttl;
    }

    fn force_visible(&mut self, idx: usize) {
        self.visible.set(idx);
        self.memory[idx] = u32::MAX;
    }

    fn tile_state(&self, idx: usize) -> FogTileState {
        if self.visible.is_set(idx) {
            FogTileState::Visible
        } else if self.memory[idx] > 0 {
            FogTileState::Memory
        } else {
            FogTileState::Hidden
        }
    }
}

/// Bitset helper for fog tracking.
#[derive(Clone, Debug)]
struct FogBits {
    words: Vec<u64>,
    len: usize,
}

impl FogBits {
    fn new(bits: usize) -> Self {
        let words = (bits + 63) / 64;
        Self {
            words: vec![0; words],
            len: bits,
        }
    }

    fn clear(&mut self) {
        for word in &mut self.words {
            *word = 0;
        }
    }

    fn set(&mut self, idx: usize) {
        if idx >= self.len {
            return;
        }
        let word = idx / 64;
        let bit = idx % 64;
        self.words[word] |= 1u64 << bit;
    }

    fn is_set(&self, idx: usize) -> bool {
        if idx >= self.len {
            return false;
        }
        let word = idx / 64;
        let bit = idx % 64;
        (self.words[word] >> bit) & 1 == 1
    }
}

/// Resource storing fog-of-war data for all players.
#[derive(Resource, Debug)]
pub struct FogOfWarState {
    width: u32,
    height: u32,
    weights: Vec<u8>,
    heights: Vec<u8>,
    cliff_mask: Vec<u8>,
    ramp_chains: Vec<u32>,
    players: Vec<PlayerFog>,
}

impl FogOfWarState {
    pub fn from_layers(grid: &FoWGrid, heights: &[u8], player_count: usize) -> Self {
        let tile_count = (grid.width() * grid.height()) as usize;
        assert_eq!(
            heights.len(),
            tile_count,
            "height layer length must match grid"
        );
        let ramp_mask = if grid.ramp_mask().iter().any(|&b| b != 0) {
            grid.ramp_mask().to_vec()
        } else {
            derive_ramp_mask(grid.width(), grid.height(), heights)
        };
        let cliff_mask = if grid.cliff_mask().iter().any(|&b| b != 0) {
            grid.cliff_mask().to_vec()
        } else {
            derive_cliff_mask(grid.width(), grid.height(), heights)
        };
        let ramp_chains = compute_ramp_chains(grid.width(), grid.height(), &ramp_mask);

        let mut players = Vec::with_capacity(player_count);
        for _ in 0..player_count {
            players.push(PlayerFog::new(tile_count));
        }

        Self {
            width: grid.width(),
            height: grid.height(),
            weights: grid.weights().to_vec(),
            heights: heights.to_vec(),
            cliff_mask,
            ramp_chains,
            players,
        }
    }

    pub fn player_count(&self) -> usize {
        self.players.len()
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn tile_state(&self, player: usize, x: u32, y: u32) -> FogTileState {
        if let Some(idx) = self.tile_index(x, y) {
            if let Some(state) = self.players.get(player) {
                return state.tile_state(idx);
            }
        }
        FogTileState::Hidden
    }

    pub fn force_visible(&mut self, player: usize, x: u32, y: u32) {
        if let Some(idx) = self.tile_index(x, y) {
            if let Some(state) = self.players.get_mut(player) {
                state.force_visible(idx);
            }
        }
    }

    fn tile_index(&self, x: u32, y: u32) -> Option<usize> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some((y * self.width + x) as usize)
    }

    fn tile_count(&self) -> usize {
        (self.width * self.height) as usize
    }

    fn begin_tick(&mut self) {
        for player in &mut self.players {
            player.begin_tick();
        }
    }

    fn mark_visible(&mut self, player: usize, idx: usize, ttl: u32) {
        if let Some(state) = self.players.get_mut(player) {
            state.mark_visible(idx, ttl);
        }
    }

    fn is_cliff_idx(&self, idx: usize) -> bool {
        self.cliff_mask[idx] != 0
    }

    fn ramp_chain(&self, idx: usize) -> u32 {
        self.ramp_chains[idx]
    }

    fn edge_is_cliff(&self, a_idx: usize, b_idx: usize) -> bool {
        if !(self.is_cliff_idx(a_idx) || self.is_cliff_idx(b_idx)) {
            return false;
        }
        let a_h = self.heights[a_idx] as i32;
        let b_h = self.heights[b_idx] as i32;
        (a_h - b_h).abs() >= CLIFF_DIFF_MIN
    }

    #[allow(clippy::too_many_arguments)]
    fn can_traverse_height(
        &self,
        current_idx: usize,
        neighbor_idx: usize,
        origin_height: i32,
        origin_chain: u32,
        current_height: i32,
        current_chain: u32,
        neighbor_height: i32,
        sensor_tolerance: i32,
        elev_adv_threshold: SimNum,
    ) -> bool {
        let neighbor_chain = self.ramp_chain(neighbor_idx);
        let mut allowance = sensor_tolerance;
        if current_chain != 0 && current_chain == neighbor_chain {
            allowance += RAMP_DIFF_MAX;
        } else if origin_chain != 0 && neighbor_chain == origin_chain {
            allowance += RAMP_DIFF_MAX;
        }

        if neighbor_height - current_height > allowance {
            return false;
        }

        if self.edge_is_cliff(current_idx, neighbor_idx) {
            if origin_height <= neighbor_height {
                return false;
            }
            let origin_h = SimNum::from_num(origin_height);
            let neighbor_h = SimNum::from_num(neighbor_height);
            if origin_h - neighbor_h < elev_adv_threshold {
                return false;
            }
        }

        true
    }

    fn write_snapshot(&self, player: usize, hasher: &mut SnapshotHasher) {
        hasher.write_u32(self.width);
        hasher.write_u32(self.height);
        hasher.write_u32(player as u32);
        for &weight in &self.weights {
            hasher.write_u8(weight);
        }
        if let Some(state) = self.players.get(player) {
            for idx in 0..self.tile_count() {
                hasher.write_bool(state.visible.is_set(idx));
                hasher.write_u32(state.memory[idx]);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FogTileState {
    Visible,
    Memory,
    Hidden,
}

fn update_fog_of_war(
    mut state: ResMut<FogOfWarState>,
    config: Res<FoWConfig>,
    sensors: Query<&FogSensor>,
) {
    if state.player_count() == 0 {
        return;
    }

    state.begin_tick();

    let width = state.width();
    let height = state.height();
    let tile_count = state.tile_count();

    for sensor in sensors.iter() {
        let owner = sensor.owner as usize;
        if owner >= state.player_count() {
            continue;
        }
        let radius = sensor.radius as i32;
        if radius <= 0 {
            continue;
        }

        let ox = sensor.origin.x.clamp(0, width as i32 - 1) as u32;
        let oy = sensor.origin.y.clamp(0, height as i32 - 1) as u32;
        let Some(origin_idx) = state.tile_index(ox, oy) else {
            continue;
        };
        if state.weights[origin_idx] > sensor.max_weight {
            continue;
        }

        let mut visited = vec![false; tile_count];
        let mut queue = VecDeque::new();
        queue.push_back((ox, oy, 0u16));
        visited[origin_idx] = true;
        state.mark_visible(owner, origin_idx, config.memory_ttl_ticks);

        let origin_height = state.heights[origin_idx] as i32;
        let origin_chain = state.ramp_chain(origin_idx);
        let radius_sq = radius * radius;

        while let Some((cx, cy, steps)) = queue.pop_front() {
            let current_idx = state.tile_index(cx, cy).unwrap();
            let current_height = state.heights[current_idx] as i32;
            let current_chain = state.ramp_chain(current_idx);

            for (dx, dy) in DIRECTIONS {
                let nx_i = cx as i32 + dx;
                let ny_i = cy as i32 + dy;
                if nx_i < 0 || ny_i < 0 || nx_i >= width as i32 || ny_i >= height as i32 {
                    continue;
                }
                let ox_delta = nx_i - ox as i32;
                let oy_delta = ny_i - oy as i32;
                if ox_delta * ox_delta + oy_delta * oy_delta > radius_sq {
                    continue;
                }
                let next_steps = steps + 1;
                if next_steps > config.ray_max_len {
                    continue;
                }

                let nx = nx_i as u32;
                let ny = ny_i as u32;
                let Some(neighbor_idx) = state.tile_index(nx, ny) else {
                    continue;
                };
                if visited[neighbor_idx] {
                    continue;
                }
                if state.weights[neighbor_idx] > sensor.max_weight {
                    continue;
                }

                let neighbor_height = state.heights[neighbor_idx] as i32;
                if !state.can_traverse_height(
                    current_idx,
                    neighbor_idx,
                    origin_height,
                    origin_chain,
                    current_height,
                    current_chain,
                    neighbor_height,
                    sensor.height_tolerance as i32,
                    config.elev_adv_threshold,
                ) {
                    continue;
                }

                visited[neighbor_idx] = true;
                state.mark_visible(owner, neighbor_idx, config.memory_ttl_ticks);
                queue.push_back((nx, ny, next_steps));
            }
        }
    }
}

fn derive_ramp_mask(width: u32, height: u32, heights: &[u8]) -> Vec<u8> {
    let mut mask = vec![0u8; (width * height) as usize];
    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) as usize;
            let base = heights[idx] as i32;
            let mut is_ramp = false;
            for (dx, dy) in [(1i32, 0), (-1, 0), (0, 1), (0, -1)] {
                let nx = x as i32 + dx;
                let ny = y as i32 + dy;
                if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 {
                    continue;
                }
                let neighbor_idx = (ny as u32 * width + nx as u32) as usize;
                let diff = (heights[neighbor_idx] as i32 - base).abs();
                if diff > 0 && diff <= RAMP_DIFF_MAX {
                    is_ramp = true;
                    break;
                }
            }
            if is_ramp {
                mask[idx] = 1;
            }
        }
    }
    mask
}

fn derive_cliff_mask(width: u32, height: u32, heights: &[u8]) -> Vec<u8> {
    let mut mask = vec![0u8; (width * height) as usize];
    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) as usize;
            let base = heights[idx] as i32;
            let mut is_cliff = false;
            for (dx, dy) in [(1i32, 0), (-1, 0), (0, 1), (0, -1)] {
                let nx = x as i32 + dx;
                let ny = y as i32 + dy;
                if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 {
                    continue;
                }
                let neighbor_idx = (ny as u32 * width + nx as u32) as usize;
                let diff = (heights[neighbor_idx] as i32 - base).abs();
                if diff >= CLIFF_DIFF_MIN {
                    is_cliff = true;
                    break;
                }
            }
            if is_cliff {
                mask[idx] = 1;
            }
        }
    }
    mask
}

fn compute_ramp_chains(width: u32, height: u32, ramp_mask: &[u8]) -> Vec<u32> {
    let mut chains = vec![0u32; (width * height) as usize];
    let mut next_id: u32 = 1;
    let mut queue = VecDeque::new();

    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) as usize;
            if ramp_mask[idx] == 0 || chains[idx] != 0 {
                continue;
            }
            chains[idx] = next_id;
            queue.push_back((x as i32, y as i32));

            while let Some((cx, cy)) = queue.pop_front() {
                for (dx, dy) in [(1i32, 0), (-1, 0), (0, 1), (0, -1)] {
                    let nx = cx + dx;
                    let ny = cy + dy;
                    if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 {
                        continue;
                    }
                    let neighbor_idx = (ny as u32 * width + nx as u32) as usize;
                    if ramp_mask[neighbor_idx] == 0 || chains[neighbor_idx] != 0 {
                        continue;
                    }
                    chains[neighbor_idx] = next_id;
                    queue.push_back((nx, ny));
                }
            }

            next_id = next_id.saturating_add(1);
        }
    }

    chains
}

/// Hash the fog-of-war state for a given player into a deterministic checksum.
pub fn fow_snapshot_hash(world: &World, player: usize) -> u64 {
    let Some(state) = world.get_resource::<FogOfWarState>() else {
        return 0;
    };
    if player >= state.player_count() {
        return 0;
    }
    hash_with_u64(|hasher| {
        state.write_snapshot(player, hasher);
    })
}

/// Compute a fog-of-war hash directly from state for the specified player.
pub fn fow_state_hash(state: &FogOfWarState, player: usize) -> u64 {
    if player >= state.player_count() {
        return 0;
    }
    hash_with_u64(|hasher| {
        state.write_snapshot(player, hasher);
    })
}

/// Advance the fog-of-war system once using the current world state.
pub fn step_fog(world: &mut World) {
    world.run_system_once(update_fog_of_war);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::system::RunSystemOnce;

    fn flat_layers(width: u32, height: u32, weight: u8) -> (FoWGrid, Vec<u8>) {
        let tile_count = (width * height) as usize;
        (
            FoWGrid::new(width, height, vec![weight; tile_count]),
            vec![1; tile_count],
        )
    }

    fn slope_layers() -> (FoWGrid, Vec<u8>) {
        let heights = vec![0, 0, 0, 2, 2, 2, 4, 4, 4];
        (FoWGrid::new(3, 3, vec![0; 9]), heights)
    }

    fn cliff_layers() -> (FoWGrid, Vec<u8>) {
        let heights = vec![
            0, 0, 0, //
            0, 8, 0, //
            0, 0, 0,
        ];
        (FoWGrid::new(3, 3, vec![0; 9]), heights)
    }

    fn world_with_state(grid: FoWGrid, heights: Vec<u8>, players: usize) -> World {
        let mut world = World::default();
        world.insert_resource(FoWConfig::default());
        world.insert_resource(FogOfWarState::from_layers(&grid, &heights, players));
        world
    }

    #[test]
    fn sensor_reveals_tiles_within_radius_and_memory_decays() {
        let (grid, heights) = flat_layers(5, 5, 0);
        let mut world = world_with_state(grid, heights, 1);
        world.insert_resource(FoWConfig {
            memory_ttl_ticks: 2,
            ..Default::default()
        });
        let sensor = world
            .spawn(FogSensor {
                owner: 0,
                radius: 2,
                max_weight: 5,
                height_tolerance: 2,
                origin: IVec2::new(2, 2),
            })
            .id();

        world.run_system_once(update_fog_of_war);
        {
            let state = world.resource::<FogOfWarState>();
            assert_eq!(state.tile_state(0, 2, 2), FogTileState::Visible);
            assert_eq!(state.tile_state(0, 0, 0), FogTileState::Hidden);
        }

        world.entity_mut(sensor).despawn();
        world.run_system_once(update_fog_of_war);
        {
            let state = world.resource::<FogOfWarState>();
            assert_eq!(state.tile_state(0, 2, 2), FogTileState::Memory);
        }
        world.run_system_once(update_fog_of_war);
        {
            let state = world.resource::<FogOfWarState>();
            assert_eq!(state.tile_state(0, 2, 2), FogTileState::Hidden);
        }
    }

    #[test]
    fn ramp_enables_uphill_visibility() {
        let (grid, heights) = slope_layers();
        let mut world = world_with_state(grid, heights, 1);
        world.insert_resource(FoWConfig {
            ray_max_len: 8,
            ..Default::default()
        });
        world.spawn(FogSensor {
            owner: 0,
            radius: 4,
            max_weight: 0,
            height_tolerance: 1,
            origin: IVec2::new(0, 0),
        });

        world.run_system_once(update_fog_of_war);
        let state = world.resource::<FogOfWarState>();
        assert_eq!(state.tile_state(0, 2, 2), FogTileState::Visible);
    }

    #[test]
    fn cliff_blocks_without_vantage() {
        let (grid, heights) = cliff_layers();
        let mut world = world_with_state(grid, heights, 1);
        world.insert_resource(FoWConfig {
            elev_adv_threshold: SimNum::from_num(2),
            ..Default::default()
        });
        world.spawn(FogSensor {
            owner: 0,
            radius: 3,
            max_weight: 0,
            height_tolerance: 1,
            origin: IVec2::new(0, 0),
        });

        world.run_system_once(update_fog_of_war);
        let state = world.resource::<FogOfWarState>();
        assert_eq!(state.tile_state(0, 1, 1), FogTileState::Hidden);
    }

    #[test]
    fn high_ground_provides_vantage_over_cliff() {
        let (grid, heights) = cliff_layers();
        let mut world = world_with_state(grid, heights, 1);
        world.insert_resource(FoWConfig {
            elev_adv_threshold: SimNum::from_num(1),
            ..Default::default()
        });
        world.spawn(FogSensor {
            owner: 0,
            radius: 3,
            max_weight: 0,
            height_tolerance: 1,
            origin: IVec2::new(1, 1),
        });

        world.run_system_once(update_fog_of_war);
        let state = world.resource::<FogOfWarState>();
        assert_eq!(state.tile_state(0, 0, 0), FogTileState::Visible);
        assert_eq!(state.tile_state(0, 2, 2), FogTileState::Visible);
    }

    #[test]
    fn snapshot_hash_changes_with_visibility() {
        let (grid, heights) = flat_layers(3, 3, 0);
        let mut world = world_with_state(grid, heights, 1);
        let hash_hidden = fow_snapshot_hash(&world, 0);

        world.spawn(FogSensor {
            owner: 0,
            radius: 1,
            max_weight: 0,
            height_tolerance: 1,
            origin: IVec2::new(1, 1),
        });
        world.run_system_once(update_fog_of_war);
        let hash_visible = fow_snapshot_hash(&world, 0);

        assert_ne!(hash_hidden, hash_visible);
    }
}
