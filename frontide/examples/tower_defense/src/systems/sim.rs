use bevy::{
    prelude::*,
    sprite::{ColorMaterial, MaterialMesh2dBundle, Sprite, TextureAtlas},
};
use frontide_combat::{
    ActiveProjectiles, AttackOutcome, DamageQueue, Health, ProjectileKind, WeaponSpec, WeaponState,
};
use frontide_core::{rng::DeterministicRng, SimNum, SimTick, SimVec2};
use frontide_orders::{CommandBuffer, PlayerId, StampedCommand};
use frontide_spatial::{
    QueryFilter, Shape, SpatialCircle, SpatialFlags, SpatialIndex, SpatialPosition,
};
use frontide_state::{SimStateMachine, StateGraphId, StateId, StateTransitionEvent};
use frontide_stats::{BaseStats, FinalStats, StatModifiers, StatsDirty};
use frontide_status::{apply_status, StatusId};
use frontide_ui::{AlertFeed, MinimapTracked};

use crate::{
    commands::{GridPoint, TowerDefenseCommand},
    components::{
        BaseHealth, BuildQueue, BuildRejectedEvent, BuildRequest, Creep, FieldEconomy,
        HealthBarFill, HealthBarRoot, IsoColorCache, IsoTileAssets, LaneMinimapMarker,
        MuzzleFlashEvent, Path, PendingRemoval, Position, SpawnGate, Telemetry, Tower,
        TowerDefenseSprites, TowerSelection, TowerVisual, SPATIAL_LAYER_CREEP, SPATIAL_LAYER_TOWER,
    },
    constants::{
        CREEP_GRAPH_ID, CREEP_STATE_DEFEATED, CREEP_STATE_MARCHING, FROST_SLOW_STATUS_ID,
        INTEREST_DIVISOR, INTERMISSION_TICKS, SIM_TICKS_PER_SECOND, TILE_PIXELS,
    },
    data::TowerKind,
    geometry::{iso_from_sim, projectile_travel_ticks},
    multiplayer::LocalPlayer,
    systems::update::ClientPredictionState,
};

