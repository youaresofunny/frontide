use bevy::app::{FixedMainScheduleOrder, FixedPostUpdate};
use bevy::input::ButtonInput;
use bevy::prelude::*;
use bevy::render::texture::ImagePlugin;
use bevy::window::PrimaryWindow;
use frontide_core::num::{sim_clamp, SimNum, SimVec2};
use frontide_core::{FixedCoreSet, FixedSimConfig, FixedSimPlugin, FixedSimSchedule, SimTick};
use frontide_orders::{CommandActionId, CommandBuffer, CommandOrderKey, CommandPayload, PlayerId};
use frontide_render::{
    enqueue_snapshot, FrameSnapshot, FrontideRenderPlugin, NetEntityId, RenderProxy,
    RenderScalarChannels, RenderSettings, RenderTransform, ScalarChannel, SnapshotTime,
    TransformSample, UnitSnapshot,
};
use serde::{Deserialize, Serialize};
use smallvec::smallvec;
use std::f32::consts::TAU;

const WINDOW_WIDTH: f32 = 1024.0;
const WINDOW_HEIGHT: f32 = 768.0;
const WORLD_SCALE: f32 = 32.0;
const ARENA_LIMIT: f32 = 14.0;
const LOCAL_PLAYER: PlayerId = 0;
const MAX_ACTIVE_MOBS: usize = 80;
const SIM_TICKS_PER_SECOND: u32 = 30;
const HERO_NET_ID: NetEntityId = NetEntityId(1);
const TILE_SIZE: f32 = 96.0;
const GRID_RADIUS: i32 = 4;

fn main() {
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Frontide MOBA Mini".into(),
                    resolution: (WINDOW_WIDTH, WINDOW_HEIGHT).into(),
                    ..default()
                }),
                ..default()
            })
            .set(ImagePlugin::default_nearest()),
    );
    app.insert_resource(ClearColor(Color::srgb_u8(14, 16, 22)));
    app.add_plugins(FixedSimPlugin {
        config: FixedSimConfig {
            ticks_per_second: SIM_TICKS_PER_SECOND,
        },
    });
    app.insert_resource(CommandBuffer::<MobaCommand>::new(
        CommandBuffer::<MobaCommand>::DEFAULT_LATENCY_TICKS,
    ));
    app.insert_resource(CursorWorld::default());
    app.insert_resource(MobSpawnSchedule::default());
    app.insert_resource(GameStats::default());
    app.insert_resource(RenderIdAllocator::default());
    app.add_plugins(FrontideRenderPlugin::with_settings(RenderSettings {
        delay_ms: 33,
        min_delay_ms: 12,
        max_delay_ms: 90,
        max_extrapolation_ms: 50,
        jitter_buffer_ms: 0,
        hard_resync_gap_ms: 150,
        history_ms: 2_000,
        catchup_threshold_ms: 45,
        catchup_max_speed: 1.4,
    }));
    app.add_systems(Startup, setup_scene);
    app.add_systems(
        Update,
        (
            track_cursor_world,
            handle_mouse_input.after(track_cursor_world),
            update_overlay_text,
            animate_camera,
            update_damage_numbers,
            update_click_decals,
            apply_render_channels,
            update_health_bars,
        ),
    );
    app.add_systems(
        FixedSimSchedule,
        (
            process_player_commands.in_set(FixedCoreSet::ApplyCommands),
            spawn_creeps
                .in_set(FixedCoreSet::ApplyCommands)
                .after(process_player_commands),
            drive_hero_movement.in_set(FixedCoreSet::Grid),
            drive_mob_movement
                .in_set(FixedCoreSet::Grid)
                .after(drive_hero_movement),
            hero_attack.in_set(FixedCoreSet::Combat),
            mob_attack.in_set(FixedCoreSet::Combat).after(hero_attack),
            cleanup_dead_units.in_set(FixedCoreSet::Cleanup),
            update_move_indicator.in_set(FixedCoreSet::RecordTelemetry),
            decay_fx_channels
                .in_set(FixedCoreSet::RecordTelemetry)
                .after(update_move_indicator),
            capture_render_snapshot
                .in_set(FixedCoreSet::RecordTelemetry)
                .after(decay_fx_channels),
        ),
    );

    {
        let mut order = app.world_mut().resource_mut::<FixedMainScheduleOrder>();
        order.insert_before(FixedPostUpdate, FixedSimSchedule);
    }

    app.run();
}

