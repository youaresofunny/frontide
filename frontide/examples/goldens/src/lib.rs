use anyhow::{Context, Result};
use bevy_app::App;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    query::With,
    schedule::IntoSystemConfigs,
    system::{Commands, Query, Res, ResMut, Resource},
    world::World,
};
use bevy_math::IVec2;
use frontide_collision::{
    Collider, CollisionBody, CollisionContacts, CollisionLayers, CollisionPlugin,
};
use frontide_combat::{
    advance_projectiles, resolve_attack, ActiveProjectiles, DamageModel, DamageQueue, DamageType,
    Health, ProjectileKind, StatusEffect, WeaponSpec, WeaponState,
};
use frontide_core::{
    rng::DeterministicRng, time::SimTick, FixedCoreSet, FixedSimPlugin, FixedSimSchedule,
    SimIdComponent, SimNum, SimVec2,
};
use frontide_fow::{fow_snapshot_hash, step_fog, FoWConfig, FogOfWarState, FogSensor};
use frontide_influence::{
    CombineOp, DecayOp, DiffusionKernel, DiffusionOp, Falloff, InfluenceEmitter, InfluenceGrid,
};
use frontide_io::{FoWGrid, NavCell, NavGrid};
use frontide_path::{find_path_with_cache, find_path_with_terrain, Footprint, GridPos, PathResult};
use frontide_replay::hash_with_u64;
use frontide_spatial::{
    mark_spatial_dirty, QueryFilter, Segment, SpatialAabb, SpatialCircle, SpatialFlags,
    SpatialIndex, SpatialPlugin, SpatialPosition,
};
use frontide_tech::{ResearchQueue, TechGraph, TechGraphDefinition, TechId};
use frontide_terrain::{TerrainMod, TerrainModId, TerrainModKind, TerrainRuntime};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct FogScenario {
    pub width: u32,
    pub height: u32,
    #[serde(default = "default_player_count")]
    pub player_count: usize,
    pub weights: Vec<u8>,
    pub heights: Vec<u8>,
    #[serde(default)]
    pub sensors: Vec<SensorDef>,
    #[serde(default)]
    pub config: Option<FogConfigDef>,
    #[serde(default = "default_ticks")]
    pub ticks: u32,
    #[serde(default)]
    pub player: usize,
    pub expected_hash: u64,
}

#[derive(Debug, Deserialize)]
pub struct SensorDef {
    pub owner: u8,
    pub radius: u32,
    #[serde(default)]
    pub max_weight: u8,
    #[serde(default)]
    pub height_tolerance: u8,
    pub origin: Point,
}

#[derive(Debug, Deserialize, Default, Clone, Copy)]
pub struct FogConfigDef {
    pub ray_max_len: Option<u16>,
    pub elev_adv_threshold: Option<f32>,
    pub memory_ttl_ticks: Option<u32>,
}

#[derive(Debug, Deserialize, Clone, Copy)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

const SUBPIXEL_SCALE: i32 = 16;

fn sim_from_subpixels(value: i32) -> SimNum {
    SimNum::from_num(value) / SimNum::from_num(SUBPIXEL_SCALE)
}

#[derive(Component, Clone, Copy)]
struct CombatOwner(pub u8);

#[derive(Component, Clone, Copy)]
struct CombatTarget {
    entity: Entity,
}

impl CombatTarget {
    fn new(entity: Entity) -> Self {
        Self { entity }
    }
}

#[derive(Component, Clone, Copy)]
struct Combatant;

fn default_player_count() -> usize {
    1
}

fn default_ticks() -> u32 {
    1
}

impl FogConfigDef {
    fn to_runtime(self) -> FoWConfig {
        let mut config = FoWConfig::default();
        if let Some(ray) = self.ray_max_len {
            config.ray_max_len = ray;
        }
        if let Some(threshold) = self.elev_adv_threshold {
            config.elev_adv_threshold = SimNum::from_num(threshold);
        }
        if let Some(ttl) = self.memory_ttl_ticks {
            config.memory_ttl_ticks = ttl;
        }
        config
    }
}

impl FogScenario {
    pub fn run(&self) -> Result<u64> {
        let expected_len = (self.width * self.height) as usize;
        anyhow::ensure!(
            self.weights.len() == expected_len,
            "weights length {} != {}",
            self.weights.len(),
            expected_len
        );
        anyhow::ensure!(
            self.heights.len() == expected_len,
            "heights length {} != {}",
            self.heights.len(),
            expected_len
        );

        let mut world = World::default();
        let config = self.config.unwrap_or_default().to_runtime();
        world.insert_resource(config);

        let grid = FoWGrid::new(self.width, self.height, self.weights.clone());
        world.insert_resource(FogOfWarState::from_layers(
            &grid,
            &self.heights,
            self.player_count,
        ));

        for sensor in &self.sensors {
            world.spawn(sensor.to_component());
        }

        let ticks = self.ticks.max(1);
        for _ in 0..ticks {
            step_fog(&mut world);
        }

        let hash = fow_snapshot_hash(&world, self.player);
        Ok(hash)
    }