pub(crate) fn schedule_spawns(
    mut commands: Commands,
    mut gate: ResMut<SpawnGate>,
    path: Res<Path>,
    mut telemetry: ResMut<Telemetry>,
    mut economy: ResMut<FieldEconomy>,
    creeps: Query<(&Creep, &Health)>,
    iso_tiles: Res<IsoTileAssets>,
    mut color_cache: ResMut<IsoColorCache>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    tick: Res<SimTick>,
) {
    if gate.waves.is_empty() {
        return;
    }

    if gate.all_finished() {
        telemetry.current_wave = None;
        telemetry.next_wave_ticks = None;
        telemetry.upcoming_wave = None;
        telemetry.upcoming_description = None;
        telemetry.upcoming_boss = false;
        return;
    }

    let total_waves = gate.waves.len();
    telemetry.current_wave = Some(gate.current_wave + 1);

    if gate.intermission > 0 {
        let alive = creeps
            .iter()
            .any(|(creep, health)| health.is_alive() && !creep.leaked);
        if !alive {
            gate.intermission = gate.intermission.saturating_sub(1);
        }
        telemetry.next_wave_ticks = Some(gate.intermission);
        return;
    }

    let wave = &gate.waves[gate.current_wave];
    if gate.current_wave + 1 < total_waves {
        let upcoming = &gate.waves[gate.current_wave + 1];
        telemetry.upcoming_wave = Some(upcoming.name.to_string());
        telemetry.upcoming_description = Some(upcoming.description.to_string());
        telemetry.upcoming_boss = upcoming.groups.iter().any(|group| group.boss);
    } else {
        telemetry.upcoming_wave = None;
        telemetry.upcoming_description = None;
        telemetry.upcoming_boss = false;
    }

    if gate.group_index == 0 && gate.spawned_in_group == 0 {
        info!("Wave {}: {}", gate.current_wave + 1, wave.name);
        info!("{}", wave.description);
    }

    if gate.group_index >= wave.groups.len() {
        let reward = wave.reward;
        let interest = (economy.credits / INTEREST_DIVISOR).max(0);
        economy.last_income = reward;
        economy.last_interest = interest;
        economy.credits += reward + interest;
        info!(
            "Wave {} cleared: reward {} + interest {}",
            gate.current_wave + 1,
            reward,
            interest
        );

        gate.current_wave += 1;
        gate.group_index = 0;
        gate.spawned_in_group = 0;
        telemetry.completed_waves += 1;

        if gate.current_wave < total_waves {
            gate.intermission = INTERMISSION_TICKS;
            gate.cooldown = INTERMISSION_TICKS;
            let upcoming = &gate.waves[gate.current_wave];
            telemetry.upcoming_wave = Some(upcoming.name.to_string());
            telemetry.upcoming_description = Some(upcoming.description.to_string());
            telemetry.upcoming_boss = upcoming.groups.iter().any(|group| group.boss);
            telemetry.current_wave = Some(gate.current_wave + 1);
            telemetry.next_wave_ticks = Some(gate.intermission);
        } else {
            telemetry.current_wave = None;
            telemetry.next_wave_ticks = None;
            telemetry.upcoming_wave = None;
            telemetry.upcoming_description = None;
            telemetry.upcoming_boss = false;
        }
        return;
    }

    if gate.cooldown > 0 {
        gate.cooldown -= 1;
        return;
    }

    let group = wave.groups[gate.group_index].clone();
    let lane = group.lane;
    let Some(lane_path) = path.lanes.get(lane) else {
        warn!("lane {} missing path", lane);
        gate.group_index += 1;
        gate.spawned_in_group = 0;
        return;
    };
    let Some(start) = lane_path.first().copied() else {
        gate.group_index += 1;
        gate.spawned_in_group = 0;
        return;
    };

    let start_vec = start;

    let minimap_color = if group.boss {
        Color::srgb(0.95, 0.55, 0.95)
    } else {
        Color::srgb(0.9, 0.35, 0.35)
    };
    let start_iso = iso_from_sim(start_vec);
    let minimap_radius = if group.boss { 7.5 } else { 5.0 };
    let material_handle = color_cache.material_handle(&mut materials, minimap_color);
    let regen_per_second = group.regen_per_tick * SIM_TICKS_PER_SECOND;
    let mut base_stats = BaseStats::default();
    base_stats.move_speed = group.speed;
    base_stats.attack_speed = SimNum::from_num(0);
    base_stats.damage_min = SimNum::from_num(0);
    base_stats.damage_max = SimNum::from_num(0);
    base_stats.armor = SimNum::from_num(0);
    base_stats.hp_max = SimNum::from_num(group.hp);
    base_stats.hp_regen = SimNum::from_num(regen_per_second);
    let max_hp = base_stats.hp_max.to_num::<i32>().max(1);
    let mut final_stats = FinalStats::default();
    final_stats.move_speed = base_stats.move_speed;
    final_stats.hp_max = base_stats.hp_max;
    final_stats.damage_min = base_stats.damage_min;
    final_stats.damage_max = base_stats.damage_max;
    final_stats.attack_period_ticks = u32::MAX;
    final_stats.hp_regen_per_tick = base_stats.hp_regen / SimNum::from_num(SIM_TICKS_PER_SECOND);
    let entity = commands
        .spawn((
            Position(start_vec),
            Creep {
                lane,
                waypoint_index: 1,
                leaked: false,
                bounty: group.bounty,
                leak_damage: group.leak_damage,
                max_hp,
                boss: group.boss,
            },
            Health { hp: max_hp },
            base_stats,
            StatModifiers::default(),
            final_stats,
            StatsDirty(false),
            SpatialPosition::from_xy(start_vec.x, start_vec.y),
            SpatialCircle::new(SimNum::from_num(0.45)),
            SpatialFlags {
                query_layers: 0,
                block_layers: SPATIAL_LAYER_CREEP,
            },
            SimStateMachine::new(
                StateGraphId::from(CREEP_GRAPH_ID),
                StateId::from(CREEP_STATE_MARCHING),
                *tick,
            ),
            MaterialMesh2dBundle {
                mesh: iso_tiles.mesh.clone().into(),
                material: material_handle.clone(),
                transform: Transform::from_xyz(start_iso.x, start_iso.y, 2.0)
                    .with_scale(Vec3::new(0.62, 0.44, 1.0)),
                ..default()
            },
            MinimapTracked::new(minimap_color, minimap_radius),
            LaneMinimapMarker {
                lane,
                base_size: minimap_radius,
                base_color: minimap_color,
            },
        ))
        .id();
    let bar_width = if group.boss {
        TILE_PIXELS * 0.95
    } else {
        TILE_PIXELS * 0.7
    };
    attach_health_bar(&mut commands, entity, max_hp, bar_width);

    info!(
        "tick {:>3}: spawned {:?} on lane {} (wave {} group {})",
        tick.0,
        entity.index(),
        lane,
        gate.current_wave + 1,
        gate.group_index + 1
    );

    if group.boss && gate.spawned_in_group == 0 {
        info!("Boss strider entering lane {}", lane);
    }

    gate.spawned_in_group += 1;
    gate.cooldown = group.interval.max(1);
    telemetry.next_wave_ticks = None;

    if gate.spawned_in_group >= group.creeps {
        gate.spawned_in_group = 0;
        gate.group_index += 1;
        gate.cooldown = group.post_delay;
    }
}