#[derive(Clone, Serialize, Deserialize, Debug)]
enum MobaCommand {
    MoveHero { target: SimVec2 },
}

impl CommandPayload for MobaCommand {
    fn action_id(&self) -> CommandActionId {
        match self {
            MobaCommand::MoveHero { .. } => 1,
        }
    }

    fn order_key(&self) -> CommandOrderKey {
        match self {
            MobaCommand::MoveHero { target } => {
                CommandOrderKey::new(target.x.to_bits() as i64, target.y.to_bits() as i64, 0)
            }
        }
    }
}

#[derive(Component)]
struct Hero {
    move_target: Option<SimVec2>,
    move_speed: SimNum,
    attack_range: SimNum,
    attack_cooldown: u32,
    cooldown_remaining: u32,
    damage: i32,
}

#[derive(Component)]
struct Mob {
    speed: SimNum,
    damage: i32,
}

#[derive(Component, Default)]
struct SimPosition(pub SimVec2);

#[derive(Component)]
struct Health {
    current: i32,
    max: i32,
}

#[derive(Component)]
struct MoveIndicator;

#[derive(Component)]
struct StatsText;

#[derive(Component)]
struct MainCamera;

#[derive(Component)]
struct VisualHeight(pub f32);

#[derive(Component)]
struct ArenaTile;

#[derive(Component)]
struct CameraRig {
    phase: f32,
    amplitude: f32,
    speed: f32,
}

#[derive(Component, Default)]
struct FxChannels {
    selection: SimNum,
    slash: SimNum,
    hit: SimNum,
}

#[derive(Component, Clone, Copy)]
struct BaseColor(pub Color);

#[derive(Component, Clone, Copy)]
struct BaseSize(pub Vec2);

#[derive(Component)]
struct DamageNumber {
    life: f32,
    max_life: f32,
    velocity: Vec2,
    strength: f32,
    color: Color,
}

#[derive(Component)]
struct ClickDecal {
    life: f32,
    max_life: f32,
}

#[derive(Component)]
struct HudPanel;

#[derive(Component)]
struct HealthBarFill {
    max_width: f32,
    height: f32,
    color: Color,
}

#[derive(Resource, Default)]
struct CursorWorld(pub Option<Vec2>);

#[derive(Resource, Default)]
struct GameStats {
    mobs_defeated: u32,
    hero_damage_taken: u32,
    total_commands: u32,
    last_move_tick: u64,
    last_click_world: Option<Vec2>,
}

#[derive(Resource)]
struct RenderIdAllocator {
    next: u64,
}

impl Default for RenderIdAllocator {
    fn default() -> Self {
        Self { next: 2 }
    }
}

impl RenderIdAllocator {
    fn allocate(&mut self) -> NetEntityId {
        let id = NetEntityId(self.next);
        self.next += 1;
        id
    }
}

#[derive(Resource)]
struct MobSpawnSchedule {
    countdowns: [u32; 4],
    offsets: [u32; 4],
    interval: u32,
}

impl Default for MobSpawnSchedule {
    fn default() -> Self {
        Self {
            countdowns: [0, 20, 40, 60],
            offsets: [0; 4],
            interval: 60,
        }
    }
}

#[derive(Component)]
struct MobSprite;

#[derive(Clone, Copy)]
enum SpawnSide {
    North,
    East,
    South,
    West,
}

impl SpawnSide {
    const ALL: [SpawnSide; 4] = [
        SpawnSide::North,
        SpawnSide::East,
        SpawnSide::South,
        SpawnSide::West,
    ];

    fn color(self) -> Color {
        match self {
            SpawnSide::North => Color::srgb(0.9, 0.4, 0.4),
            SpawnSide::East => Color::srgb(0.4, 0.8, 0.95),
            SpawnSide::South => Color::srgb(0.45, 0.9, 0.5),
            SpawnSide::West => Color::srgb(0.95, 0.8, 0.4),
        }
    }
}