    pub fn verify(&self) -> Result<()> {
        let hash = self.run().context("running fog scenario")?;
        anyhow::ensure!(
            hash == self.expected_hash,
            "fog scenario hash mismatch: expected {:#018x}, got {:#018x}",
            self.expected_hash,
            hash
        );
        Ok(())
    }
}

impl SensorDef {
    fn to_component(&self) -> FogSensor {
        FogSensor {
            owner: self.owner,
            radius: self.radius,
            max_weight: self.max_weight,
            height_tolerance: self.height_tolerance,
            origin: IVec2::new(self.origin.x, self.origin.y),
        }
    }
}

pub fn parse_fog_scenario(content: &str) -> Result<FogScenario> {
    ron::from_str::<FogScenario>(content).context("parsing fog scenario")
}

#[derive(Debug, Deserialize)]
pub struct InfluenceScenario {
    pub width: u32,
    pub height: u32,
    #[serde(default = "default_combine")]
    pub combine: CombineKindDef,
    #[serde(default)]
    pub emitters: Vec<EmitterDef>,
    #[serde(default)]
    pub decay: Option<DecayDef>,
    #[serde(default)]
    pub diffusion: Option<DiffusionDef>,
    #[serde(default = "default_ticks")]
    pub ticks: u32,
    pub expected_hash: u64,
}

#[derive(Debug, Deserialize)]
pub enum CombineKindDef {
    Sum {
        #[serde(default)]
        clamp_min: Option<f32>,
        #[serde(default)]
        clamp_max: Option<f32>,
    },
    Max,
}

#[derive(Debug, Deserialize, Clone, Copy)]
pub enum DecayDef {
    Linear { step: f32 },
    Exponential { factor: f32 },
}

#[derive(Debug, Deserialize, Clone, Copy)]
pub struct DiffusionDef {
    pub rate: f32,
}

#[derive(Debug, Deserialize)]
pub struct EmitterDef {
    pub origin: Point,
    pub radius: u32,
    pub strength: f32,
    #[serde(default = "default_falloff")]
    pub falloff: FalloffKind,
}

#[derive(Debug, Deserialize, Clone, Copy)]
pub enum FalloffKind {
    Constant,
    Linear,
}

fn default_combine() -> CombineKindDef {
    CombineKindDef::Sum {
        clamp_min: None,
        clamp_max: None,
    }
}

fn default_falloff() -> FalloffKind {
    FalloffKind::Constant
}

impl CombineKindDef {
    fn to_runtime(&self) -> CombineOp {
        match self {
            CombineKindDef::Sum {
                clamp_min,
                clamp_max,
            } => CombineOp::Sum {
                clamp_min: clamp_min.map(SimNum::from_num),
                clamp_max: clamp_max.map(SimNum::from_num),
            },
            CombineKindDef::Max => CombineOp::Max,
        }
    }
}

impl DecayDef {
    fn to_runtime(&self) -> DecayOp {
        match self {
            DecayDef::Linear { step } => DecayOp::linear(SimNum::from_num(*step)),
            DecayDef::Exponential { factor } => DecayOp::exponential(*factor),
        }
    }
}

impl DiffusionDef {
    fn to_runtime(&self) -> DiffusionOp {
        DiffusionOp {
            kernel: DiffusionKernel::Plus,
            rate: SimNum::from_num(self.rate),
        }
    }
}

impl FalloffKind {
    fn to_runtime(self) -> Falloff {
        match self {
            FalloffKind::Constant => Falloff::Constant,
            FalloffKind::Linear => Falloff::Linear,
        }
    }
}

impl EmitterDef {
    fn to_runtime(&self) -> InfluenceEmitter {
        InfluenceEmitter {
            origin: IVec2::new(self.origin.x, self.origin.y),
            radius: self.radius,
            strength: SimNum::from_num(self.strength),
            falloff: self.falloff.to_runtime(),
        }
    }
}

impl InfluenceScenario {
    pub fn run(&self) -> Result<u64> {
        let combine = self.combine.to_runtime();
        let mut grid = InfluenceGrid::new(self.width, self.height, combine);
        let emitters: Vec<InfluenceEmitter> =
            self.emitters.iter().map(EmitterDef::to_runtime).collect();
        let decay = self.decay.map(|d| d.to_runtime());
        let diffusion = self.diffusion.map(|d| d.to_runtime());
        let ticks = self.ticks.max(1);

        for _ in 0..ticks {
            if let Some(decay_op) = decay {
                grid.apply_decay(decay_op);
            }
            for emitter in &emitters {
                let _ = grid.apply_emitter(emitter);
            }
            if let Some(diff_op) = diffusion {
                grid.apply_diffusion(diff_op);
            }
        }

        Ok(influence_grid_hash(&grid))
    }