const PLAYER_TOWER_COLORS: [Color; 4] = [
    Color::srgba(0.30, 0.78, 0.64, 1.0),
    Color::srgba(0.94, 0.58, 0.24, 1.0),
    Color::srgba(0.44, 0.64, 0.94, 1.0),
    Color::srgba(0.88, 0.43, 0.70, 1.0),
];

fn owner_color(owner: PlayerId) -> Color {
    let palette_index = usize::from(owner) % PLAYER_TOWER_COLORS.len();
    PLAYER_TOWER_COLORS[palette_index]
}

pub(crate) fn apply_build_requests(
    mut commands: Commands,
    mut queue: ResMut<BuildQueue>,
    towers: Query<&Position, With<Tower>>,
    mut economy: ResMut<FieldEconomy>,
    mut selection: ResMut<TowerSelection>,
    iso_tiles: Res<IsoTileAssets>,
    mut color_cache: ResMut<IsoColorCache>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    mut alerts: Option<ResMut<AlertFeed>>,
    mut predictions: Option<ResMut<ClientPredictionState>>,
    local_player: Option<Res<LocalPlayer>>,
    mut rejection_events: EventWriter<BuildRejectedEvent>,
) {
    if queue.pending.is_empty() {
        return;
    }

    let mut prediction_state = predictions.as_mut();
    let local_player_id = local_player.as_ref().map(|player| player.id);

    for request in queue.pending.drain(..) {
        let tile = GridPoint::from_sim(request.position);
        if local_player_id == Some(request.owner) {
            if let Some(state) = prediction_state.as_deref_mut() {
                state.resolve_build(&tile);
            }
        }
        info!(x = tile.x, y = tile.y, "applying build request");
        let occupied = towers
            .iter()
            .any(|tower_pos| tower_pos.0 == request.position);
        if occupied {
            info!(
                x = tile.x,
                y = tile.y,
                "build request skipped; tile occupied"
            );
            rejection_events.send(BuildRejectedEvent {
                position: request.position,
            });
            continue;
        }

        let blueprint = request.kind.blueprint();
        let base_spec = blueprint.level(0);
        if economy.credits < base_spec.cost {
            info!(
                x = tile.x,
                y = tile.y,
                cost = base_spec.cost,
                credits = economy.credits,
                "build request skipped; insufficient credits"
            );
            if let Some(feed) = alerts.as_mut() {
                feed.push(format!(
                    "Build at ({}, {}) rejected: need {}c, have {}c.",
                    tile.x, tile.y, base_spec.cost, economy.credits
                ));
            }
            rejection_events.send(BuildRejectedEvent {
                position: request.position,
            });
            continue;
        }

        let weapon_spec = base_spec.weapon.clone();
        let sprite_color = owner_color(request.owner);
        let projectile_color = owner_color(request.owner);
        let iso = iso_from_sim(request.position);
        let material_handle = color_cache.material_handle(&mut materials, sprite_color);
        let tower_scale = Vec3::splat(0.96);
        commands.spawn((
            Position(request.position),
            Tower {
                kind: request.kind,
                level: 0,
                owner: request.owner,
            },
            TowerVisual {
                projectile_color,
                projectile_index: base_spec.projectile_index,
                material: material_handle.clone(),
            },
            SpatialPosition::from_xy(request.position.x, request.position.y),
            SpatialCircle::new(SimNum::from_num(0.55)),
            SpatialFlags {
                query_layers: 0,
                block_layers: SPATIAL_LAYER_TOWER,
            },
            weapon_spec,
            WeaponState::default(),
            MaterialMesh2dBundle {
                mesh: iso_tiles.mesh.clone().into(),
                material: material_handle.clone(),
                transform: Transform::from_xyz(iso.x, iso.y, 3.0).with_scale(tower_scale),
                ..default()
            },
            MinimapTracked::new(sprite_color, 6.0).show_when_hidden(true),
        ));

        economy.credits -= base_spec.cost;
        selection.selected = None;
        info!("Built {} tower at ({}, {})", blueprint.name, tile.x, tile.y);
        info!(x = tile.x, y = tile.y, "build request applied");
    }
}

