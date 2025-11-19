use bevy_app::App;
use bevy_ecs::{prelude::*, system::RunSystemOnce};
use frontide_core::{FixedCoreSet, FixedSimPlugin, FixedSimSchedule, SimNum, SimTick, SimVec2};
use frontide_spatial::{
    QueryFilter, Segment, SpatialCircle, SpatialFlags, SpatialIndex, SpatialPlugin, SpatialPosition,
};

#[derive(Component)]
struct Hero {
    cooldown: u32,
    range: SimNum,
    fire_interval: u32,
}

#[derive(Component)]
struct Target;

#[derive(Component)]
struct Position2D(pub SimVec2);

#[derive(Resource, Default)]
struct HookStats {
    total_hooks: u32,
    hits: u32,
    misses: u32,
}

const LAYER_TARGET: u32 = 0b0001;
fn main() {
    let mut app = App::new();
    app.add_plugins((FixedSimPlugin::default(), SpatialPlugin))
        .init_resource::<HookStats>()
        .add_systems(
            FixedSimSchedule,
            (
                drive_target_motion.in_set(FixedCoreSet::ApplyCommands),
                sync_spatial_positions
                    .in_set(FixedCoreSet::ApplyCommands)
                    .after(drive_target_motion),
                hero_fire_hook.in_set(FixedCoreSet::Combat),
                report_stats.in_set(FixedCoreSet::RecordTelemetry),
            ),
        );

    app.world_mut().run_system_once(setup_scene);

    // run for a few seconds worth of ticks
    for _ in 0..180 {
        app.world_mut().run_schedule(FixedSimSchedule);
    }
}

fn setup_scene(mut commands: Commands) {
    let hero_range = SimNum::from_num(8.0);
    let hero_start = SimVec2::zero();
    commands.spawn((
        Hero {
            cooldown: 0,
            range: hero_range,
            fire_interval: 30,
        },
        Position2D(hero_start),
        SpatialPosition::from_xy(hero_start.x, hero_start.y),
        SpatialCircle::new(SimNum::from_num(0.4)),
        SpatialFlags {
            query_layers: 0,
            block_layers: 0,
        },
    ));

    let target_start = SimVec2::from_f32(6.0, 1.5);
    commands.spawn((
        Target,
        Position2D(target_start),
        SpatialPosition::from_xy(target_start.x, target_start.y),
        SpatialCircle::new(SimNum::from_num(0.45)),
        SpatialFlags {
            query_layers: 0,
            block_layers: LAYER_TARGET,
        },
    ));
}

fn drive_target_motion(tick: Res<SimTick>, mut query: Query<&mut Position2D, With<Target>>) {
    let Ok(mut position) = query.get_single_mut() else {
        return;
    };

    // Simple deterministic ping-pong motion along the X axis with slight Y wobble.
    let phase = (tick.0 % 120) as i32;
    let offset_x = if phase < 60 {
        SimNum::from_num(phase as f32 * 0.08)
    } else {
        SimNum::from_num((120 - phase) as f32 * 0.08)
    };
    let wobble = if (tick.0 / 30) % 2 == 0 {
        SimNum::from_num(0.6)
    } else {
        SimNum::from_num(-0.6)
    };
    position.0 = SimVec2::new(
        SimNum::from_num(4.0) + offset_x,
        SimNum::from_num(1.5) + wobble,
    );
}

fn sync_spatial_positions(mut query: Query<(&Position2D, &mut SpatialPosition)>) {
    for (pos, mut spatial) in &mut query {
        spatial.center = pos.0;
    }
}

fn hero_fire_hook(
    mut stats: ResMut<HookStats>,
    mut hero_query: Query<(&mut Hero, &Position2D)>,
    mut target_query: Query<
        (Entity, &mut Position2D, &mut SpatialPosition),
        (With<Target>, Without<Hero>),
    >,
    spatial_index: Res<SpatialIndex>,
    tick: Res<SimTick>,
) {
    let Ok((mut hero, hero_pos)) = hero_query.get_single_mut() else {
        return;
    };
    if hero.cooldown > 0 {
        hero.cooldown -= 1;
        return;
    }

    hero.cooldown = hero.fire_interval;
    stats.total_hooks += 1;
    println!(
        "tick {:>3}: attempting hook #{}, cooldown set to {}",
        tick.0, stats.total_hooks, hero.cooldown
    );

    let Ok((target_entity, mut target_pos, mut target_spatial)) = target_query.get_single_mut()
    else {
        println!("tick {:>3}: no target available", tick.0);
        return;
    };
    let direction = SimVec2::new(target_pos.0.x - hero_pos.0.x, target_pos.0.y - hero_pos.0.y);

    let dir_len_sq = direction.magnitude_squared();
    let end = if dir_len_sq == SimNum::from_num(0) {
        SimVec2::new(hero_pos.0.x + hero.range, hero_pos.0.y)
    } else {
        let length = dir_len_sq.sqrt();
        let scale = hero.range / length;
        SimVec2::new(
            hero_pos.0.x + direction.x * scale,
            hero_pos.0.y + direction.y * scale,
        )
    };

    let segment = Segment {
        start: hero_pos.0,
        end,
    };
    let filter = QueryFilter {
        include_layers: LAYER_TARGET,
        ..Default::default()
    };

    match spatial_index.first_hit_segment(segment, &filter) {
        Some(hit) if hit.entity == target_entity => {
            stats.hits += 1;
            let pull_point = SimVec2::new(hero_pos.0.x + SimNum::from_num(0.5), hero_pos.0.y);
            target_pos.0 = pull_point;
            target_spatial.center = pull_point;
            println!(
                "tick {:>3}: hook HIT entity {:?} at distance {:.2} (span {:.2})",
                tick.0,
                target_entity,
                hit.start.to_num::<f32>(),
                (hit.end - hit.start).to_num::<f32>()
            );
        }
        Some(hit) => {
            stats.misses += 1;
            println!(
                "tick {:>3}: hook intersected unexpected entity {:?}",
                tick.0, hit.entity
            );
        }
        None => {
            stats.misses += 1;
            println!(
                "tick {:>3}: hook MISSED — no targets along the line",
                tick.0
            );
        }
    }
}

fn report_stats(stats: Res<HookStats>, tick: Res<SimTick>) {
    if tick.0 % 60 == 0 {
        println!(
            "tick {:>3}: hooks fired {}, hits {}, misses {}",
            tick.0, stats.total_hooks, stats.hits, stats.misses
        );
    }
}