    pub fn verify(&self) -> Result<()> {
        let hash = self.run().context("running influence scenario")?;
        anyhow::ensure!(
            hash == self.expected_hash,
            "influence scenario hash mismatch: expected {:#018x}, got {:#018x}",
            self.expected_hash,
            hash
        );
        Ok(())
    }
}

pub fn parse_influence_scenario(content: &str) -> Result<InfluenceScenario> {
    ron::from_str::<InfluenceScenario>(content).context("parsing influence scenario")
}

#[derive(Debug, Deserialize)]
pub struct TechScenario {
    pub graph: TechGraphDefinition,
    #[serde(default = "default_player_count")]
    pub player_count: usize,
    #[serde(default)]
    pub initial_unlocks: Vec<String>,
    #[serde(default)]
    pub actions: Vec<TechAction>,
    #[serde(default)]
    pub expected_completions: Vec<String>,
    pub expected_hash: u64,
}

#[derive(Debug, Deserialize)]
pub enum TechAction {
    Enqueue { player: usize, tech: String },
    Advance { ticks: u32 },
    Pause { player: usize, tech: String },
    Resume { player: usize, tech: String },
}

pub struct TechScenarioResult {
    pub queue_hash: u64,
    pub completions: Vec<String>,
}

impl TechScenario {
    pub fn run(&self) -> Result<TechScenarioResult> {
        anyhow::ensure!(
            self.player_count > 0,
            "tech scenario requires at least one player"
        );
        let graph = TechGraph::from_definition(self.graph.clone())?;

        let initial_ids: Vec<TechId> = self
            .initial_unlocks
            .iter()
            .map(|id| {
                graph
                    .node_by_str(id)
                    .ok_or_else(|| anyhow::anyhow!("unknown tech '{}' in initial unlocks", id))
                    .map(|node| node.id())
            })
            .collect::<Result<Vec<TechId>>>()?;

        let mut queues = Vec::with_capacity(self.player_count);
        for _ in 0..self.player_count {
            queues.push(ResearchQueue::new(initial_ids.iter().copied()));
        }

        let mut completions = Vec::new();
        let mut current_tick: u64 = 0;

        for action in &self.actions {
            match action {
                TechAction::Enqueue { player, tech } => {
                    anyhow::ensure!(
                        *player < queues.len(),
                        "tech enqueue references invalid player {}",
                        player
                    );
                    let node = graph
                        .node_by_str(tech)
                        .ok_or_else(|| anyhow::anyhow!("unknown tech '{}' in enqueue", tech))?;
                    queues[*player].enqueue(node.id(), &graph)?;
                }
                TechAction::Advance { ticks } => {
                    let mut remaining = *ticks;
                    while remaining > 0 {
                        for (idx, queue) in queues.iter_mut().enumerate() {
                            let events: Vec<_> = queue.tick(&graph, SimTick(current_tick))?;
                            for completion in events {
                                completions.push(format!(
                                    "P{}:{}@{}",
                                    idx, completion.tech_id, completion.completed_at.0
                                ));
                            }
                        }
                        current_tick += 1;
                        remaining -= 1;
                    }
                }
                TechAction::Pause { player, tech } => {
                    anyhow::ensure!(
                        *player < queues.len(),
                        "tech pause references invalid player {}",
                        player
                    );
                    let node = graph
                        .node_by_str(tech)
                        .ok_or_else(|| anyhow::anyhow!("unknown tech '{}' in pause", tech))?;
                    let id = node.id();
                    anyhow::ensure!(
                        queues[*player].pause(id, SimTick(current_tick)),
                        "tech '{}' could not be paused",
                        tech
                    );
                }
                TechAction::Resume { player, tech } => {
                    anyhow::ensure!(
                        *player < queues.len(),
                        "tech resume references invalid player {}",
                        player
                    );
                    let node = graph
                        .node_by_str(tech)
                        .ok_or_else(|| anyhow::anyhow!("unknown tech '{}' in resume", tech))?;
                    let id = node.id();
                    anyhow::ensure!(
                        queues[*player].resume(id, SimTick(current_tick)),
                        "tech '{}' could not be resumed",
                        tech
                    );
                }
            }
        }

        let queue_hash = hash_with_u64(|hasher| {
            hasher.write_u32(self.player_count as u32);
            for (idx, queue) in queues.iter().enumerate() {
                hasher.write_u32(idx as u32);
                let queue_hash = queue.state_hash();
                hasher.write_u64(queue_hash);
            }
        });

        Ok(TechScenarioResult {
            queue_hash,
            completions,
        })
    }

    pub fn verify(&self) -> Result<()> {
        let result = self.run()?;
        anyhow::ensure!(
            result.queue_hash == self.expected_hash,
            "tech scenario hash mismatch: expected {:#018x}, got {:#018x}",
            self.expected_hash,
            result.queue_hash
        );
        if !self.expected_completions.is_empty() {
            anyhow::ensure!(
                result.completions == self.expected_completions,
                "tech scenario completions mismatch: expected {:?}, got {:?}",
                self.expected_completions,
                result.completions
            );
        }
        Ok(())
    }
}