pub(crate) fn advance_creeps(
    path: Res<Path>,
    mut creeps: Query<(
        &mut Position,
        &mut Creep,
        &Health,
        &FinalStats,
        &mut SpatialPosition,
    )>,
) {
    for (mut position, mut creep, health, final_stats, mut spatial) in &mut creeps {
        if !health.is_alive() || creep.leaked {
            continue;
        }

        let Some(lane_path) = path.lanes.get(creep.lane) else {
            creep.leaked = true;
            continue;
        };

        if creep.waypoint_index >= lane_path.len() {
            creep.leaked = true;
            continue;
        }

        let target = lane_path[creep.waypoint_index];
        let speed = final_stats.move_speed.max(SimNum::from_num(0));
        let arrived = position
            .0
            .step_towards(target, speed, SimNum::from_num(0.05));
        if arrived {
            creep.waypoint_index += 1;
            if creep.waypoint_index >= lane_path.len() {
                creep.leaked = true;
            }
        }

        spatial.center = position.0;
    }
}

pub(crate) fn creep_regeneration(mut creeps: Query<(&mut Creep, &mut Health, &FinalStats)>) {
    for (mut creep, mut health, final_stats) in &mut creeps {
        if !health.is_alive() {
            continue;
        }

        let target_max = final_stats.hp_max.to_num::<i32>().max(1);
        if target_max != creep.max_hp {
            creep.max_hp = target_max;
            if health.hp > creep.max_hp {
                health.hp = creep.max_hp;
            }
        }

        let regen_sim = final_stats.hp_regen_per_tick;
        let regen = regen_sim.to_num::<i32>();
        if regen <= 0 {
            continue;
        }
        let new_hp = (health.hp + regen).min(creep.max_hp);
        health.hp = new_hp;
    }
}