fn setup_scene(mut commands: Commands) {
    spawn_arena_tiles(&mut commands);
    commands.spawn((
        Camera2dBundle {
            transform: Transform::from_xyz(0.0, 0.0, 1000.0),
            ..default()
        },
        MainCamera,
        CameraRig {
            phase: 0.0,
            amplitude: 18.0,
            speed: 0.25,
        },
    ));

    let hero_entity = commands
        .spawn((
            Hero {
                move_target: None,
                move_speed: sim(0.18),
                attack_range: sim(2.6),
                attack_cooldown: 20,
                cooldown_remaining: 0,
                damage: 18,
            },
            SimPosition(SimVec2::zero()),
            Health {
                current: 200,
                max: 200,
            },
            VisualHeight(0.5),
            FxChannels::default(),
            BaseColor(Color::srgb(0.3, 0.8, 1.0)),
            SpriteBundle {
                sprite: Sprite {
                    color: Color::srgb(0.3, 0.8, 1.0),
                    custom_size: Some(Vec2::splat(28.0)),
                    ..default()
                },
                transform: Transform::from_translation(Vec3::new(0.0, 0.0, 0.5)),
                ..default()
            },
            BaseSize(Vec2::splat(28.0)),
            RenderProxy {
                net_id: HERO_NET_ID,
            },
            RenderTransform,
            RenderScalarChannels {
                entries: smallvec![
                    ScalarChannel::new("selection"),
                    ScalarChannel::new("slash"),
                    ScalarChannel::new("hit"),
                ],
            },
        ))
        .id();

    commands.entity(hero_entity).with_children(|parent| {
        parent.spawn((SpriteBundle {
            sprite: Sprite {
                color: Color::srgb(0.02, 0.04, 0.08).with_alpha(0.8),
                custom_size: Some(Vec2::new(52.0, 8.0)),
                ..default()
            },
            transform: Transform::from_translation(Vec3::new(0.0, 28.0, 0.55)),
            ..default()
        },));
        parent.spawn((
            SpriteBundle {
                sprite: Sprite {
                    color: Color::srgb(0.2, 0.9, 0.4),
                    custom_size: Some(Vec2::new(50.0, 6.0)),
                    ..default()
                },
                transform: Transform::from_translation(Vec3::new(0.0, 28.0, 0.56)),
                ..default()
            },
            HealthBarFill {
                max_width: 50.0,
                height: 6.0,
                color: Color::srgb(0.2, 0.9, 0.4),
            },
        ));
    });

    commands.spawn((
        SpriteBundle {
            sprite: Sprite {
                color: Color::srgb(1.0, 1.0, 1.0).with_alpha(0.6),
                custom_size: Some(Vec2::splat(22.0)),
                ..default()
            },
            visibility: Visibility::Hidden,
            transform: Transform::from_translation(Vec3::new(0.0, 0.0, 0.4)),
            ..default()
        },
        MoveIndicator,
    ));

    commands
        .spawn((
            NodeBundle {
                style: Style {
                    position_type: PositionType::Absolute,
                    top: Val::Px(16.0),
                    left: Val::Px(16.0),
                    padding: UiRect::all(Val::Px(12.0)),
                    border: UiRect::all(Val::Px(2.0)),
                    ..default()
                },
                background_color: BackgroundColor(Color::srgb(0.05, 0.07, 0.12).with_alpha(0.8)),
                border_color: BorderColor(Color::srgb(0.3, 0.6, 1.0)),
                ..default()
            },
            HudPanel,
        ))
        .with_children(|parent| {
            parent.spawn((
                TextBundle::from_section(
                    "",
                    TextStyle {
                        font_size: 20.0,
                        color: Color::WHITE,
                        ..default()
                    },
                ),
                StatsText,
            ));
        });
}

fn process_player_commands(
    mut hero_query: Query<&mut Hero>,
    mut buffer: ResMut<CommandBuffer<MobaCommand>>,
    tick: Res<SimTick>,
    mut stats: ResMut<GameStats>,
) {
    let commands = buffer.drain_tick(tick.0);
    if let Ok(mut hero) = hero_query.get_single_mut() {
        for command in commands {
            match command.payload {
                MobaCommand::MoveHero { target } => {
                    hero.move_target = Some(clamp_to_arena(target));
                    stats.last_move_tick = command.tick;
                    stats.total_commands += 1;
                }
            }
        }
    }
    buffer.discard_before(tick.0);
}

