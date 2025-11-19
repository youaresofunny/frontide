use std::path::PathBuf;

use bevy::prelude::*;
use bevy::{
    app::{FixedMainScheduleOrder, FixedPostUpdate},
    asset::AssetPlugin,
};
use frontide_combat::{advance_projectiles, CombatPlugin};
use frontide_core::{
    rng::{DeterministicRng, RngSeed},
    FixedCoreSet, FixedSimConfig, FixedSimPlugin, FixedSimSchedule,
};
use frontide_orders::CommandBuffer;
use frontide_render::{FrontideRenderPlugin, RenderSchedule};
use frontide_snapshot::SnapshotPlugin;
use frontide_spatial::SpatialPlugin;
use frontide_state::StatePlugin;
use frontide_stats::StatsPlugin;
use frontide_status::StatusPlugin;
use frontide_ui::{
    FrontideAlertsPlugin, FrontideBindingsPlugin, FrontideHudPlugin, FrontideMinimapPlugin,
    FrontideTelemetryPlugin, UiCommandAppExt, UiMirrorAppExt, UiMirrorSet,
};

use crate::assets::{load_tower_defense_sprites, prepare_iso_tile_assets};
use crate::commands::TowerDefenseCommand;
use crate::components::{BuildRejectedEvent, IsoColorCache, MuzzleFlashEvent};
use crate::constants::{INITIAL_RNG_SEED, SIM_TICKS_PER_SECOND};
use crate::multiplayer;
use crate::setup::{initialize_simulation, setup_scene};
use crate::snapshot::register_snapshot_components;
use crate::systems::{
    advance_creeps, apply_build_requests, apply_camera_state, apply_damage_events,
    capture_render_snapshots, capture_world_hash_system, cleanup_creeps, configure_minimap,
    creep_regeneration, drive_intro_flyover, ensure_lane_pressure_overlay, ensure_render_proxies,
    ensure_render_scalar_channels, handle_build_hotkeys, handle_camera_lane_focus,
    handle_mouse_input, handle_render_mode_toggle, handle_state_transitions, handle_tower_commands,
    integrate_camera_motion, log_status, process_tower_commands, publish_resource_summary,
    register_command_bindings, register_widgets, render_head_ready, report_state_hashes,
    schedule_spawns, spawn_build_rejection_flashes, spawn_muzzle_flashes,
    sync_predicted_build_ghosts, tick_build_rejection_flashes, tick_muzzle_flashes,
    tick_projectile_visuals, tower_target_and_fire, update_camera_pan, update_camera_zoom,
    update_health_bar_visuals, update_hover_visual, update_lane_minimap_markers,
    update_lane_pressure_overlay, update_network_indicator, update_selection_marker,
    ClientPredictionState, RenderMode, RenderVelocityCache, StateHashBuffer, StateHashStatus,
    TowerSummaryMirror,
};

/// Launches the interactive tower defense client.
pub fn run() {
    let asset_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    let asset_path = asset_root
        .to_str()
        .expect("valid asset path for assets directory")
        .to_owned();

    let mut app = App::new();
    app.add_plugins(SnapshotPlugin);
    register_snapshot_components(&mut app);
    app.add_event::<MuzzleFlashEvent>();
    app.add_event::<BuildRejectedEvent>();
    app.insert_resource(CommandBuffer::<TowerDefenseCommand>::new(
        CommandBuffer::<TowerDefenseCommand>::DEFAULT_LATENCY_TICKS,
    ));

    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Frontide Tower Defense".into(),
                    resolution: (960., 600.).into(),
                    ..default()
                }),
                ..default()
            })
            .set(AssetPlugin {
                file_path: asset_path,
                ..default()
            })
            .set(ImagePlugin::default_nearest()),
    );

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
    app.add_plugins(FrontideRenderPlugin::default());
    #[cfg(feature = "render_debug_overlay")]
    app.add_plugins(frontide_render::RenderDebugPlugin);
    app.add_plugins((
        FrontideTelemetryPlugin::default(),
        FrontideHudPlugin::default(),
        FrontideMinimapPlugin,
        FrontideAlertsPlugin,
        FrontideBindingsPlugin,
    ));
    app.install_ui_mirror::<TowerSummaryMirror>();
    app.install_ui_command_flush::<TowerDefenseCommand>();
    app.insert_resource(RenderMode::default());
    app.init_resource::<ClientPredictionState>();

    multiplayer::configure_multiplayer(&mut app);
    register_widgets(&mut app);

    app.init_resource::<IsoColorCache>();
    app.init_resource::<RenderVelocityCache>();
    app.init_resource::<StateHashStatus>();
    app.init_resource::<StateHashBuffer>();

    {
        let mut order = app.world_mut().resource_mut::<FixedMainScheduleOrder>();
        order.insert_before(FixedPostUpdate, FixedSimSchedule);
    }

    initialize_simulation(app.world_mut());

    app.add_systems(
        Startup,
        (
            load_tower_defense_sprites,
            prepare_iso_tile_assets,
            setup_scene,
        )
            .chain(),
    )
    .add_systems(Startup, register_command_bindings)
    .add_systems(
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
        )
            .run_if(multiplayer::shared_sim_ready),
    )
    .add_systems(
        FixedPostUpdate,
        (
            capture_world_hash_system,
            capture_render_snapshots,
            report_state_hashes,
            drive_intro_flyover,
        )
            .chain(),
    )
    .add_systems(Update, update_camera_zoom.before(update_camera_pan))
    .add_systems(Update, handle_camera_lane_focus.before(update_camera_pan))
    .add_systems(Update, update_camera_pan)
    .add_systems(Update, integrate_camera_motion.after(update_camera_pan))
    .add_systems(Update, apply_camera_state.after(integrate_camera_motion))
    .add_systems(Update, handle_build_hotkeys)
    .add_systems(Update, handle_mouse_input)
    .add_systems(Update, handle_tower_commands.after(handle_mouse_input))
    .add_systems(Update, handle_render_mode_toggle)
    .add_systems(Update, spawn_muzzle_flashes)
    .add_systems(Update, tick_muzzle_flashes)
    .add_systems(Update, spawn_build_rejection_flashes)
    .add_systems(Update, tick_build_rejection_flashes)
    .add_systems(Update, update_network_indicator)
    .add_systems(Update, ensure_render_proxies)
    .add_systems(
        Update,
        ensure_render_scalar_channels.after(ensure_render_proxies),
    )
    .add_systems(Update, update_selection_marker)
    .add_systems(Update, configure_minimap)
    .add_systems(Update, ensure_lane_pressure_overlay)
    .add_systems(
        Update,
        update_lane_pressure_overlay.after(ensure_lane_pressure_overlay),
    )
    .add_systems(
        Update,
        update_lane_minimap_markers.after(update_lane_pressure_overlay),
    )
    .add_systems(Update, update_hover_visual)
    .add_systems(
        Update,
        sync_predicted_build_ghosts.after(update_hover_visual),
    )
    .add_systems(
        RenderSchedule,
        update_health_bar_visuals.run_if(render_head_ready),
    )
    .add_systems(Update, publish_resource_summary.after(UiMirrorSet));

    app.run();
}