pub fn parse_tech_scenario(content: &str) -> Result<TechScenario> {
    ron::from_str::<TechScenario>(content).context("parsing tech scenario")
}

pub fn influence_grid_hash(grid: &InfluenceGrid) -> u64 {
    hash_with_u64(|hasher| {
        hasher.write_u32(grid.width());
        hasher.write_u32(grid.height());
        for value in grid.values() {
            hasher.write_i32(value.to_bits());
        }
    })
}

#[derive(Debug, Deserialize)]
pub struct TerrainScenario {
    pub width: u32,
    pub height: u32,
    pub passability: Vec<u8>,
    #[serde(default)]
    pub path_costs: Vec<f32>,
    pub start: Point,
    pub goal: Point,
    #[serde(default)]
    pub footprint: FootprintKind,
    #[serde(default)]
    pub expected_cost: Option<u32>,
    pub expected_hash: u64,
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum FootprintKind {
    Small,
    Medium,
    Large,
}

impl Default for FootprintKind {
    fn default() -> Self {
        Self::Small
    }
}

impl FootprintKind {
    fn to_runtime(self) -> Footprint {
        match self {
            FootprintKind::Small => Footprint::Small,
            FootprintKind::Medium => Footprint::Medium,
            FootprintKind::Large => Footprint::Large,
        }
    }
}

impl TerrainScenario {
    pub fn run(&self) -> Result<TerrainSummary> {
        let expected_len = (self.width * self.height) as usize;
        anyhow::ensure!(
            self.passability.len() == expected_len,
            "passability length {} != {}",
            self.passability.len(),
            expected_len
        );

        let mut nav_tiles = Vec::with_capacity(expected_len);
        for value in &self.passability {
            nav_tiles.push(NavCell::from_passability(*value));
        }
        let nav = NavGrid::new(self.width, self.height, nav_tiles);

        let mut terrain = TerrainRuntime::new(self.width, self.height, SimNum::from_num(64));
        let applied_at = SimTick(0);
        for (idx, cost) in self.path_costs.iter().enumerate() {
            if *cost <= 0.0 {
                continue;
            }
            let x = (idx as u32) % self.width;
            let y = (idx as u32) / self.width;
            let modifier = TerrainMod {
                id: TerrainModId::new(idx as u64),
                kind: TerrainModKind::PathCostAdd(SimNum::from_num(*cost)),
                applied_at,
                expires_at: None,
                priority: 0,
            };
            terrain.add_modifier_cell(x, y, modifier);
        }

        let start = self.to_grid(self.start)?;
        let goal = self.to_grid(self.goal)?;
        let footprint = self.footprint.to_runtime();

        let result = if self.path_costs.is_empty() {
            find_path_with_cache(&nav, start, goal, footprint, None)
        } else {
            find_path_with_terrain(&nav, &terrain, start, goal, footprint, None)
        };

        match result {
            PathResult::Found { waypoints, cost } => {
                if let Some(expected) = self.expected_cost {
                    anyhow::ensure!(cost == expected, "expected cost {expected}, got {cost}");
                }

                let hash = hash_with_u64(|hasher| {
                    hasher.write_u32(cost);
                    for waypoint in &waypoints {
                        hasher.write_u32(waypoint.x);
                        hasher.write_u32(waypoint.y);
                    }
                });

                Ok(TerrainSummary { cost, hash })
            }
            PathResult::Blocked => anyhow::bail!("path blocked in terrain scenario"),
        }
    }

    pub fn verify(&self) -> Result<()> {
        let summary = self.run()?;
        anyhow::ensure!(
            summary.hash == self.expected_hash,
            "terrain scenario hash mismatch: expected {:#018x}, got {:#018x}",
            self.expected_hash,
            summary.hash
        );
        Ok(())
    }

    fn to_grid(&self, point: Point) -> Result<GridPos> {
        anyhow::ensure!(
            point.x >= 0 && point.y >= 0,
            "point ({},{}) outside grid",
            point.x,
            point.y
        );
        let x = point.x as u32;
        let y = point.y as u32;
        anyhow::ensure!(
            x < self.width && y < self.height,
            "point ({},{}) outside grid bounds {}x{}",
            point.x,
            point.y,
            self.width,
            self.height
        );
        Ok(GridPos::new(x, y))
    }
}

pub struct TerrainSummary {
    pub cost: u32,
    pub hash: u64,
}

pub fn parse_terrain_scenario(content: &str) -> Result<TerrainScenario> {
    ron::from_str::<TerrainScenario>(content).context("parsing terrain scenario")
}

// --- Combat Scenarios ------------------------------------------------------

const COLLISION_LAYER_UNITS: u32 = 0b0001;
const COLLISION_LAYER_BARRIER: u32 = 0b0010;
const LOS_BLOCKING_LAYERS: u32 = COLLISION_LAYER_UNITS | COLLISION_LAYER_BARRIER;

#[derive(Debug, Deserialize)]
pub struct CombatLosScenario {
    pub expected_hash: u64,
}

impl CombatLosScenario {
    pub fn run(&self) -> Result<u64> {
        let ballistic = run_ballistic_los().context("running ballistic LOS case")?;
        let beam = run_beam_los().context("running beam LOS case")?;
        let hash = hash_with_u64(|hasher| {
            hasher.write_i32(ballistic.attacker_hp);
            hasher.write_i32(ballistic.defender_hp);
            hasher.write_u32(ballistic.projectiles as u32);
            hasher.write_i32(beam.attacker_hp);
            hasher.write_i32(beam.defender_hp);
            hasher.write_u32(beam.projectiles as u32);
        });
        Ok(hash)
    }