pub(crate) fn tower_target_and_fire(
    mut commands: Commands,
    mut towers: Query<
        (
            Entity,
            &Position,
            &WeaponSpec,
            &mut WeaponState,
            &TowerVisual,
        ),
        With<Tower>,
    >,
    creeps: Query<(&Position, &Creep, &Health)>,
    mut rng: ResMut<DeterministicRng>,
    mut queue: ResMut<DamageQueue>,
    mut projectiles: ResMut<ActiveProjectiles>,
    sprites: Res<TowerDefenseSprites>,
    spatial_index: Res<SpatialIndex>,
    mut muzzle_events: EventWriter<MuzzleFlashEvent>,
) {
    for (tower_entity, tower_pos, spec, mut state, tower_visual) in &mut towers {
        state.tick();
        if !state.is_ready() {
            continue;
        }

        let search_shape = Shape::Circle {
            center: tower_pos.0,
            radius: spec.range,
        };
        let filter = QueryFilter {
            include_layers: SPATIAL_LAYER_CREEP,
            ..Default::default()
        };
        let mut candidate: Option<(Entity, SimNum, u32, SimVec2)> = None;
        let nearby = spatial_index.query_area(search_shape, &filter);

        for entity in nearby {
            let Ok((creep_pos, creep, health)) = creeps.get(entity) else {
                continue;
            };
            if !health.is_alive() || creep.leaked {
                continue;
            }
            let dist_sq = tower_pos.0.distance_squared(creep_pos.0);
            if dist_sq > spec.range_squared() {
                continue;
            }
            let index = entity.index();
            let replace = match candidate {
                None => true,
                Some((_, best_dist, best_index, _)) => {
                    dist_sq < best_dist || (dist_sq == best_dist && index < best_index)
                }
            };
            if replace {
                candidate = Some((entity, dist_sq, index, creep_pos.0));
            }
        }

        if let Some((target, distance_sq, _, target_pos)) = candidate {
            let outcome = frontide_combat::resolve_attack(
                spec,
                &mut state,
                distance_sq,
                tower_entity,
                target,
                &mut rng,
                &mut queue,
                &mut projectiles,
            );

            if let AttackOutcome::SpawnedProjectile(_) = outcome {
                muzzle_events.send(MuzzleFlashEvent {
                    position: tower_pos.0,
                    color: tower_visual.projectile_color,
                });
                if let ProjectileKind::Ballistic { speed, .. } = spec.projectile {
                    let travel_ticks = projectile_travel_ticks(distance_sq, speed);
                    spawn_projectile_visual(
                        &mut commands,
                        &sprites,
                        tower_pos.0,
                        target_pos,
                        travel_ticks,
                        tower_visual.projectile_color,
                        tower_visual.projectile_index,
                    );
                }
            }
        }
    }
}

pub(crate) fn tick_projectile_visuals(
    mut commands: Commands,
    mut projectiles: Query<(
        Entity,
        &mut crate::components::ProjectileVisual,
        &mut Position,
    )>,
) {
    for (entity, mut projectile, mut position) in &mut projectiles {
        if projectile.total_ticks == 0 {
            position.0 = projectile.end;
            commands.entity(entity).despawn();
            continue;
        }

        projectile.elapsed_ticks = projectile
            .elapsed_ticks
            .saturating_add(1)
            .min(projectile.total_ticks);

        let elapsed_sim = SimNum::from_num(projectile.elapsed_ticks as i32);
        let total_sim = SimNum::from_num(projectile.total_ticks as i32);
        let t = if total_sim > SimNum::from_num(0) {
            elapsed_sim / total_sim
        } else {
            SimNum::from_num(1)
        };

        let dx = projectile.end.x - projectile.start.x;
        let dy = projectile.end.y - projectile.start.y;
        position.0 = SimVec2::new(projectile.start.x + dx * t, projectile.start.y + dy * t);

        if projectile.elapsed_ticks >= projectile.total_ticks {
            commands.entity(entity).despawn();
        }
    }
}

pub(crate) fn apply_damage_events(
    mut commands: Commands,
    mut queue: ResMut<DamageQueue>,
    mut health_query: Query<&mut Health>,
    towers: Query<&Tower>,
) {
    if queue.is_empty() {
        return;
    }

    for event in queue.drain() {
        if let Ok(mut health) = health_query.get_mut(event.target) {
            health.apply_damage(event.amount);
        }
        if let Ok(tower) = towers.get(event.source) {
            if matches!(tower.kind, TowerKind::Frost) {
                let target = event.target;
                let source = event.source;
                commands.add(move |world: &mut World| {
                    if world
                        .get::<Health>(target)
                        .map(|health| health.is_alive())
                        .unwrap_or(false)
                    {
                        let status_id = StatusId::from(FROST_SLOW_STATUS_ID);
                        let _ = apply_status(world, target, &status_id, source.index() as u64);
                    }
                });
            }
        }
    }
}

