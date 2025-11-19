use std::env;
use std::sync::{Arc, Mutex};

use bevy::prelude::*;
use bevy::render::mesh::{Indices, Mesh};
use bevy::render::render_asset::RenderAssetUsages;
use bevy::render::render_resource::{Extent3d, PrimitiveTopology, TextureDimension, TextureFormat};
use bevy::render::texture::Image;
use bevy::sprite::{ColorMaterial, TextureAtlasLayout};
use frontide_combat::{advance_projectiles, CombatPlugin, Health, WeaponSpec, WeaponState};
use frontide_core::{
    rng::{DeterministicRng, RngSeed},
    FixedCoreSet, FixedSimConfig, FixedSimPlugin, FixedSimSchedule, SimIdComponent,
};
use frontide_net_authority::{
    AuthorityError, AuthoritySim, FrontideAuthorityApp, NetAuthoritySettings,
};
use frontide_net_proto::{decode_command_payload, FrameCommand};
use frontide_net_server::runtime::AuthoritySessionConfig;
use frontide_orders::{CommandBuffer, StampedCommand};
use frontide_render::{
    flags, FrameSnapshot, NetEntityId, SnapshotTime, TransformSample, UnitSnapshot,
};
use frontide_snapshot::SnapshotPlugin;
use frontide_spatial::SpatialPlugin;
use frontide_state::StatePlugin;
use frontide_stats::StatsPlugin;
use frontide_status::StatusPlugin;
use tracing::{info, warn};
use tracing_subscriber::fmt::time::UtcTime;
use tracing_subscriber::{fmt, EnvFilter};

use crate::command_codec;
use crate::commands::TowerDefenseCommand;
use crate::components::{
    BuildRejectedEvent, Creep, IsoColorCache, IsoTileAssets, MuzzleFlashEvent, Path, Position,
    TowerDefenseSprites,
};
use crate::constants::{INITIAL_RNG_SEED, ISO_HALF_HEIGHT, ISO_HALF_WIDTH, SIM_TICKS_PER_SECOND};
use crate::geometry::iso_from_sim;
use crate::net_fog::{TowerDefenseFogFilter, TowerVisibilityState};
use crate::net_snapshot;
use crate::setup::initialize_simulation;
use crate::snapshot::register_snapshot_components;
use crate::systems::render::{
    compute_world_state_hash, is_near_fog_edge, RenderVelocityCache, StateHashEntry,
    MOVING_SPEED_THRESHOLD,
};
use crate::systems::{
    advance_creeps, apply_build_requests, apply_damage_events, cleanup_creeps, creep_regeneration,
    handle_state_transitions, log_status, process_tower_commands, schedule_spawns,
    tick_projectile_visuals, tower_target_and_fire,
};

const SNAPSHOT_STORE_LIMIT: usize = 128;
const SNAPSHOT_CHUNK_SIZE: usize = 8 * 1024;

/// Runs the NSNM authoritative server for the tower defense example.
pub fn run() -> Result<(), ServerError> {
    init_tracing();

    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        return Ok(());
    }

    let mut settings = NetAuthoritySettings::from_cli_args(args)?;
    settings.snapshot_store_limit = SNAPSHOT_STORE_LIMIT;
    settings.snapshot_chunk_size = SNAPSHOT_CHUNK_SIZE;
    settings.sim_tick_rate = SIM_TICKS_PER_SECOND as u16;

    let sim = ServerSim::new();
    FrontideAuthorityApp::new(settings, sim)
        .run()
        .map_err(ServerError::from)
}

impl AuthoritySim for ServerSim {
    fn prepare(&mut self) {
        self.prepare_assets();
    }

    fn apply_commands(&mut self, tick: u32, commands: &[FrameCommand]) -> Result<(), String> {
        self.ingest_commands(tick, commands)
    }

    fn run_tick(&mut self) {
        self.step_simulation();
        self.refresh_fog_visibility();
    }

    fn snapshot_payload(&mut self, tick: u32, tick_rate: u32) -> Vec<u8> {
        self.capture_snapshot(tick, tick_rate)
    }

    fn world_hash(&mut self) -> Option<(u32, u64)> {
        self.sample_world_hash()
            .map(|entry| (entry.tick, entry.hash))
    }

    fn fog_filter(
        &mut self,
        sessions: &[AuthoritySessionConfig],
        chunk_size: usize,
    ) -> Option<Box<dyn frontide_net_server::runtime::FogFilter>> {
        Some(Box::new(TowerDefenseFogFilter::new(
            self.fog_visibility.clone(),
            sessions,
            chunk_size,
        )))
    }
}