    pub fn verify(&self) -> Result<()> {
        let hash = self.run().context("running combat LOS scenario")?;
        anyhow::ensure!(
            hash == self.expected_hash,
            "combat LOS hash mismatch: expected {:#018x}, got {:#018x}",
            self.expected_hash,
            hash
        );
        Ok(())
    }
}

pub fn parse_combat_los_scenario(content: &str) -> Result<CombatLosScenario> {
    ron::from_str::<CombatLosScenario>(content).context("parsing combat LOS scenario")
}

#[derive(Debug, Deserialize)]
pub struct ProjectileSweepScenario {
    pub expected_hash: u64,
}

impl ProjectileSweepScenario {
    pub fn run(&self) -> Result<u64> {
        let mut app = combat_app(777);

        let attacker = spawn_combatant_with_model(
            &mut app,
            0,
            (0.0, 0.0),
            160 * SUBPIXEL_SCALE,
            ProjectileKind::Ballistic {
                speed: SimNum::from_num(200.0),
                arc: SimNum::from_num(0.0),
            },
            DamageModel::Direct {
                amount: 10,
                hit_chance: 100,
                crit_chance: 0,
                crit_bonus: 0,
                damage_type: DamageType::Kinetic,
                splash_radius: None,
                pierce: 0,
                status: None,
            },
        );

        let guard = spawn_combatant(
            &mut app,
            1,
            (4.0, 0.0),
            0,
            32 * SUBPIXEL_SCALE,
            ProjectileKind::Ray,
        );

        let primary = spawn_combatant(
            &mut app,
            1,
            (8.0, 0.0),
            0,
            32 * SUBPIXEL_SCALE,
            ProjectileKind::Ray,
        );

        app.world_mut()
            .entity_mut(attacker)
            .insert(CombatTarget::new(primary));

        for _ in 0..6 {
            app.world_mut().run_schedule(FixedSimSchedule);
        }

        let world = app.world();
        let attacker_hp = world
            .get::<Health>(attacker)
            .map(|hp| hp.hp)
            .unwrap_or_default();
        let guard_hp = world
            .get::<Health>(guard)
            .map(|hp| hp.hp)
            .unwrap_or_default();
        let primary_hp = world
            .get::<Health>(primary)
            .map(|hp| hp.hp)
            .unwrap_or_default();
        let projectiles = world.resource::<ActiveProjectiles>().len();

        let hash = hash_with_u64(|hasher| {
            hasher.write_i32(attacker_hp);
            hasher.write_i32(guard_hp);
            hasher.write_i32(primary_hp);
            hasher.write_u32(projectiles as u32);
        });
        Ok(hash)
    }