fn spawn_creeps(
    mut commands: Commands,
    mut schedule: ResMut<MobSpawnSchedule>,
    mob_count: Query<(), With<Mob>>,
    mut render_ids: ResMut<RenderIdAllocator>,
) {
    if mob_count.iter().count() >= MAX_ACTIVE_MOBS {
        return;
    }

    for (idx, side) in SpawnSide::ALL.iter().enumerate() {
        if schedule.countdowns[idx] > 0 {
            schedule.countdowns[idx] -= 1;
            continue;
        }
        schedule.countdowns[idx] = schedule.interval;
        let offset = spawn_offset(schedule.offsets[idx]);
        schedule.offsets[idx] = schedule.offsets[idx].wrapping_add(1);
        let position = spawn_position(*side, offset);
        let color = side.color();

        let net_id = render_ids.allocate();
        let mob_entity = commands
            .spawn((
                Mob {
                    speed: sim(0.11),
                    damage: 8,
                },
                Health {
                    current: 30,
                    max: 30,
                },
                SimPosition(position),
                VisualHeight(0.3),
                FxChannels::default(),
                BaseColor(color),
                SpriteBundle {
                    sprite: Sprite {
                        color,
                        custom_size: Some(Vec2::splat(24.0)),
                        ..default()
                    },
                    transform: Transform::from_translation(sim_to_translation(position, 0.3)),
                    ..default()
                },
                MobSprite,
                BaseSize(Vec2::splat(24.0)),
                RenderProxy { net_id },
                RenderTransform,
                RenderScalarChannels {
                    entries: smallvec![ScalarChannel::new("hit")],
                },
            ))
            .id();

        commands.entity(mob_entity).with_children(|parent| {
            parent.spawn((SpriteBundle {
                sprite: Sprite {
                    color: Color::srgb(0.02, 0.03, 0.05).with_alpha(0.7),
                    custom_size: Some(Vec2::new(32.0, 6.0)),
                    ..default()
                },
                transform: Transform::from_translation(Vec3::new(0.0, 20.0, 0.32)),
                ..default()
            },));
            parent.spawn((
                SpriteBundle {
                    sprite: Sprite {
                        color: Color::srgb(0.95, 0.32, 0.32),
                        custom_size: Some(Vec2::new(30.0, 4.0)),
                        ..default()
                    },
                    transform: Transform::from_translation(Vec3::new(0.0, 20.0, 0.33)),
                    ..default()
                },
                HealthBarFill {
                    max_width: 30.0,
                    height: 4.0,
                    color: Color::srgb(0.95, 0.32, 0.32),
                },
            ));
        });
    }
}

fn drive_hero_movement(mut query: Query<(&mut Hero, &mut SimPosition, &mut FxChannels)>) {
    let Ok((mut hero, mut position, mut fx)) = query.get_single_mut() else {
        return;
    };
    if let Some(target) = hero.move_target {
        let arrived = position.0.step_towards(target, hero.move_speed, sim(0.05));
        if arrived {
            hero.move_target = None;
        }
        fx.selection = sim(1.0);
    } else {
        fx.selection = fx.selection * sim(0.85);
    }
}

fn drive_mob_movement(
    hero_query: Query<&SimPosition, With<Hero>>,
    mut mobs: Query<(&Mob, &mut SimPosition), Without<Hero>>,
) {
    let Ok(hero_pos) = hero_query.get_single() else {
        return;
    };
    for (mob, mut mob_pos) in &mut mobs {
        mob_pos
            .0
            .step_towards(hero_pos.0, mob.speed, SimNum::from_num(0));
    }
}