fn print_usage() {
    eprintln!(
        "tower defense server usage:\n  cargo run -p frontide_examples_tower_defense --bin server -- [--input-lead <ticks>] [--grace <ticks>] [--state-hash-interval <ticks>] [--fog full|secure] <bind_addr> <session@addr> [session@addr ...]\n"
    );
}

struct ServerSim {
    app: App,
    fog_visibility: Arc<Mutex<TowerVisibilityState>>,
}

impl ServerSim {
    fn new() -> Self {
        let mut app = App::new();
        app.add_plugins(SnapshotPlugin);
        register_snapshot_components(&mut app);
        app.add_event::<MuzzleFlashEvent>();
        app.add_event::<BuildRejectedEvent>();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(CommandBuffer::<TowerDefenseCommand>::new(0));
        app.insert_resource(RngSeed(INITIAL_RNG_SEED));
        app.init_resource::<DeterministicRng>();
        app.add_plugins(FixedSimPlugin {
            config: FixedSimConfig {
                ticks_per_second: SIM_TICKS_PER_SECOND as u32,
            },
        });
        app.add_plugins(SpatialPlugin);
        app.add_plugins(CombatPlugin);
        app.add_plugins((
            StatsPlugin::default(),
            StatusPlugin::default(),
            StatePlugin::default(),
        ));
        app.init_resource::<IsoColorCache>();
        app.init_resource::<RenderVelocityCache>();
        app.insert_resource(Assets::<Mesh>::default());
        app.insert_resource(Assets::<ColorMaterial>::default());
        app.insert_resource(Assets::<TextureAtlasLayout>::default());
        app.insert_resource(Assets::<Image>::default());

        initialize_simulation(app.world_mut());

        app.add_systems(
            FixedSimSchedule,
            (
                schedule_spawns.in_set(FixedCoreSet::ApplyCommands),
                process_tower_commands
                    .in_set(FixedCoreSet::ApplyCommands)
                    .after(schedule_spawns),
                apply_build_requests
                    .in_set(FixedCoreSet::ApplyCommands)
                    .after(process_tower_commands)
                    .after(schedule_spawns),
                advance_creeps.in_set(FixedCoreSet::Grid),
                advance_projectiles.in_set(FixedCoreSet::Combat),
                creep_regeneration
                    .in_set(FixedCoreSet::Combat)
                    .after(advance_projectiles),
                tick_projectile_visuals
                    .in_set(FixedCoreSet::Combat)
                    .after(creep_regeneration),
                tower_target_and_fire
                    .in_set(FixedCoreSet::Combat)
                    .after(tick_projectile_visuals),
                apply_damage_events
                    .in_set(FixedCoreSet::Combat)
                    .after(tower_target_and_fire),
                cleanup_creeps
                    .in_set(FixedCoreSet::Cleanup)
                    .after(apply_damage_events),
                log_status.in_set(FixedCoreSet::RecordTelemetry),
                handle_state_transitions
                    .in_set(FixedCoreSet::RecordTelemetry)
                    .after(log_status),
            ),
        );

        let fog_visibility = Arc::new(Mutex::new(TowerVisibilityState::new()));

        let mut sim = Self {
            app,
            fog_visibility,
        };
        sim.refresh_fog_visibility();
        sim
    }

    fn prepare_assets(&mut self) {
        install_iso_tile_assets(self.app.world_mut());
        install_stub_sprites(self.app.world_mut());
    }

    fn ingest_commands(&mut self, tick: u32, commands: &[FrameCommand]) -> Result<(), String> {
        let world = self.app.world_mut();
        let mut buffer = world
            .get_resource_mut::<CommandBuffer<TowerDefenseCommand>>()
            .ok_or_else(|| "command buffer resource missing".to_string())?;

        for frame_command in commands {
            let hex_payload: String = frame_command
                .payload
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            info!(
                player = frame_command.player_id,
                tick,
                bytes = frame_command.payload.len(),
                %hex_payload,
                "received frame payload"
            );

            let bundles = match decode_command_payload(&frame_command.payload) {
                Ok(bundle) => {
                    info!(
                        player = frame_command.player_id,
                        tick,
                        count = bundle.len(),
                        "decoded command bundle"
                    );
                    bundle
                }
                Err(err) => {
                    warn!(
                        player = frame_command.player_id,
                        tick,
                        %err,
                        "failed to decode command bundle"
                    );
                    continue;
                }
            };

            for bytes in bundles {
                let payload = match command_codec::decode(&bytes) {
                    Ok(payload) => payload,
                    Err(err) => {
                        warn!(
                            player = frame_command.player_id,
                            tick,
                            %err,
                            "failed to decode tower defense command"
                        );
                        continue;
                    }
                };

                let stamped =
                    StampedCommand::from_payload(frame_command.player_id, tick as u64, payload);
                match &stamped.payload {
                    TowerDefenseCommand::Build { tile, kind } => info!(
                        player = frame_command.player_id,
                        tick,
                        x = tile.x,
                        y = tile.y,
                        kind = ?kind,
                        "decoded build command"
                    ),
                    TowerDefenseCommand::Upgrade { tile } => info!(
                        player = frame_command.player_id,
                        tick,
                        x = tile.x,
                        y = tile.y,
                        "decoded upgrade command"
                    ),
                    TowerDefenseCommand::Sell { tile } => info!(
                        player = frame_command.player_id,
                        tick,
                        x = tile.x,
                        y = tile.y,
                        "decoded sell command"
                    ),
                }
                buffer.insert(stamped);
            }
        }
        Ok(())
    }