    pub fn verify(&self) -> Result<()> {
        let hash = self
            .run()
            .context("running projectile sweep combat scenario")?;
        anyhow::ensure!(
            hash == self.expected_hash,
            "projectile sweep hash mismatch: expected {:#018x}, got {:#018x}",
            self.expected_hash,
            hash
        );
        Ok(())
    }
}

pub fn parse_projectile_sweep_scenario(content: &str) -> Result<ProjectileSweepScenario> {
    ron::from_str::<ProjectileSweepScenario>(content).context("parsing projectile sweep scenario")
}

struct LosResult {
    attacker_hp: i32,
    defender_hp: i32,
    projectiles: usize,
}

fn run_ballistic_los() -> Result<LosResult> {
    let mut app = combat_app(123);

    let attacker = spawn_combatant(
        &mut app,
        0,
        (0.0, 0.0),
        10,
        160 * SUBPIXEL_SCALE,
        ProjectileKind::Ballistic {
            speed: SimNum::from_num(200.0),
            arc: SimNum::from_num(0.0),
        },
    );
    let _blocker = spawn_combatant_with_model(
        &mut app,
        1,
        (3.0, 0.0),
        32 * SUBPIXEL_SCALE,
        ProjectileKind::Ray,
        DamageModel::Direct {
            amount: 0,
            hit_chance: 0,
            crit_chance: 0,
            crit_bonus: 0,
            damage_type: DamageType::Kinetic,
            splash_radius: None,
            pierce: 0,
            status: None,
        },
    );
    let defender = spawn_combatant(
        &mut app,
        1,
        (7.0, 0.0),
        4,
        160 * SUBPIXEL_SCALE,
        ProjectileKind::Ray,
    );

    app.world_mut()
        .entity_mut(attacker)
        .insert(CombatTarget::new(defender));

    for _ in 0..4 {
        app.world_mut().run_schedule(FixedSimSchedule);
    }

    let world = app.world();
    let attacker_hp = world
        .get::<Health>(attacker)
        .map(|hp| hp.hp)
        .ok_or_else(|| anyhow::anyhow!("attacker missing health"))?;
    let defender_hp = world
        .get::<Health>(defender)
        .map(|hp| hp.hp)
        .ok_or_else(|| anyhow::anyhow!("defender missing health"))?;
    let projectiles = world.resource::<ActiveProjectiles>().len();
    Ok(LosResult {
        attacker_hp,
        defender_hp,
        projectiles,
    })
}

fn run_beam_los() -> Result<LosResult> {
    let mut app = combat_app(321);

    let attacker = spawn_combatant_with_model(
        &mut app,
        0,
        (0.0, 0.0),
        160 * SUBPIXEL_SCALE,
        ProjectileKind::Beam { duration: 3 },
        DamageModel::Direct {
            amount: 5,
            hit_chance: 100,
            crit_chance: 0,
            crit_bonus: 0,
            damage_type: DamageType::Energy,
            splash_radius: None,
            pierce: 0,
            status: None,
        },
    );
    let _blocker = spawn_combatant_with_model(
        &mut app,
        1,
        (2.5, 0.0),
        32 * SUBPIXEL_SCALE,
        ProjectileKind::Ray,
        DamageModel::Direct {
            amount: 0,
            hit_chance: 0,
            crit_chance: 0,
            crit_bonus: 0,
            damage_type: DamageType::Energy,
            splash_radius: None,
            pierce: 0,
            status: None,
        },
    );
    let defender = spawn_combatant(
        &mut app,
        1,
        (6.0, 0.0),
        4,
        160 * SUBPIXEL_SCALE,
        ProjectileKind::Ray,
    );

    app.world_mut()
        .entity_mut(attacker)
        .insert(CombatTarget::new(defender));

    for _ in 0..5 {
        app.world_mut().run_schedule(FixedSimSchedule);
    }

    let world = app.world();
    let attacker_hp = world
        .get::<Health>(attacker)
        .map(|hp| hp.hp)
        .ok_or_else(|| anyhow::anyhow!("attacker missing health"))?;
    let defender_hp = world
        .get::<Health>(defender)
        .map(|hp| hp.hp)
        .ok_or_else(|| anyhow::anyhow!("defender missing health"))?;
    let projectiles = world.resource::<ActiveProjectiles>().len();
    Ok(LosResult {
        attacker_hp,
        defender_hp,
        projectiles,
    })
}

fn combat_app(seed: u64) -> App {
    let mut app = App::new();
    app.insert_resource(DeterministicRng::new(seed));
    app.insert_resource(DamageQueue::default());
    app.insert_resource(ActiveProjectiles::default());
    app.add_plugins(FixedSimPlugin::default());
    app.add_plugins(SpatialPlugin::default());
    app.add_systems(
        FixedSimSchedule,
        (
            issue_attacks_system,
            advance_projectiles,
            apply_damage_system,
            tick_weapon_cooldowns,
        )
            .chain()
            .in_set(FixedCoreSet::Combat),
    );
    app
}

fn issue_attacks_system(
    mut rng: ResMut<DeterministicRng>,
    mut queue: ResMut<DamageQueue>,
    mut projectiles: ResMut<ActiveProjectiles>,
    index: Res<SpatialIndex>,
    positions: Query<&SpatialPosition>,
    owners: Query<&CombatOwner>,
    health: Query<&Health>,
    mut attackers: Query<(
        Entity,
        &CombatOwner,
        &CombatTarget,
        &WeaponSpec,
        &mut WeaponState,
        &SpatialPosition,
        &Health,
    )>,
) {
    let filter = QueryFilter {
        include_layers: LOS_BLOCKING_LAYERS,
        exclude_layers: 0,
        max_results: None,
        predicate: None,
    };

    for (entity, owner, target, spec, mut state, attacker_pos, attacker_health) in
        attackers.iter_mut()
    {
        if !attacker_health.is_alive() {
            continue;
        }
        let Ok(target_pos) = positions.get(target.entity) else {
            continue;
        };
        if let Ok(target_health) = health.get(target.entity) {
            if !target_health.is_alive() {
                continue;
            }
        }

        let mut final_target = target.entity;
        let mut final_position = target_pos.center;

        let segment = Segment {
            start: attacker_pos.center,
            end: target_pos.center,
        };

        if let Some(hit) = index.first_hit_segment(segment, &filter) {
            if hit.entity != target.entity && hit.entity != entity {
                let Ok(blocker_owner) = owners.get(hit.entity) else {
                    continue;
                };
                if blocker_owner.0 == owner.0 {
                    continue;
                }
                if let Ok(blocker_pos) = positions.get(hit.entity) {
                    final_target = hit.entity;
                    final_position = blocker_pos.center;
                } else {
                    continue;
                }
            }
        }

        let distance_sq = distance_sq(attacker_pos.center, final_position);
        let _ = resolve_attack(
            spec,
            &mut state,
            distance_sq,
            entity,
            final_target,
            &mut rng,
            &mut queue,
            &mut projectiles,
        );
    }
}

fn apply_damage_system(mut queue: ResMut<DamageQueue>, mut health: Query<&mut Health>) {
    if queue.is_empty() {
        return;
    }
    let events: Vec<_> = queue.drain().collect();
    for event in events {
        if let Ok(mut hp) = health.get_mut(event.target) {
            hp.apply_damage(event.amount);
        }
        if let Some(StatusEffect::DamageOverTime {
            amount_per_tick,
            duration,
        }) = event.status
        {
            if amount_per_tick > 0 && duration > 0 {
                // Apply the first tick immediately to keep the golden deterministic.
                if let Ok(mut hp) = health.get_mut(event.target) {
                    hp.apply_damage(amount_per_tick);
                }
            }
        }
    }
}

fn tick_weapon_cooldowns(mut query: Query<&mut WeaponState>) {
    for mut state in &mut query {
        state.tick();
    }
}

fn distance_sq(a: SimVec2, b: SimVec2) -> SimNum {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    dx * dx + dy * dy
}

fn spawn_combatant(
    app: &mut App,
    owner: u8,
    position: (f32, f32),
    damage: i32,
    range_subpixels: i32,
    projectile: ProjectileKind,
) -> Entity {
    spawn_combatant_with_model(
        app,
        owner,
        position,
        range_subpixels,
        projectile,
        DamageModel::Direct {
            amount: damage,
            hit_chance: 100,
            crit_chance: 0,
            crit_bonus: 0,
            damage_type: DamageType::Kinetic,
            splash_radius: None,
            pierce: 0,
            status: None,
        },
    )
}

fn spawn_combatant_with_model(
    app: &mut App,
    owner: u8,
    position: (f32, f32),
    range_subpixels: i32,
    projectile: ProjectileKind,
    damage_model: DamageModel,
) -> Entity {
    let cadence = 30;
    let mut world = app.world_mut();
    let sim_pos = SimVec2::from_f32(position.0, position.1);
    let entity = world
        .spawn((
            Combatant,
            CombatOwner(owner),
            WeaponSpec::new(
                cadence,
                sim_from_subpixels(range_subpixels),
                projectile,
                damage_model,
            ),
            WeaponState::default(),
            Health { hp: 100 },
            SpatialPosition::from_xy(sim_pos.x, sim_pos.y),
            SpatialCircle::new(SimNum::from_num(1.0)),
            SpatialFlags {
                query_layers: COLLISION_LAYER_UNITS,
                block_layers: COLLISION_LAYER_UNITS,
            },
        ))
        .id();
    mark_spatial_dirty(&mut world, entity);
    entity
}

// --- Collision Lane Scenario -----------------------------------------------

#[derive(Component)]
struct LaneWalker;

#[derive(Resource, Clone, Copy)]
struct LaneAdvanceConfig {
    step: SimNum,
}

#[derive(Debug, Deserialize)]
pub struct CollisionLaneScenario {
    #[serde(default = "default_lane_units")]
    pub units: usize,
    #[serde(default = "default_lane_seed")]
    pub seed: u64,
    #[serde(default = "default_lane_ticks")]
    pub ticks: u32,
    #[serde(default = "default_lane_step")]
    pub step: f32,
    #[serde(default = "default_lane_spacing")]
    pub spacing: f32,
    #[serde(default = "default_lane_radius")]
    pub radius: f32,
    #[serde(default = "default_lane_barrier")]
    pub barrier_x: f32,
    #[serde(default = "default_lane_half_width")]
    pub lane_half_width: f32,
    pub expected_hash: u64,
}

fn default_lane_units() -> usize {
    64
}

fn default_lane_seed() -> u64 {
    777
}

fn default_lane_ticks() -> u32 {
    180
}

fn default_lane_step() -> f32 {
    0.5
}

fn default_lane_spacing() -> f32 {
    1.6
}

fn default_lane_radius() -> f32 {
    0.8
}

fn default_lane_barrier() -> f32 {
    30.0
}

fn default_lane_half_width() -> f32 {
    1.2
}

impl CollisionLaneScenario {
    pub fn run(&self) -> Result<u64> {
        anyhow::ensure!(self.units > 0, "scenario requires at least one unit");

        let mut app = App::new();
        app.insert_resource(DeterministicRng::new(self.seed));
        app.insert_resource(LaneAdvanceConfig {
            step: SimNum::from_num(self.step),
        });
        app.add_plugins(FixedSimPlugin::default());
        app.add_plugins(SpatialPlugin::default());
        app.add_plugins(CollisionPlugin::default());
        app.add_systems(
            FixedSimSchedule,
            advance_lane_walkers.in_set(FixedCoreSet::Pathing),
        );

        let barrier_x = SimNum::from_num(self.barrier_x);
        let lane_half_width = SimNum::from_num(self.lane_half_width.max(0.1));
        spawn_lane_barrier(&mut app, barrier_x, lane_half_width);

        let radius = SimNum::from_num(self.radius.max(0.1));
        let spacing = SimNum::from_num(self.spacing.max(0.1));
        let base_x = SimNum::from_num(-self.spacing);
        for idx in 0..self.units {
            let offset = spacing * SimNum::from_num(idx as f32);
            let x = base_x - offset;
            spawn_lane_walker(&mut app, x, radius);
        }

        for _ in 0..self.ticks.max(1) {
            app.world_mut().run_schedule(FixedSimSchedule);
        }

        let (walker_samples, contact_samples) = {
            let world = &mut app.world_mut();
            let mut walker_query =
                world.query_filtered::<(&SimIdComponent, &SpatialPosition), With<LaneWalker>>();
            let mut walkers: Vec<(u64, i32, i32)> = walker_query
                .iter(&*world)
                .map(|(id, pos)| (id.0 .0, pos.center.x.to_bits(), pos.center.y.to_bits()))
                .collect();
            walkers.sort_by_key(|sample| sample.0);
            let contacts = world
                .get_resource::<CollisionContacts>()
                .context("collision contacts resource missing")?;
            (walkers, contacts.snapshot())
        };

        let hash = hash_with_u64(|hasher| {
            hasher.write_u32(walker_samples.len() as u32);
            for (id, x_bits, y_bits) in walker_samples {
                hasher.write_u64(id);
                hasher.write_i32(x_bits);
                hasher.write_i32(y_bits);
            }
            hasher.write_u32(contact_samples.len() as u32);
            for contact in contact_samples {
                hasher.write_u64(contact.a.0);
                hasher.write_u64(contact.b.0);
                hasher.write_i32(contact.normal.x.to_bits());
                hasher.write_i32(contact.normal.y.to_bits());
                hasher.write_i32(contact.depth.to_bits());
                hasher.write_u64(contact.first_tick);
                hasher.write_u64(contact.last_tick);
            }
        });
        Ok(hash)
    }