pub(crate) fn cleanup_creeps(
    mut commands: Commands,
    creeps: Query<(Entity, &Creep, &Health, Option<&PendingRemoval>)>,
    mut telemetry: ResMut<Telemetry>,
    mut economy: ResMut<FieldEconomy>,
    mut base: ResMut<BaseHealth>,
    tick: Res<SimTick>,
) {
    for (entity, creep, health, pending_opt) in &creeps {
        if !health.is_alive() {
            if pending_opt.is_none() {
                telemetry.defeated += 1;
                economy.credits += creep.bounty;
                if creep.boss {
                    info!("Boss neutralized [{}]", entity.index());
                }
                info!(
                    "tick {:>3}: tower destroyed creep {:?}",
                    tick.0,
                    entity.index()
                );
                commands
                    .entity(entity)
                    .insert(PendingRemoval { remaining_ticks: 1 });
            }
        } else if creep.leaked {
            if pending_opt.is_none() {
                telemetry.leaks += 1;
                base.hp = (base.hp - creep.leak_damage).max(0);
                info!("tick {:>3}: creep {:?} leaked", tick.0, entity.index());
                if base.hp == 0 {
                    info!("Base integrity collapsed.");
                } else if base.hp <= base.max / 4 {
                    warn!("Base critical: {}/{}", base.hp, base.max);
                }
                commands
                    .entity(entity)
                    .insert(PendingRemoval { remaining_ticks: 1 });
            }
        }

        if let Some(pending) = pending_opt {
            if pending.remaining_ticks > 0 {
                commands.entity(entity).insert(PendingRemoval {
                    remaining_ticks: pending.remaining_ticks.saturating_sub(1),
                });
            } else {
                commands.entity(entity).despawn();
            }
        }
    }
}

pub(crate) fn handle_state_transitions(
    mut events: EventReader<StateTransitionEvent>,
    feed: Option<ResMut<AlertFeed>>,
) {
    if let Some(mut feed) = feed {
        for event in events.read() {
            if event.graph.0 == CREEP_GRAPH_ID && event.to.0 == CREEP_STATE_DEFEATED {
                feed.push("Threat neutralized.");
            }
        }
    } else {
        for _ in events.read() {}
    }
}

pub(crate) fn log_status(
    tick: Res<SimTick>,
    creeps: Query<(&Creep, &Health)>,
    towers: Query<(&Tower, &WeaponState)>,
    telemetry: Res<Telemetry>,
    economy: Res<FieldEconomy>,
    base: Res<BaseHealth>,
) {
    let interval = (SIM_TICKS_PER_SECOND as u64) * 6;
    if interval == 0 || tick.0 % interval != 0 {
        return;
    }

    let alive = creeps
        .iter()
        .filter(|(creep, health)| health.is_alive() && !creep.leaked)
        .count();
    let mut tower_ready = 0;
    let mut arrow_towers = 0;
    let mut cannon_towers = 0;
    let mut frost_towers = 0;
    for (tower, state) in &towers {
        match tower.kind {
            TowerKind::Arrow => arrow_towers += 1,
            TowerKind::Cannon => cannon_towers += 1,
            TowerKind::Frost => frost_towers += 1,
        }
        if state.is_ready() {
            tower_ready += 1;
        }
    }
    let wave_label = telemetry
        .current_wave
        .map(|current| format!("{}/{}", current, telemetry.total_waves))
        .unwrap_or_else(|| format!("{}/{}", telemetry.completed_waves, telemetry.total_waves));

    info!(
        "tick {:>3}: alive {} | defeated {} | leaks {} | towers ready {} | tower mix A:{} C:{} F:{} | wave {} | credits {} | base {}/{}",
        tick.0,
        alive,
        telemetry.defeated,
        telemetry.leaks,
        tower_ready,
        arrow_towers,
        cannon_towers,
        frost_towers,
        wave_label,
        economy.credits,
        base.hp,
        base.max
    );
}