    fn step_simulation(&mut self) {
        self.app.world_mut().run_schedule(FixedSimSchedule);
    }

    fn refresh_fog_visibility(&mut self) {
        if let Ok(mut state) = self.fog_visibility.lock() {
            let mut world = self.app.world_mut();
            state.rebuild(&mut world);
        }
    }

    fn capture_snapshot(&mut self, tick: u32, tick_rate: u32) -> Vec<u8> {
        let secs = tick as f64 / tick_rate as f64;
        let mut frame = FrameSnapshot::new(SnapshotTime {
            tick: tick as u64,
            secs,
        });

        let world = self.app.world_mut();
        let mut query = world.query::<(
            &SimIdComponent,
            &Position,
            Option<&Health>,
            Option<&Creep>,
            Option<&WeaponSpec>,
            Option<&WeaponState>,
        )>();
        let mut units = Vec::new();
        {
            let path = world.resource::<Path>();
            for (sim_id, position, health, creep, weapon_spec, weapon_state) in query.iter(&world) {
                let iso = iso_from_sim(position.0);
                let mut unit = UnitSnapshot::default();
                unit.transform = Some(TransformSample::new(
                    Vec3::new(iso.x, iso.y, 0.0),
                    Quat::IDENTITY,
                    Vec3::ZERO,
                ));
                if let (Some(health), Some(creep_data)) = (health, creep) {
                    let max_hp = creep_data.max_hp.max(1) as f32;
                    let hp = health.hp.max(0) as f32;
                    let fraction = (hp / max_hp).clamp(0.0, 1.0);
                    unit.scalars.push(("health", fraction));
                    unit.flags.push(("boss", creep_data.boss));
                    if is_near_fog_edge(creep_data, &path) {
                        unit.flags.push((flags::FOW_EDGE, true));
                        unit.flags.push((flags::BLOCK_EXTRAPOLATION, true));
                    }
                }
                if let (Some(spec), Some(state)) = (weapon_spec, weapon_state) {
                    let cadence = spec.cadence.max(1);
                    let ratio = (state.cooldown.min(cadence) as f32) / cadence as f32;
                    unit.scalars.push(("cooldown", ratio));
                    if !state.is_ready() {
                        unit.flags.push((flags::ATTACKING, true));
                    }
                }
                units.push((NetEntityId(sim_id.0 .0), Vec3::new(iso.x, iso.y, 0.0), unit));
            }
        }

        {
            let mut velocity_cache = world
                .get_resource_mut::<RenderVelocityCache>()
                .expect("render velocity cache");
            for (net_id, pos, mut unit) in units {
                let velocity = velocity_cache.sample(net_id, pos, secs);
                if let Some(transform) = unit.transform.as_mut() {
                    transform.vel = velocity;
                }
                if velocity.length_squared() >= MOVING_SPEED_THRESHOLD * MOVING_SPEED_THRESHOLD {
                    unit.flags.push((flags::MOVING, true));
                }
                frame.units.insert(net_id, unit);
            }
        }

        net_snapshot::encode_frame(&frame)
    }

    fn sample_world_hash(&mut self) -> Option<StateHashEntry> {
        compute_world_state_hash(self.app.world_mut())
    }
}

fn install_iso_tile_assets(world: &mut World) {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        vec![
            [0.0, ISO_HALF_HEIGHT, 0.0],
            [ISO_HALF_WIDTH, 0.0, 0.0],
            [0.0, -ISO_HALF_HEIGHT, 0.0],
            [-ISO_HALF_WIDTH, 0.0, 0.0],
        ],
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; 4]);
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_UV_0,
        vec![[0.5, 1.0], [1.0, 0.5], [0.5, 0.0], [0.0, 0.5]],
    );
    mesh.insert_indices(Indices::U32(vec![0, 1, 2, 0, 2, 3]));
    let mesh_handle = {
        let mut meshes = world
            .get_resource_mut::<Assets<Mesh>>()
            .expect("mesh assets available");
        meshes.add(mesh)
    };

    let (background, build, road, goal) = {
        let mut materials = world
            .get_resource_mut::<Assets<ColorMaterial>>()
            .expect("color materials available");
        (
            materials.add(ColorMaterial::from(Color::srgba(0.04, 0.06, 0.09, 1.0))),
            materials.add(ColorMaterial::from(Color::srgba(0.09, 0.14, 0.2, 0.96))),
            materials.add(ColorMaterial::from(Color::srgba(0.16, 0.24, 0.32, 0.95))),
            materials.add(ColorMaterial::from(Color::srgba(0.85, 0.92, 1.0, 0.96))),
        )
    };

    world.insert_resource(IsoTileAssets {
        mesh: mesh_handle,
        background,
        build,
        road,
        goal,
    });
}

