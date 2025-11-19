use bevy::prelude::*;
use frontide_core::SimNum;
use frontide_state::{
    GuardCall, GuardContext, GuardId, StateCallbackRegistry, StateCallbacks, StateGraphDefinition,
    StateGraphId, StateGraphRegistry, StateGuardRegistry, StateTransitionDefinition,
};
use frontide_status::{Stacking, StatModTemplate, StatusId, StatusSpec, StatusSpecRegistry};
use frontide_ui::AlertFeed;
use smallvec::{smallvec, SmallVec};

use crate::{
    components::Creep,
    constants::{
        CREEP_GRAPH_ID, CREEP_GUARD_DEAD, CREEP_GUARD_LEAKED, CREEP_STATE_DEFEATED,
        CREEP_STATE_LEAKING, CREEP_STATE_MARCHING, FROST_SLOW_STATUS_ID,
    },
};

pub(crate) fn ensure_lifecycle_scaffolding(world: &mut World) {
    register_status_specs(world);
    register_creep_state_guards(world);
    register_creep_state_machine(world);
    register_creep_state_callbacks(world);
}

fn register_status_specs(world: &mut World) {
    let Some(mut registry) = world.get_resource_mut::<StatusSpecRegistry>() else {
        return;
    };

    let status_id = StatusId::from(FROST_SLOW_STATUS_ID);
    if registry.spec(&status_id).is_none() {
        registry.insert(StatusSpec {
            id: status_id,
            tags: smallvec!["slow".to_owned()],
            duration_ticks: 90,
            stacking: Stacking::Refresh,
            periodic: None,
            stat_mods: smallvec![StatModTemplate {
                stat: "move_speed".into(),
                mode: frontide_stats::ModMode::Multiply,
                value: SimNum::from_num(0.55f32),
                apply_order: 120,
            }],
            guards: SmallVec::new(),
        });
    }
}

fn register_creep_state_guards(world: &mut World) {
    let Some(mut registry) = world.get_resource_mut::<StateGuardRegistry>() else {
        return;
    };
    registry.register(GuardId::from(CREEP_GUARD_LEAKED), guard_creep_leaked);
    registry.register(GuardId::from(CREEP_GUARD_DEAD), guard_creep_dead);
}

fn register_creep_state_machine(world: &mut World) {
    let Some(mut registry) = world.get_resource_mut::<StateGraphRegistry>() else {
        return;
    };
    let graph_id = StateGraphId::from(CREEP_GRAPH_ID);
    if registry.get(&graph_id).is_some() {
        return;
    }

    let marching_to_leaking = match GuardCall::parse(CREEP_GUARD_LEAKED) {
        Ok(call) => call,
        Err(err) => {
            warn!(?err, "invalid guard '{}'", CREEP_GUARD_LEAKED);
            return;
        }
    };
    let marching_to_dead = match GuardCall::parse(CREEP_GUARD_DEAD) {
        Ok(call) => call,
        Err(err) => {
            warn!(?err, "invalid guard '{}'", CREEP_GUARD_DEAD);
            return;
        }
    };

    let definition = StateGraphDefinition {
        id: CREEP_GRAPH_ID.into(),
        states: vec![
            CREEP_STATE_MARCHING.into(),
            CREEP_STATE_LEAKING.into(),
            CREEP_STATE_DEFEATED.into(),
        ],
        transitions: vec![
            StateTransitionDefinition {
                from: CREEP_STATE_MARCHING.into(),
                to: CREEP_STATE_LEAKING.into(),
                guard: marching_to_leaking,
            },
            StateTransitionDefinition {
                from: CREEP_STATE_MARCHING.into(),
                to: CREEP_STATE_DEFEATED.into(),
                guard: marching_to_dead.clone(),
            },
            StateTransitionDefinition {
                from: CREEP_STATE_LEAKING.into(),
                to: CREEP_STATE_DEFEATED.into(),
                guard: marching_to_dead,
            },
        ],
    };

    if let Err(err) = registry.register_definition(definition) {
        warn!(?err, "failed to register tower defense creep state graph");
    }
}

fn register_creep_state_callbacks(world: &mut World) {
    let Some(mut registry) = world.get_resource_mut::<StateCallbackRegistry>() else {
        return;
    };
    let graph_id = StateGraphId::from(CREEP_GRAPH_ID);
    if registry.has_callbacks(&graph_id) {
        return;
    }
    registry.register(graph_id, CreepLifecycleCallbacks::default());
}

fn guard_creep_leaked(ctx: &GuardContext, _: Option<&str>) -> bool {
    ctx.world()
        .get::<Creep>(ctx.entity())
        .map(|creep| creep.leaked)
        .unwrap_or(false)
}

fn guard_creep_dead(ctx: &GuardContext, _: Option<&str>) -> bool {
    ctx.world()
        .get::<frontide_combat::Health>(ctx.entity())
        .map(|health| !health.is_alive())
        .unwrap_or(false)
}

#[derive(Default)]
struct CreepLifecycleCallbacks;

impl StateCallbacks for CreepLifecycleCallbacks {
    fn on_enter(&mut self, commands: &mut Commands, _: Entity, state: &frontide_state::StateId) {
        if state.0 == CREEP_STATE_LEAKING {
            commands.add(|world: &mut World| {
                if let Some(mut feed) = world.get_resource_mut::<AlertFeed>() {
                    feed.push("Lane breach detected!");
                }
            });
        }
    }
}