fn hero_attack(
    mut commands: Commands,
    mut hero_query: Query<(&mut Hero, &SimPosition, &mut FxChannels)>,
    mut mobs: Query<
        (Entity, &SimPosition, &mut Health, Option<&mut FxChannels>),
        (With<Mob>, Without<Hero>),
    >,
    mut stats: ResMut<GameStats>,
) {
    let Ok((mut hero, hero_pos, mut hero_fx)) = hero_query.get_single_mut() else {
        return;
    };
    if hero.cooldown_remaining > 0 {
        hero.cooldown_remaining -= 1;
        return;
    }

    let range_sq = hero.attack_range * hero.attack_range;
    let mut best: Option<(Entity, SimNum)> = None;
    for (entity, mob_pos, _, _) in &mobs {
        let distance_sq = hero_pos.0.distance_squared(mob_pos.0);
        if distance_sq <= range_sq {
            match best {
                Some((_, best_dist)) if distance_sq >= best_dist => {}
                _ => best = Some((entity, distance_sq)),
            }
        }
    }

    let Some((target, _)) = best else {
        return;
    };

    if let Ok((entity, mob_pos, mut health, fx_opt)) = mobs.get_mut(target) {
        hero.cooldown_remaining = hero.attack_cooldown;
        hero_fx.slash = sim(1.0);
        health.current -= hero.damage;
        if let Some(mut fx) = fx_opt {
            fx.hit = sim(1.0);
        }
        spawn_damage_spark(
            &mut commands,
            mob_pos.0,
            hero.damage,
            Color::srgb(1.0, 0.45, 0.45),
        );
        if health.current <= 0 {
            stats.mobs_defeated += 1;
            commands.entity(entity).despawn_recursive();
        }
    }
}

fn mob_attack(
    mut commands: Commands,
    mut hero_query: Query<(&SimPosition, &mut Health, &mut FxChannels), With<Hero>>,
    mobs: Query<(Entity, &SimPosition, &Mob)>,
    mut stats: ResMut<GameStats>,
) {
    let Ok((hero_pos, mut hero_health, mut hero_fx)) = hero_query.get_single_mut() else {
        return;
    };
    let contact_sq = sim(0.5) * sim(0.5);
    for (entity, mob_pos, mob) in &mobs {
        let distance_sq = hero_pos.0.distance_squared(mob_pos.0);
        if distance_sq <= contact_sq {
            hero_health.current = (hero_health.current - mob.damage).max(0);
            stats.hero_damage_taken += mob.damage.max(0) as u32;
            hero_fx.hit = sim(1.0);
            spawn_damage_spark(
                &mut commands,
                hero_pos.0,
                mob.damage,
                Color::srgb(0.45, 0.9, 1.0),
            );
            commands.entity(entity).despawn_recursive();
        }
    }
}

fn cleanup_dead_units(
    mut commands: Commands,
    mob_query: Query<(Entity, &Health, &SimPosition), With<Mob>>,
) {
    let limit = sim(ARENA_LIMIT + 2.0);
    for (entity, health, position) in &mob_query {
        let out_of_bounds = position.0.x > limit
            || position.0.x < -limit
            || position.0.y > limit
            || position.0.y < -limit;
        if health.current <= 0 || out_of_bounds {
            commands.entity(entity).despawn_recursive();
        }
    }
}

fn update_move_indicator(
    hero_query: Query<(&Hero, &SimPosition)>,
    mut indicator_query: Query<(&mut Transform, &mut Visibility), With<MoveIndicator>>,
) {
    let Ok((hero, hero_pos)) = hero_query.get_single() else {
        return;
    };
    let Ok((mut transform, mut visibility)) = indicator_query.get_single_mut() else {
        return;
    };
    if let Some(target) = hero.move_target {
        *visibility = Visibility::Visible;
        transform.translation = sim_to_translation(target, transform.translation.z);
    } else {
        *visibility = Visibility::Visible;
        transform.translation = sim_to_translation(hero_pos.0, transform.translation.z);
    }
}