fn spawn_projectile_visual(
    commands: &mut Commands,
    sprites: &TowerDefenseSprites,
    start: SimVec2,
    end: SimVec2,
    travel_ticks: u32,
    color: Color,
    sprite_index: usize,
) {
    let start_iso = iso_from_sim(start);
    let end_iso = iso_from_sim(end);
    let direction = end_iso - start_iso;
    let rotation = if direction.length_squared() > f32::EPSILON {
        Quat::from_rotation_z(direction.y.atan2(direction.x))
    } else {
        Quat::IDENTITY
    };
    commands.spawn((
        Position(start),
        crate::components::ProjectileVisual {
            start,
            end,
            total_ticks: travel_ticks.max(1),
            elapsed_ticks: 0,
        },
        SpriteBundle {
            texture: sprites.texture.clone(),
            sprite: Sprite {
                color,
                custom_size: Some(Vec2::splat(TILE_PIXELS * 0.24)),
                ..default()
            },
            transform: Transform::from_xyz(start_iso.x, start_iso.y, 4.0).with_rotation(rotation),
            ..default()
        },
        TextureAtlas {
            layout: sprites.layout.clone(),
            index: sprite_index,
        },
    ));
}

fn attach_health_bar(commands: &mut Commands, owner: Entity, max_hp: i32, bar_width: f32) {
    let clamped_max = max_hp.max(1);
    commands.entity(owner).with_children(|parent| {
        parent
            .spawn((
                HealthBarRoot {
                    max_width: bar_width,
                    max_hp: clamped_max,
                    smoothed_fraction: 1.0,
                },
                SpatialBundle {
                    transform: Transform::from_xyz(0.0, TILE_PIXELS * 0.58, 6.5),
                    ..default()
                },
            ))
            .with_children(|bar| {
                bar.spawn(SpriteBundle {
                    sprite: Sprite {
                        color: Color::srgba(0.05, 0.08, 0.1, 0.75),
                        custom_size: Some(Vec2::new(bar_width, 7.0)),
                        ..default()
                    },
                    transform: Transform::from_xyz(0.0, 0.0, 0.0),
                    ..default()
                });

                bar.spawn((
                    HealthBarFill,
                    SpriteBundle {
                        sprite: Sprite {
                            color: Color::srgba(0.2, 0.85, 0.45, 0.85),
                            custom_size: Some(Vec2::new(bar_width, 5.0)),
                            ..default()
                        },
                        transform: Transform::from_xyz(0.0, 0.0, 0.1),
                        ..default()
                    },
                ));
            });
    });
}

