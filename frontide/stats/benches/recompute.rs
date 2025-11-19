use std::time::Duration;

use bevy_app::App;
use criterion::{criterion_group, criterion_main, Criterion};
use frontide_core::FixedSimPlugin;
use frontide_core::FixedSimSchedule;
use frontide_core::{SimNum, SimTick};
use frontide_stats::{
    BaseStats, FinalStats, ModMode, StatClampRegistry, StatMod, StatModifiers, StatsDirty,
    StatsPlugin,
};

fn prepare_app(entity_count: usize) -> App {
    let mut app = App::new();
    app.add_plugins(FixedSimPlugin::default());
    app.add_plugins(StatsPlugin::default());
    app.world_mut()
        .insert_resource(StatClampRegistry::default());

    for idx in 0..entity_count {
        let entity = app
            .world_mut()
            .spawn((
                BaseStats {
                    move_speed: SimNum::from_num(3.0 + ((idx % 5) as f32) * 0.1),
                    attack_speed: SimNum::from_num(1.5),
                    damage_min: SimNum::from_num(8),
                    damage_max: SimNum::from_num(10),
                    armor: SimNum::from_num(2),
                    hp_max: SimNum::from_num(150),
                    hp_regen: SimNum::from_num(3.0),
                    extra: Default::default(),
                },
                StatModifiers::default(),
                FinalStats::default(),
                StatsDirty(true),
            ))
            .id();

        let mut modifiers = app
            .world_mut()
            .get_mut::<StatModifiers>(entity)
            .expect("modifier component present");
        modifiers.push(StatMod {
            source: 0x10 + idx as u64,
            stat: "move_speed".to_string(),
            mode: ModMode::Multiply,
            value: SimNum::from_num(0.95),
            apply_order: 100,
            expires_at: None,
        });
        modifiers.push(StatMod {
            source: 0x20 + idx as u64,
            stat: "attack_speed".to_string(),
            mode: ModMode::AddFlat,
            value: SimNum::from_num(0.25),
            apply_order: 120,
            expires_at: None,
        });
    }

    app
}

fn bench_stats_recompute(c: &mut Criterion) {
    let mut app = prepare_app(1_000);
    let mut group = c.benchmark_group("stats");
    group.measurement_time(Duration::from_secs(5));

    group.bench_function("recompute_1000", |b| {
        b.iter(|| {
            {
                let mut query = app.world_mut().query::<&mut StatsDirty>();
                for mut dirty in query.iter_mut(app.world_mut()) {
                    dirty.mark();
                }
            }
            app.world_mut().resource_mut::<SimTick>().advance();
            app.world_mut().run_schedule(FixedSimSchedule);
        });
    });

    group.finish();
}

criterion_group!(benches, bench_stats_recompute);
criterion_main!(benches);