fn capture_render_snapshot(
    mut commands: Commands,
    tick: Res<SimTick>,
    query: Query<(
        &SimPosition,
        &RenderProxy,
        &VisualHeight,
        Option<&FxChannels>,
        Option<&Health>,
    )>,
) {
    let secs = tick.0 as f64 / SIM_TICKS_PER_SECOND as f64;
    let mut frame = FrameSnapshot::new(SnapshotTime { tick: tick.0, secs });
    for (position, proxy, height, fx, health) in &query {
        let (x, y) = position.0.to_f32();
        let sample = TransformSample::new(
            Vec3::new(x * WORLD_SCALE, y * WORLD_SCALE, height.0),
            Quat::IDENTITY,
            Vec3::ZERO,
        );
        let mut unit = UnitSnapshot::default();
        unit.transform = Some(sample);
        if let Some(fx) = fx {
            push_scalar(&mut unit, "selection", fx.selection);
            push_scalar(&mut unit, "slash", fx.slash);
            push_scalar(&mut unit, "hit", fx.hit);
        }
        if let Some(health) = health {
            let ratio = (health.current.max(0) as f32) / (health.max.max(1) as f32);
            unit.scalars.push(("hp", ratio));
        }
        frame.units.insert(proxy.net_id, unit);
    }
    commands.add(move |world: &mut World| {
        enqueue_snapshot(world, frame);
    });
}

fn decay_fx_channels(mut query: Query<&mut FxChannels>) {
    let decay = sim(0.85);
    for mut fx in &mut query {
        fx.slash *= decay;
        fx.hit *= decay;
        if fx.selection < sim(0.01) {
            fx.selection = sim(0.0);
        }
        if fx.slash < sim(0.01) {
            fx.slash = sim(0.0);
        }
        if fx.hit < sim(0.01) {
            fx.hit = sim(0.0);
        }
    }
}

fn push_scalar(unit: &mut UnitSnapshot, name: &'static str, value: SimNum) {
    let v = value.to_num::<f32>().clamp(0.0, 1.0);
    if v > 0.001 {
        unit.scalars.push((name, v));
    }
}

fn handle_mouse_input(
    mut commands: Commands,
    buttons: Res<ButtonInput<MouseButton>>,
    cursor: Res<CursorWorld>,
    mut buffer: ResMut<CommandBuffer<MobaCommand>>,
    tick: Res<SimTick>,
    mut stats: ResMut<GameStats>,
) {
    if !buttons.just_pressed(MouseButton::Left) {
        return;
    }
    let Some(world) = cursor.0 else {
        return;
    };
    stats.last_click_world = Some(world);
    let sim_target = clamp_to_arena(sim_vec_from_world(world));
    buffer.schedule_local(
        LOCAL_PLAYER,
        tick.0,
        MobaCommand::MoveHero { target: sim_target },
    );
    spawn_click_decal(&mut commands, sim_target);
}

fn track_cursor_world(
    windows: Query<&Window, With<PrimaryWindow>>,
    cameras: Query<(&Camera, &GlobalTransform), With<MainCamera>>,
    mut cursor_world: ResMut<CursorWorld>,
) {
    let Ok(window) = windows.get_single() else {
        cursor_world.0 = None;
        return;
    };
    let Some(cursor_position) = window.cursor_position() else {
        cursor_world.0 = None;
        return;
    };
    let Ok((camera, transform)) = cameras.get_single() else {
        cursor_world.0 = None;
        return;
    };
    if let Some(ray) = camera.viewport_to_world_2d(transform, cursor_position) {
        cursor_world.0 = Some(ray);
    } else {
        cursor_world.0 = None;
    }
}

fn update_overlay_text(
    stats: Res<GameStats>,
    hero_query: Query<&Health, With<Hero>>,
    tick: Res<SimTick>,
    mut text_query: Query<&mut Text, With<StatsText>>,
) {
    let Ok(mut text) = text_query.get_single_mut() else {
        return;
    };
    let (hp, max) = hero_query
        .get_single()
        .map(|h| (h.current, h.max))
        .unwrap_or((0, 0));
    let click_line = stats
        .last_click_world
        .map(|pos| format!("{:>6.0}, {:>6.0}", pos.x, pos.y))
        .unwrap_or_else(|| "—".to_string());
    text.sections[0].value = format!(
        "Hero HP: {hp}/{max}\nCreeps defeated: {}\nDamage taken: {}\nCommands issued: {}\nLast command tick: {}\nLast click: {}\nTick: {}\nLeft click to issue move orders",
        stats.mobs_defeated,
        stats.hero_damage_taken,
        stats.total_commands,
        stats.last_move_tick,
        click_line,
        tick.0,
    );
}