    pub fn verify(&self) -> Result<()> {
        let hash = self
            .run()
            .context("running collision lane stack scenario")?;
        anyhow::ensure!(
            hash == self.expected_hash,
            "collision lane hash mismatch: expected {:#018x}, got {:#018x}",
            self.expected_hash,
            hash
        );
        Ok(())
    }
}

pub fn parse_collision_lane_scenario(content: &str) -> Result<CollisionLaneScenario> {
    ron::from_str::<CollisionLaneScenario>(content).context("parsing collision lane scenario")
}

fn advance_lane_walkers(
    mut commands: Commands,
    mut query: Query<(Entity, &mut SpatialPosition), With<LaneWalker>>,
    config: Res<LaneAdvanceConfig>,
) {
    for (entity, mut position) in &mut query {
        position.center.x += config.step;
        commands.add(move |world: &mut World| {
            mark_spatial_dirty(world, entity);
        });
    }
}

fn spawn_lane_barrier(app: &mut App, x: SimNum, half_height: SimNum) {
    let half_extents = SimVec2::new(SimNum::from_num(0.5), half_height);
    let mut world = app.world_mut();
    let entity = world
        .spawn((
            SpatialPosition::from_xy(x, SimNum::from_num(0.0)),
            SpatialAabb::new(half_extents),
            Collider::aabb(half_extents),
            CollisionBody::immovable(),
            CollisionLayers::new(COLLISION_LAYER_BARRIER, COLLISION_LAYER_UNITS),
        ))
        .id();
    mark_spatial_dirty(&mut world, entity);
}

fn spawn_lane_walker(app: &mut App, x: SimNum, radius: SimNum) -> Entity {
    let position = SpatialPosition::from_xy(x, SimNum::from_num(0.0));
    let mut world = app.world_mut();
    let entity = world
        .spawn((
            LaneWalker,
            SpatialCircle::new(radius),
            position,
            Collider::circle(radius),
            CollisionBody::dynamic(SimNum::from_num(1.0)),
            CollisionLayers::new(
                COLLISION_LAYER_UNITS,
                COLLISION_LAYER_UNITS | COLLISION_LAYER_BARRIER,
            ),
        ))
        .id();
    mark_spatial_dirty(&mut world, entity);
    entity
}
