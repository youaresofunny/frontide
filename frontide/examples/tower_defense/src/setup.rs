use std::collections::HashSet;

use bevy::{
    prelude::*,
    sprite::{ColorMaterial, MaterialMesh2dBundle},
    window::{CursorIcon, PrimaryWindow},
};
use frontide_core::SimVec2;

use crate::{
    components::{
        BaseHealth, BuildQueue, BuildSelection, FieldEconomy, IntroFlyover, IsoCameraState,
        IsoTileAssets, IsometricCamera, Path, Road, SpawnGate, Telemetry, TowerSelection,
    },
    constants::{
        BASE_MAX_HP, CAMERA_Z, CAMERA_ZOOM_LEVELS, INTRO_FLYOVER_SEGMENT_TICKS, ISO_HALF_HEIGHT,
        ISO_HALF_WIDTH, MAX_X, MAX_Y, STARTING_CREDITS, TILE_PIXELS,
    },
    data::default_waves,
    geometry::{build_lane_routes, collect_path_tiles, iso_from_tile},
    lifecycle::ensure_lifecycle_scaffolding,
};

pub(crate) fn initialize_simulation(world: &mut World) {
    ensure_lifecycle_scaffolding(world);

    let lane_routes = build_lane_routes();
    let lanes: Vec<Vec<SimVec2>> = lane_routes
        .iter()
        .map(|route| {
            route
                .iter()
                .map(|&(x, y)| SimVec2::from_i32(x, y))
                .collect()
        })
        .collect();
    world.insert_resource(Path {
        lanes: lanes.clone(),
    });

    let mut path_tiles: HashSet<(i32, i32)> = HashSet::new();
    let mut lane_tiles: Vec<Vec<(i32, i32)>> = Vec::new();
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;

    for route in &lane_routes {
        let tiles = collect_path_tiles(route);
        for &(x, y) in &tiles {
            path_tiles.insert((x, y));
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        lane_tiles.push(tiles);
    }

    let mut build_tiles = Vec::new();
    let mut build_tile_set = HashSet::new();
    for x in 0..=MAX_X {
        for y in -MAX_Y..=MAX_Y {
            let tile = (x, y);
            if path_tiles.contains(&tile)
                || lane_routes
                    .iter()
                    .any(|route| route.first() == Some(&tile) || route.last() == Some(&tile))
            {
                continue;
            }
            build_tile_set.insert(tile);
            build_tiles.push(tile);
            min_x = min_x.min(tile.0);
            max_x = max_x.max(tile.0);
            min_y = min_y.min(tile.1);
            max_y = max_y.max(tile.1);
        }
    }
    build_tiles.sort_by_key(|&(x, y)| (x, y));

    let padding = 3;
    let mut iso_min = Vec2::new(f32::INFINITY, f32::INFINITY);
    let mut iso_max = Vec2::new(f32::NEG_INFINITY, f32::NEG_INFINITY);
    for x in (min_x - padding)..=(max_x + padding) {
        for y in (min_y - padding)..=(max_y + padding) {
            let iso = iso_from_tile((x, y));
            iso_min.x = iso_min.x.min(iso.x - ISO_HALF_WIDTH);
            iso_min.y = iso_min.y.min(iso.y - ISO_HALF_HEIGHT);
            iso_max.x = iso_max.x.max(iso.x + ISO_HALF_WIDTH);
            iso_max.y = iso_max.y.max(iso.y + ISO_HALF_HEIGHT);
        }
    }
    let world_min = iso_min - Vec2::splat(TILE_PIXELS * 0.75);
    let world_max = iso_max + Vec2::splat(TILE_PIXELS * 0.75);
    let iso_center = (world_min + world_max) * 0.5;

    let goal = lane_routes
        .first()
        .and_then(|lane| lane.last())
        .copied()
        .unwrap_or((MAX_X, 0));

    let lane_focus_points = lane_tiles
        .iter()
        .map(|tiles| {
            let mid_index = if tiles.is_empty() { 0 } else { tiles.len() / 2 };
            let focus_tile = tiles.get(mid_index).copied().unwrap_or((0, 0));
            let iso = iso_from_tile(focus_tile);
            Vec3::new(iso.x, iso.y, CAMERA_Z)
        })
        .collect();

    world.insert_resource(Road {
        lanes: lane_tiles,
        build_tiles,
        build_tile_set,
        goal,
        world_min,
        world_max,
        iso_center,
        lane_focus_points,
    });

    let waves = default_waves();
    let total_waves = waves.len();
    world.insert_resource(SpawnGate {
        cooldown: 30,
        intermission: 0,
        waves,
        current_wave: 0,
        group_index: 0,
        spawned_in_group: 0,
    });

    let first_wave = world.resource::<SpawnGate>().waves.first().cloned();
    let (upcoming_wave, upcoming_description, upcoming_boss) = if let Some(wave) = first_wave {
        (
            Some(wave.name.to_string()),
            Some(wave.description.to_string()),
            wave.groups.iter().any(|group| group.boss),
        )
    } else {
        (None, None, false)
    };

    world.insert_resource(Telemetry {
        defeated: 0,
        leaks: 0,
        total_waves,
        completed_waves: 0,
        current_wave: if total_waves > 0 { Some(1) } else { None },
        next_wave_ticks: None,
        upcoming_wave,
        upcoming_description,
        upcoming_boss,
    });

    world.insert_resource(BuildQueue::default());
    world.insert_resource(BuildSelection::default());
    world.insert_resource(FieldEconomy {
        credits: STARTING_CREDITS,
        last_income: 0,
        last_interest: 0,
    });
    world.insert_resource(BaseHealth {
        hp: BASE_MAX_HP,
        max: BASE_MAX_HP,
    });
    world.insert_resource(TowerSelection::default());
}

pub(crate) fn setup_scene(
    mut commands: Commands,
    road: Res<Road>,
    iso_tiles: Res<IsoTileAssets>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
) {
    if let Ok(mut window) = windows.get_single_mut() {
        window.cursor.visible = true;
        window.cursor.icon = CursorIcon::Crosshair;
    }

    let center = road.iso_center;
    let flyover_segments = build_intro_flyover_segments(&road);
    let initial_target = flyover_segments
        .first()
        .copied()
        .unwrap_or(Vec3::new(center.x, center.y, CAMERA_Z));
    let mut camera_bundle = Camera2dBundle::default();
    camera_bundle.transform =
        Transform::from_xyz(initial_target.x, initial_target.y, initial_target.z);
    camera_bundle.projection.scale = CAMERA_ZOOM_LEVELS[1];
    commands.spawn((camera_bundle, IsometricCamera));
    commands.insert_resource(IsoCameraState::new(initial_target, 1));
    commands.insert_resource(IntroFlyover::new(
        flyover_segments,
        INTRO_FLYOVER_SEGMENT_TICKS,
    ));

    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;

    for &(x, y) in &road.build_tiles {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }

    let mut path_tiles: HashSet<(i32, i32)> = HashSet::new();
    for lane in &road.lanes {
        for &(x, y) in lane {
            path_tiles.insert((x, y));
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
    }

    if min_x == i32::MAX {
        min_x = -4;
        max_x = 4;
        min_y = -4;
        max_y = 4;
    }

    let mut unique_path_tiles: Vec<(i32, i32)> = path_tiles.into_iter().collect();
    unique_path_tiles.sort_unstable();

    let padding = 3;
    for x in (min_x - padding)..=(max_x + padding) {
        for y in (min_y - padding)..=(max_y + padding) {
            let iso = iso_from_tile((x, y));
            commands.spawn(MaterialMesh2dBundle {
                mesh: iso_tiles.mesh.clone().into(),
                material: iso_tiles.background.clone(),
                transform: Transform::from_xyz(iso.x, iso.y, -5.0),
                ..default()
            });
        }
    }

    for &(x, y) in &road.build_tiles {
        let iso = iso_from_tile((x, y));
        commands.spawn(MaterialMesh2dBundle {
            mesh: iso_tiles.mesh.clone().into(),
            material: iso_tiles.build.clone(),
            transform: Transform::from_xyz(iso.x, iso.y, -2.5),
            ..default()
        });
    }

    for (x, y) in unique_path_tiles {
        let iso = iso_from_tile((x, y));
        commands.spawn(MaterialMesh2dBundle {
            mesh: iso_tiles.mesh.clone().into(),
            material: iso_tiles.road.clone(),
            transform: Transform::from_xyz(iso.x, iso.y, -1.5),
            ..default()
        });
    }

    for (idx, lane) in road.lanes.iter().enumerate() {
        if let Some(&(x, y)) = lane.first() {
            let color = match idx {
                0 => Color::srgba(0.2, 0.75, 0.4, 0.72),
                1 => Color::srgba(0.75, 0.45, 0.2, 0.72),
                _ => Color::srgba(0.45, 0.45, 0.75, 0.72),
            };
            let iso = iso_from_tile((x, y));
            let material_handle = materials.add(ColorMaterial::from(color));
            commands.spawn(MaterialMesh2dBundle {
                mesh: iso_tiles.mesh.clone().into(),
                material: material_handle,
                transform: Transform::from_xyz(iso.x, iso.y, -0.25),
                ..default()
            });
        }

        if let Some(&(x, y)) = lane.last() {
            let iso = iso_from_tile((x, y));
            commands.spawn(MaterialMesh2dBundle {
                mesh: iso_tiles.mesh.clone().into(),
                material: iso_tiles.goal.clone(),
                transform: Transform::from_xyz(iso.x, iso.y, 0.25),
                ..default()
            });
        }
    }
}

fn build_intro_flyover_segments(road: &Road) -> Vec<Vec3> {
    let mut segments = Vec::new();
    let mut focus_points = road.lane_focus_points.clone();
    if focus_points.len() > 1 {
        focus_points.rotate_left(1);
    }
    let iso_center = road.iso_center;
    segments.push(Vec3::new(
        iso_center.x,
        iso_center.y - TILE_PIXELS * 5.0,
        CAMERA_Z,
    ));
    segments.extend(focus_points);
    segments.push(Vec3::new(iso_center.x, iso_center.y, CAMERA_Z));
    segments
}
