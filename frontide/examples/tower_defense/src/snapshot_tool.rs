use std::env;
use std::path::PathBuf;

use crate::commands::TowerDefenseCommand;
use crate::components::{BuildRejectedEvent, IsoColorCache, MuzzleFlashEvent};
use crate::constants::{INITIAL_RNG_SEED, SIM_TICKS_PER_SECOND};
use crate::setup::initialize_simulation;
use crate::snapshot::register_snapshot_components;
use crate::systems::render::RenderVelocityCache;
use crate::systems::{
    advance_creeps, apply_build_requests, apply_damage_events, cleanup_creeps, creep_regeneration,
    handle_state_transitions, log_status, process_tower_commands, schedule_spawns,
    tick_projectile_visuals, tower_target_and_fire,
};
use bevy::prelude::*;
use bevy::MinimalPlugins;
use frontide_combat::{advance_projectiles, CombatPlugin};
use frontide_core::{
    rng::{DeterministicRng, RngSeed},
    FixedCoreSet, FixedSimConfig, FixedSimPlugin, FixedSimSchedule,
};
use frontide_orders::CommandBuffer;
use frontide_snapshot::{
    load_snapshot_from_file, save_snapshot_to_file, SnapshotArchiveHeader, SnapshotCompression,
    SnapshotPlugin,
};
use frontide_spatial::SpatialPlugin;
use frontide_state::StatePlugin;
use frontide_stats::StatsPlugin;
use frontide_status::StatusPlugin;

type NoUpgrade = fn(&SnapshotArchiveHeader, &mut Vec<u8>) -> Result<(), String>;

/// Runs the snapshot CLI using `std::env::args`.
pub fn run_cli() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    run_with_args(args)
}

fn run_with_args(mut args: Vec<String>) -> Result<(), String> {
    if args.is_empty() {
        print_usage();
        return Ok(());
    }
    let command = args.remove(0);
    match command.as_str() {
        "save" => {
            if args.is_empty() {
                print_usage();
                return Ok(());
            }
            let path = PathBuf::from(args.remove(0));
            let ticks: u32 = args
                .get(0)
                .and_then(|value| value.parse().ok())
                .unwrap_or(600);
            let raw = args.iter().any(|arg| arg == "--raw");
            run_save(path, ticks, raw)
        }
        "resume" => {
            if args.len() < 2 {
                print_usage();
                return Ok(());
            }
            let input = PathBuf::from(args.remove(0));
            let extra_ticks: u32 = args.remove(0).parse().map_err(|_| {
                "expected numeric tick count for resume command (e.g. `resume td.snap 300`)"
                    .to_string()
            })?;
            let output = args.get(0).map(PathBuf::from);
            run_resume(input, extra_ticks, output)
        }
        other => Err(format!("unknown snapshot command '{other}'")),
    }
}

fn run_save(path: PathBuf, ticks: u32, raw: bool) -> Result<(), String> {
    let mut app = build_headless_app();
    run_ticks(&mut app, ticks);
    let compression = if raw {
        SnapshotCompression::None
    } else {
        SnapshotCompression::Zstd { level: 3 }
    };
    let meta = save_snapshot_to_file(app.world_mut(), &path, compression)
        .map_err(|err| format!("failed to save snapshot: {err}"))?;
    println!(
        "saved snapshot to {} (tick {}, seed {}, component_crc=0x{:08x})",
        path.display(),
        meta.tick.0,
        meta.seed,
        meta.component_crc
    );
    Ok(())
}

fn run_resume(input: PathBuf, extra_ticks: u32, output: Option<PathBuf>) -> Result<(), String> {
    let mut app = build_headless_app();
    load_snapshot_from_file::<NoUpgrade>(app.world_mut(), &input, None)
        .map_err(|err| format!("failed to load snapshot: {err}"))?;
    println!(
        "loaded snapshot {} (tick {})",
        input.display(),
        app.world().resource::<frontide_core::SimTick>().0
    );
    if extra_ticks > 0 {
        run_ticks(&mut app, extra_ticks);
        println!("advanced simulation by {} ticks", extra_ticks);
    }
    if let Some(path) = output {
        let meta = save_snapshot_to_file(
            app.world_mut(),
            &path,
            SnapshotCompression::Zstd { level: 3 },
        )
        .map_err(|err| format!("failed to write resumed snapshot: {err}"))?;
        println!(
            "resumed snapshot saved to {} (tick {})",
            path.display(),
            meta.tick.0
        );
    }
    Ok(())
}

fn build_headless_app() -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(SnapshotPlugin);
    register_snapshot_components(&mut app);
    app.add_event::<MuzzleFlashEvent>();
    app.add_event::<BuildRejectedEvent>();
    app.insert_resource(RngSeed(INITIAL_RNG_SEED));
    app.init_resource::<DeterministicRng>();
    app.insert_resource(CommandBuffer::<TowerDefenseCommand>::new(0));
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

    app
}

fn run_ticks(app: &mut App, ticks: u32) {
    for _ in 0..ticks {
        app.world_mut().run_schedule(FixedSimSchedule);
    }
}

fn print_usage() {
    eprintln!(
        "tower defense snapshot usage:\n  save <path> [ticks] [--raw]\n  resume <path> <extra_ticks> [output_path]\n"
    );
}