fn install_stub_sprites(world: &mut World) {
    let mut layouts = world
        .get_resource_mut::<Assets<TextureAtlasLayout>>()
        .expect("texture atlas assets available");
    let layout = TextureAtlasLayout::from_grid(UVec2::splat(1), 1, 1, None, None);
    let layout_handle = layouts.add(layout);

    let mut images = world
        .get_resource_mut::<Assets<Image>>()
        .expect("image assets available");
    let image = Image::new_fill(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[255, 255, 255, 255],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    let texture_handle = images.add(image);

    world.insert_resource(TowerDefenseSprites {
        texture: texture_handle,
        layout: layout_handle,
    });
}

#[derive(Debug)]
pub enum ServerError {
    Usage(String),
    Parse(String),
    Authority(AuthorityError),
    Simulation(String),
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServerError::Usage(msg) => write!(f, "{msg}"),
            ServerError::Parse(msg) => write!(f, "{msg}"),
            ServerError::Authority(err) => write!(f, "{err}"),
            ServerError::Simulation(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for ServerError {}

impl From<AuthorityError> for ServerError {
    fn from(value: AuthorityError) -> Self {
        match value {
            AuthorityError::Usage(msg) => ServerError::Usage(msg),
            AuthorityError::Parse(msg) => ServerError::Parse(msg),
            AuthorityError::Simulation(msg) => ServerError::Simulation(msg),
            other => ServerError::Authority(other),
        }
    }
}
fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .or_else(|_| EnvFilter::try_new("info"))
        .unwrap_or_else(|_| EnvFilter::new("info"));

    let subscriber = fmt::Subscriber::builder()
        .with_env_filter(filter)
        .with_target(false)
        .with_timer(UtcTime::rfc_3339())
        .finish();

    let _ = tracing::subscriber::set_global_default(subscriber);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_config_defaults_respect_input_lead() {
        let args = vec!["127.0.0.1:9100".to_string(), "1@127.0.0.1:9101".to_string()];
        let cfg = NetAuthoritySettings::from_cli_args(args.clone()).expect("config");
        assert_eq!(cfg.input_lead, 2);
        assert_eq!(cfg.grace_ticks, 2);
        assert_eq!(
            cfg.fog_policy,
            frontide_net_proto::FogPolicy::FullVisibility
        );
    }

    #[test]
    fn server_config_clamps_grace_to_lead() {
        let args = vec![
            "--input-lead".to_string(),
            "4".to_string(),
            "--grace".to_string(),
            "1".to_string(),
            "127.0.0.1:9100".to_string(),
            "1@127.0.0.1:9101".to_string(),
        ];
        let cfg = NetAuthoritySettings::from_cli_args(args.clone()).expect("config");
        assert_eq!(cfg.input_lead, 4);
        assert_eq!(cfg.grace_ticks, 4);
    }

    #[test]
    fn server_config_allows_explicit_grace_above_lead() {
        let args = vec![
            "--input-lead".to_string(),
            "3".to_string(),
            "--grace".to_string(),
            "8".to_string(),
            "127.0.0.1:9100".to_string(),
            "1@127.0.0.1:9101".to_string(),
        ];
        let cfg = NetAuthoritySettings::from_cli_args(args.clone()).expect("config");
        assert_eq!(cfg.input_lead, 3);
        assert_eq!(cfg.grace_ticks, 8);
    }

    #[test]
    fn server_config_rejects_unknown_flags() {
        let args = vec!["--bogus".to_string(), "127.0.0.1:9100".to_string()];
        let err = NetAuthoritySettings::from_cli_args(args).unwrap_err();
        assert!(matches!(err, AuthorityError::Usage(_)));
    }

    #[test]
    fn server_config_parses_fog_flag() {
        let args = vec![
            "--fog".to_string(),
            "secure".to_string(),
            "127.0.0.1:9100".to_string(),
            "1@127.0.0.1:9101".to_string(),
        ];
        let cfg = NetAuthoritySettings::from_cli_args(args).expect("config");
        assert_eq!(cfg.fog_policy, frontide_net_proto::FogPolicy::FogSecure);
    }
}