fn apply_render_channels(
    mut query: Query<(&RenderScalarChannels, &mut Sprite, &BaseColor, &BaseSize)>,
) {
    for (channels, mut sprite, base, size) in &mut query {
        let mut selection = 0.0;
        let mut slash = 0.0;
        let mut hit = 0.0;
        for entry in channels.entries.iter() {
            match entry.name {
                "selection" => selection = entry.value,
                "slash" => slash = entry.value,
                "hit" => hit = entry.value,
                _ => {}
            }
        }
        let mut color = base.0;
        if selection > 0.01 {
            color = lerp_color(
                color,
                Color::srgb(0.9, 0.95, 1.0),
                selection.clamp(0.0, 1.0),
            );
        }
        if hit > 0.01 {
            color = lerp_color(color, Color::srgb(1.0, 0.4, 0.4), hit.clamp(0.0, 1.0));
        }
        sprite.color = color;
        let scale = 1.0 + slash * 0.25;
        sprite.custom_size = Some(size.0 * scale);
    }
}

fn spawn_position(side: SpawnSide, offset: SimNum) -> SimVec2 {
    let limit = sim(ARENA_LIMIT);
    match side {
        SpawnSide::North => SimVec2::new(offset, limit),
        SpawnSide::South => SimVec2::new(offset, -limit),
        SpawnSide::East => SimVec2::new(limit, offset),
        SpawnSide::West => SimVec2::new(-limit, offset),
    }
}

fn spawn_offset(counter: u32) -> SimNum {
    const PATTERN: [f32; 5] = [-8.0, -4.0, 0.0, 4.0, 8.0];
    let value = PATTERN[(counter as usize) % PATTERN.len()];
    sim(value)
}

fn clamp_to_arena(mut point: SimVec2) -> SimVec2 {
    let limit = sim(ARENA_LIMIT);
    point.x = sim_clamp(point.x, -limit, limit);
    point.y = sim_clamp(point.y, -limit, limit);
    point
}

fn sim_vec_from_world(world: Vec2) -> SimVec2 {
    SimVec2::from_f32(world.x / WORLD_SCALE, world.y / WORLD_SCALE)
}

fn sim_to_translation(position: SimVec2, z: f32) -> Vec3 {
    let (x, y) = position.to_f32();
    Vec3::new(x * WORLD_SCALE, y * WORLD_SCALE, z)
}

fn sim(value: f32) -> SimNum {
    SimNum::from_num(value)
}

fn spawn_arena_tiles(commands: &mut Commands) {
    for gx in -GRID_RADIUS..=GRID_RADIUS {
        for gy in -GRID_RADIUS..=GRID_RADIUS {
            let world_x = gx as f32 * TILE_SIZE * 0.5;
            let world_y = gy as f32 * TILE_SIZE * 0.5;
            let dist = ((gx * gx + gy * gy) as f32).sqrt();
            let tint = ((GRID_RADIUS as f32 - dist) / GRID_RADIUS as f32).clamp(0.0, 1.0);
            let base = Color::srgb(0.08, 0.1, 0.13);
            let accent = Color::srgb(0.18, 0.2, 0.32);
            let color = lerp_color(base, accent, tint * 0.8);
            commands.spawn((
                SpriteBundle {
                    sprite: Sprite {
                        color,
                        custom_size: Some(Vec2::splat(TILE_SIZE * 0.95)),
                        ..default()
                    },
                    transform: Transform::from_translation(Vec3::new(world_x, world_y, 0.0)),
                    ..default()
                },
                ArenaTile,
            ));
        }
    }

    // perimeter glow
    commands.spawn((
        SpriteBundle {
            sprite: Sprite {
                color: Color::srgb(0.2, 0.4, 0.7).with_alpha(0.15),
                custom_size: Some(Vec2::splat((GRID_RADIUS as f32 + 1.0) * TILE_SIZE * 1.2)),
                ..default()
            },
            transform: Transform::from_translation(Vec3::new(0.0, 0.0, -0.1)),
            ..default()
        },
        ArenaTile,
    ));
}

fn animate_camera(time: Res<Time>, mut query: Query<(&mut Transform, &mut CameraRig)>) {
    for (mut transform, mut rig) in &mut query {
        rig.phase = (rig.phase + rig.speed * time.delta_seconds()).fract();
        let offset = (rig.phase * TAU).sin() * rig.amplitude;
        transform.translation.x = offset * 0.6;
        transform.translation.y = offset * 0.35;
    }
}

fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let a = a.to_srgba();
    let b = b.to_srgba();
    let mix = |x: f32, y: f32| x + (y - x) * t;
    Color::srgba(
        mix(a.red, b.red),
        mix(a.green, b.green),
        mix(a.blue, b.blue),
        mix(a.alpha, b.alpha),
    )
}

fn spawn_damage_spark(commands: &mut Commands, position: SimVec2, amount: i32, color: Color) {
    let strength = (amount.abs() as f32 / 30.0).clamp(0.5, 1.5);
    let life = 0.55;
    commands.spawn((
        SpriteBundle {
            sprite: Sprite {
                color,
                custom_size: Some(Vec2::splat(10.0 * strength)),
                ..default()
            },
            transform: Transform::from_translation(sim_to_translation(position, 0.7)),
            ..default()
        },
        DamageNumber {
            life,
            max_life: life,
            velocity: Vec2::new(0.0, 18.0 * strength),
            strength,
            color,
        },
    ));
}

fn spawn_click_decal(commands: &mut Commands, position: SimVec2) {
    let life = 0.35;
    commands.spawn((
        SpriteBundle {
            sprite: Sprite {
                color: Color::srgba(0.35, 0.8, 1.0, 0.35),
                custom_size: Some(Vec2::splat(40.0)),
                ..default()
            },
            transform: Transform::from_translation(sim_to_translation(position, 0.25)),
            ..default()
        },
        ClickDecal {
            life,
            max_life: life,
        },
    ));
}

fn update_damage_numbers(
    time: Res<Time>,
    mut commands: Commands,
    mut query: Query<(Entity, &mut DamageNumber, &mut Transform, &mut Sprite)>,
) {
    let dt = time.delta_seconds();
    for (entity, mut dmg, mut transform, mut sprite) in &mut query {
        dmg.life -= dt;
        transform.translation.x += dmg.velocity.x * dt;
        transform.translation.y += dmg.velocity.y * dt;
        let ratio = (dmg.life / dmg.max_life).clamp(0.0, 1.0);
        let base = dmg.color.to_srgba();
        sprite.color = Color::srgba(base.red, base.green, base.blue, ratio.powf(1.5));
        if let Some(size) = sprite.custom_size {
            let scale = 1.0 + (1.0 - ratio) * 0.35 * dmg.strength;
            sprite.custom_size = Some(size * scale);
        }
        if dmg.life <= 0.0 {
            commands.entity(entity).despawn_recursive();
        }
    }
}

fn update_click_decals(
    time: Res<Time>,
    mut commands: Commands,
    mut query: Query<(Entity, &mut ClickDecal, &mut Sprite, &mut Transform)>,
) {
    let dt = time.delta_seconds();
    for (entity, mut decal, mut sprite, mut transform) in &mut query {
        decal.life -= dt;
        let ratio = (decal.life / decal.max_life).clamp(0.0, 1.0);
        transform.scale = Vec3::splat(1.0 + (1.0 - ratio) * 0.4);
        let base = sprite.color.to_srgba();
        sprite.color = Color::srgba(base.red, base.green, base.blue, ratio * base.alpha);
        if decal.life <= 0.0 {
            commands.entity(entity).despawn_recursive();
        }
    }
}

fn update_health_bars(
    health_query: Query<&Health>,
    mut fill_query: Query<(&mut Sprite, &mut Transform, &HealthBarFill, &Parent)>,
) {
    for (mut sprite, mut transform, fill, parent) in &mut fill_query {
        if let Ok(health) = health_query.get(parent.get()) {
            let ratio = (health.current.max(0) as f32) / (health.max.max(1) as f32);
            let width = fill.max_width * ratio;
            sprite.custom_size = Some(Vec2::new(width.max(1.0), fill.height));
            sprite.color = if ratio < 0.35 {
                lerp_color(fill.color, Color::srgb(1.0, 0.6, 0.2), 0.6)
            } else {
                fill.color
            };
            let offset = (fill.max_width - width) * 0.5;
            transform.translation.x = -offset;
        }
    }
}
