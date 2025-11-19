use bevy_app::App;
use bevy_ecs::prelude::*;
use frontide_core::{FixedCoreSet, FixedSimPlugin, FixedSimSchedule, SimTick};

fn main() {
    let mut app = App::new();
    app.add_plugins(FixedSimPlugin::default()).add_systems(
        FixedSimSchedule,
        log_tick.in_set(FixedCoreSet::RecordTelemetry),
    );

    for _ in 0..5 {
        app.world_mut().run_schedule(FixedSimSchedule);
    }

    let tick = app.world().resource::<SimTick>();
    println!("minimal sim advanced to tick {}", tick.0);
}

fn log_tick(tick: Res<SimTick>) {
    println!("running tick {}", tick.0);
}