pub(crate) fn process_tower_commands(
    mut commands: Commands,
    mut command_buffer: ResMut<CommandBuffer<TowerDefenseCommand>>,
    mut build_queue: ResMut<BuildQueue>,
    mut economy: ResMut<FieldEconomy>,
    tower_positions: Query<&Position, With<Tower>>,
    mut towers: Query<(
        Entity,
        &Position,
        &mut Tower,
        &mut WeaponSpec,
        &mut WeaponState,
        &mut TowerVisual,
        &mut Handle<ColorMaterial>,
        Option<&mut MinimapTracked>,
    )>,
    mut selection: ResMut<TowerSelection>,
    mut color_cache: ResMut<IsoColorCache>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    tick: Res<SimTick>,
) {
    let frame_commands = command_buffer.drain_tick(tick.0);
    for StampedCommand {
        player, payload, ..
    } in frame_commands
    {
        match payload {
            TowerDefenseCommand::Build { tile, kind } => {
                let position = tile.to_sim();
                let occupied = tower_positions.iter().any(|pos| pos.0 == position);
                if occupied {
                    info!(
                        player,
                        x = tile.x,
                        y = tile.y,
                        "build command skipped; tile occupied"
                    );
                    continue;
                }
                let pending = build_queue
                    .pending
                    .iter()
                    .any(|request| request.position == position);
                if pending {
                    info!(
                        player,
                        x = tile.x,
                        y = tile.y,
                        "build command skipped; tile already pending"
                    );
                    continue;
                }
                build_queue.pending.push(BuildRequest {
                    position,
                    kind,
                    owner: player,
                });
                info!(
                    player,
                    x = tile.x,
                    y = tile.y,
                    tick = tick.0,
                    "build command queued for application"
                );
            }
            TowerDefenseCommand::Upgrade { tile } => {
                let target = tile.to_sim();
                let mut upgraded = false;
                for (
                    _entity,
                    position,
                    mut tower,
                    mut weapon,
                    mut state,
                    mut visual,
                    mut material_handle,
                    minimap,
                ) in towers.iter_mut()
                {
                    if position.0 != target || tower.owner != player {
                        continue;
                    }
                    upgraded = true;
                    let blueprint = tower.kind.blueprint();
                    if let Some(next) = blueprint.next_level(tower.level) {
                        if economy.credits >= next.cost {
                            economy.credits -= next.cost;
                            economy.last_income = 0;
                            economy.last_interest = 0;
                            tower.level += 1;
                            *weapon = next.weapon.clone();
                            state.reset(weapon.cadence);
                            visual.projectile_color = next.projectile_color;
                            visual.projectile_index = next.projectile_index;
                            let new_material =
                                color_cache.material_handle(&mut materials, next.sprite_color);
                            *material_handle = new_material.clone();
                            visual.material = new_material.clone();
                            if let Some(mut tracked) = minimap {
                                tracked.color = next.sprite_color;
                            }
                            info!(
                                player,
                                x = tile.x,
                                y = tile.y,
                                "tower upgraded to {}",
                                next.label
                            );
                            debug!(
                                player,
                                x = tile.x,
                                y = tile.y,
                                tick = tick.0,
                                "upgrade command applied"
                            );
                        } else {
                            info!(
                                player,
                                x = tile.x,
                                y = tile.y,
                                cost = next.cost,
                                credits = economy.credits,
                                "upgrade skipped; insufficient credits"
                            );
                        }
                    } else {
                        info!(
                            player,
                            x = tile.x,
                            y = tile.y,
                            "upgrade skipped; tower already at max level"
                        );
                    }
                    break;
                }
                if !upgraded {
                    debug!(
                        player,
                        x = tile.x,
                        y = tile.y,
                        "upgrade command skipped; tower not found"
                    );
                }
            }
            TowerDefenseCommand::Sell { tile } => {
                let target = tile.to_sim();
                let mut sold = false;
                for (
                    entity,
                    position,
                    tower,
                    _weapon,
                    _state,
                    _visual,
                    _material_handle,
                    _minimap,
                ) in towers.iter_mut()
                {
                    if position.0 != target || tower.owner != player {
                        continue;
                    }
                    sold = true;
                    let blueprint = tower.kind.blueprint();
                    let refund = blueprint.total_investment(tower.level)
                        * blueprint.sell_refund_percent as i32
                        / 100;
                    economy.credits += refund;
                    economy.last_income = refund;
                    economy.last_interest = 0;
                    commands.entity(entity).despawn_recursive();
                    if selection.selected == Some(entity) {
                        selection.selected = None;
                    }
                    info!(player, x = tile.x, y = tile.y, refund, "tower sold");
                    debug!(
                        player,
                        x = tile.x,
                        y = tile.y,
                        tick = tick.0,
                        "sell command applied"
                    );
                    break;
                }
                if !sold {
                    debug!(
                        player,
                        x = tile.x,
                        y = tile.y,
                        "sell command skipped; tower not found"
                    );
                }
            }
        }
    }

    command_buffer.discard_before(tick.0.saturating_add(1));
}
