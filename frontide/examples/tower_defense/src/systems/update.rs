use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

use crate::systems::render::StateHashStatus;
use bevy::log::info;
use bevy::{
    ecs::system::SystemParam,
    input::mouse::MouseWheel,
    prelude::*,
    ui::{AlignItems, BackgroundColor, BorderColor, FlexDirection, PositionType, Style},
    window::PrimaryWindow,
};
use frontide_combat::{DamageModel, Health, WeaponSpec, WeaponState};
use frontide_core::{SimTick, SimVec2};
use frontide_net_client::NetFrameState;
use frontide_orders::{CommandBuffer, PlayerId};
use frontide_render::{
    RenderDebugSettings, RenderDelayState, RenderHeadState, RenderProxy, RenderScalarChannels,
    RenderSettings, RenderStallState, RenderTimeline, TransformPolicy,
};
use frontide_spatial::SpatialPosition;
use frontide_ui::{
    AlertFeed, BindingInput, CommandBindings, HudWidgetAppExt, MinimapConfig, MinimapRoot,
    MinimapTracked, ResourceSummary, ResourceSummaryLine, UiCommandBus, UiCommandEnvelope,
    UiMirror,
};

#[derive(Resource, Default)]
pub(crate) struct ClientPredictionState {
    pending_spend: i32,
    builds: HashMap<GridPoint, PredictedBuild>,
}

#[derive(Default)]
struct PredictedBuild {
    cost: i32,
}

#[derive(Component)]
pub(crate) struct PredictedBuildGhost {
    pub tile: GridPoint,
}

impl ClientPredictionState {
    pub fn pending_spend(&self) -> i32 {
        self.pending_spend
    }

    pub fn register_build(&mut self, tile: GridPoint, cost: i32) -> bool {
        if self.builds.contains_key(&tile) {
            return false;
        }
        self.pending_spend += cost;
        self.builds.insert(tile, PredictedBuild { cost });
        true
    }

    pub fn resolve_build(&mut self, tile: &GridPoint) {
        if let Some(pred) = self.builds.remove(tile) {
            self.pending_spend -= pred.cost;
            if self.pending_spend < 0 {
                self.pending_spend = 0;
            }
        }
    }

    pub fn tiles(&self) -> impl Iterator<Item = &GridPoint> {
        self.builds.keys()
    }

    pub fn pending_count(&self) -> usize {
        self.builds.len()
    }
}

#[derive(Resource, Default, Clone)]
pub struct TowerSummaryMirror {
    pub lines: Vec<ResourceSummaryLine>,
}

impl UiMirror for TowerSummaryMirror {
    fn mirror_name() -> Cow<'static, str> {
        Cow::Borrowed("examples.tower_defense.summary")
    }

    fn update(world: &mut World, mirror: &mut Self) {
        mirror.lines = build_summary_lines(world);
    }
}

#[derive(Resource, Default)]
pub(crate) struct LaneOverlayWidgetState {
    pub container: Option<Entity>,
    pub attached: bool,
}

#[derive(Resource, Default)]
pub(crate) struct NetworkIndicatorWidgetState {
    pub text: Option<Entity>,
}

#[derive(Component)]
pub(crate) struct NetworkIndicatorText;

/// Controls whether the client renders with interpolation or raw authoritative poses.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderMode {
    Smooth,
    Raw,
}

impl Default for RenderMode {
    fn default() -> Self {
        Self::Smooth
    }
}

#[derive(SystemParam)]
pub(crate) struct CommandScheduling<'w> {
    pub command_buffer: ResMut<'w, CommandBuffer<TowerDefenseCommand>>,
    pub ui_command_bus: ResMut<'w, UiCommandBus<TowerDefenseCommand>>,
}

#[derive(SystemParam)]
pub(crate) struct ClientNetContext<'w> {
    pub local_player: Res<'w, LocalPlayer>,
    pub net_config: Res<'w, NetConfig>,
    pub net_frame_state: Option<Res<'w, NetFrameState>>,
    pub alerts: Option<ResMut<'w, AlertFeed>>,
    pub pending_network: Option<ResMut<'w, PendingNetworkCommands>>,
    pub predictions: Option<ResMut<'w, ClientPredictionState>>,
}

pub(crate) fn register_widgets(app: &mut App) {
    app.register_hud_widget(spawn_network_indicator_widget);
    app.register_hud_widget(spawn_lane_overlay_widget);
}

pub(crate) fn sync_predicted_build_ghosts(
    mut commands: Commands,
    predictions: Option<Res<ClientPredictionState>>,
    ghosts: Query<(Entity, &PredictedBuildGhost)>,
) {
    let mut existing: HashMap<GridPoint, Entity> = HashMap::new();
    for (entity, ghost) in ghosts.iter() {
        existing.insert(ghost.tile, entity);
    }

    let mut active_tiles: HashSet<GridPoint> = HashSet::new();
    if let Some(predictions) = predictions {
        for tile in predictions.tiles() {
            active_tiles.insert(*tile);
            if existing.contains_key(tile) {
                continue;
            }
            let iso = iso_from_sim(tile.to_sim());
            commands.spawn((
                PredictedBuildGhost { tile: *tile },
                SpriteBundle {
                    sprite: Sprite {
                        color: Color::srgba(0.35, 0.75, 1.0, 0.6),
                        custom_size: Some(Vec2::new(TILE_PIXELS * 0.95, TILE_PIXELS * 0.45)),
                        ..default()
                    },
                    transform: Transform::from_xyz(iso.x, iso.y, 3.2),
                    ..default()
                },
            ));
        }
    }

    for (tile, entity) in existing {
        if !active_tiles.contains(&tile) {
            commands.entity(entity).despawn_recursive();
        }
    }
}

fn spawn_lane_overlay_widget(world: &mut World, _root: Entity) {
    world.init_resource::<LaneOverlayWidgetState>();

    let lane_count = world
        .get_resource::<Road>()
        .map(|road| road.lanes.len())
        .unwrap_or(0);
    if lane_count == 0 {
        return;
    }

    {
        let state = world.resource::<LaneOverlayWidgetState>();
        if state.container.is_some() {
            return;
        }
    }

    let font = {
        let asset_server = world.resource::<AssetServer>();
        asset_server.load("fonts/FiraSans-Bold.ttf")
    };

    let container = world
        .spawn((
            NodeBundle {
                style: Style {
                    position_type: PositionType::Absolute,
                    left: Val::Px(6.0),
                    right: Val::Px(6.0),
                    bottom: Val::Px(6.0),
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(4.0),
                    align_items: AlignItems::Stretch,
                    ..default()
                },
                background_color: BackgroundColor(Color::NONE),
                z_index: ZIndex::Local(2),
                ..default()
            },
            LanePressureContainer,
        ))
        .id();

    for idx in 0..lane_count {
        let row = world
            .spawn(NodeBundle {
                style: Style {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(3.0),
                    ..default()
                },
                background_color: BackgroundColor(Color::NONE),
                ..default()
            })
            .id();
        world.entity_mut(container).add_child(row);

        let label_text = format!("Lane {} – standby", (b'A' + idx as u8) as char);
        let label = world
            .spawn((
                TextBundle::from_section(
                    label_text,
                    TextStyle {
                        font: font.clone(),
                        font_size: 12.0,
                        color: Color::srgb(0.8, 0.88, 1.0),
                    },
                )
                .with_style(Style {
                    width: Val::Percent(100.0),
                    ..default()
                }),
                LanePressureLabel { lane: idx },
            ))
            .id();
        world.entity_mut(row).add_child(label);

        let bar_bg = world
            .spawn(NodeBundle {
                style: Style {
                    width: Val::Percent(100.0),
                    height: Val::Px(8.0),
                    border: UiRect::all(Val::Px(1.0)),
                    ..default()
                },
                background_color: BackgroundColor(Color::srgba(0.05, 0.08, 0.12, 0.78)),
                border_color: BorderColor(Color::srgba(0.2, 0.35, 0.55, 0.9)),
                ..default()
            })
            .id();
        world.entity_mut(row).add_child(bar_bg);

        let fill = world
            .spawn((
                NodeBundle {
                    style: Style {
                        width: Val::Percent(5.0),
                        height: Val::Percent(100.0),
                        ..default()
                    },
                    background_color: BackgroundColor(status_color(1.0)),
                    ..default()
                },
                LanePressureFill { lane: idx },
            ))
            .id();
        world.entity_mut(bar_bg).add_child(fill);
    }

    {
        let mut state = world.resource_mut::<LaneOverlayWidgetState>();
        state.container = Some(container);
        state.attached = false;
    }

    if let Some(root) = world.get_resource::<MinimapRoot>() {
        world.entity_mut(root.0).add_child(container);
        let mut state = world.resource_mut::<LaneOverlayWidgetState>();
        state.attached = true;
    }
}

fn spawn_network_indicator_widget(world: &mut World, _root: Entity) {
    world.init_resource::<NetworkIndicatorWidgetState>();
    let existing = world
        .resource::<NetworkIndicatorWidgetState>()
        .text
        .is_some();
    if existing {
        return;
    }

    let font = {
        let asset_server = world.resource::<AssetServer>();
        asset_server.load("fonts/FiraSans-Bold.ttf")
    };

    let entity = world
        .spawn((
            TextBundle {
                style: Style {
                    position_type: PositionType::Absolute,
                    right: Val::Px(16.0),
                    top: Val::Px(16.0),
                    ..default()
                },
                text: Text::from_section(
                    "Network: Offline",
                    TextStyle {
                        font,
                        font_size: 14.0,
                        color: Color::srgb(0.7, 0.82, 0.92),
                    },
                ),
                ..default()
            },
            NetworkIndicatorText,
        ))
        .id();

    world.resource_mut::<NetworkIndicatorWidgetState>().text = Some(entity);
}

use crate::{
    commands::{GridPoint, TowerDefenseCommand},
    components::{
        BaseHealth, BuildQueue, BuildRejectedEvent, BuildRejectionFlash, BuildSelection, Creep,
        FieldEconomy, HealthBarFill, HealthBarRoot, HoverGhost, IntroFlyover, IsoCameraState,
        IsoColorCache, IsometricCamera, LaneMinimapMarker, LanePressureContainer, LanePressureFill,
        LanePressureLabel, LaneSnapshot, MuzzleFlash, MuzzleFlashEvent, Position, Road,
        SelectionMarker, Telemetry, Tower, TowerSelection,
    },
    constants::{CAMERA_PAN_SPEED, CAMERA_ZOOM_LEVELS, MAX_X, MAX_Y, TILE_PIXELS},
    data::TowerKind,
    geometry::{is_inside_bounds, iso_from_sim, snap_to_grid},
    multiplayer::{LocalPlayer, NetConfig, PendingNetworkCommands},
};

pub(crate) fn handle_build_hotkeys(
    keys: Res<ButtonInput<KeyCode>>,
    mut selection: ResMut<BuildSelection>,
) {
    if keys.just_pressed(KeyCode::Digit1) {
        selection.current = TowerKind::Arrow;
    } else if keys.just_pressed(KeyCode::Digit2) {
        selection.current = TowerKind::Cannon;
    } else if keys.just_pressed(KeyCode::Digit3) {
        selection.current = TowerKind::Frost;
    }
}

pub(crate) fn register_command_bindings(mut bindings: ResMut<CommandBindings>) {
    bindings.register(
        "select_deck_slot_1",
        "Select Arrow tower",
        BindingInput::Key(KeyCode::Digit1),
        &[],
    );
    bindings.register(
        "select_deck_slot_2",
        "Select Cannon tower",
        BindingInput::Key(KeyCode::Digit2),
        &[],
    );
    bindings.register(
        "select_deck_slot_3",
        "Select Frost tower",
        BindingInput::Key(KeyCode::Digit3),
        &[],
    );
    bindings.register(
        "upgrade_tower",
        "Upgrade selected tower",
        BindingInput::Key(KeyCode::KeyU),
        &[],
    );
    bindings.register(
        "sell_tower",
        "Sell selected tower",
        BindingInput::Key(KeyCode::KeyX),
        &[],
    );
    bindings.register(
        "focus_lane_a",
        "Focus camera on lane A",
        BindingInput::Key(KeyCode::F1),
        &[],
    );
    bindings.register(
        "focus_lane_b",
        "Focus camera on lane B",
        BindingInput::Key(KeyCode::F2),
        &[],
    );
    bindings.register(
        "focus_lane_c",
        "Focus camera on lane C",
        BindingInput::Key(KeyCode::F3),
        &[],
    );
    bindings.register(
        "reset_camera",
        "Reset camera framing",
        BindingInput::Key(KeyCode::Space),
        &[],
    );
}

pub(crate) fn handle_mouse_input(
    buttons: Res<ButtonInput<MouseButton>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    camera_q: Query<(&Camera, &GlobalTransform)>,
    road: Res<Road>,
    selection: Res<BuildSelection>,
    mut tower_selection: ResMut<TowerSelection>,
    economy: Res<FieldEconomy>,
    build_queue: Res<BuildQueue>,
    towers: Query<(Entity, &Position, &Tower)>,
    mut scheduling: CommandScheduling,
    tick: Res<SimTick>,
    mut client_ctx: ClientNetContext,
) {
    if !buttons.just_pressed(MouseButton::Left) {
        return;
    }

    let window = match windows.get_single() {
        Ok(window) => window,
        Err(_) => return,
    };

    let Some(cursor_pos) = window.cursor_position() else {
        return;
    };

    let (camera, camera_transform) = match camera_q.get_single() {
        Ok(tuple) => tuple,
        Err(_) => return,
    };

    let Some(world_ray) = camera.viewport_to_world(camera_transform, cursor_pos) else {
        return;
    };

    let world_pos = world_ray.origin.truncate();
    let snapped = snap_to_grid(world_pos);

    let target = SimVec2::from_i32(snapped.0, snapped.1);

    if let Some((entity, _, tower)) = towers.iter().find(|(_, pos, _)| pos.0 == target) {
        if tower.owner == client_ctx.local_player.id {
            tower_selection.selected = Some(entity);
        } else {
            tower_selection.selected = None;
        }
        return;
    }

    if !road.is_build_tile(snapped) {
        tower_selection.selected = None;
        return;
    }

    let blueprint = selection.current.blueprint();
    let base_spec = blueprint.level(0);
    let predicted_spend = if client_ctx.net_config.is_client() {
        client_ctx
            .predictions
            .as_ref()
            .map(|state| state.pending_spend())
            .unwrap_or(0)
    } else {
        0
    };
    let available_credits = economy.credits - predicted_spend;
    if available_credits < base_spec.cost {
        if let Some(feed) = client_ctx.alerts.as_mut() {
            feed.push(format!(
                "Need {} credits to build (have {}).",
                base_spec.cost, available_credits
            ));
        }
        info!(
            cost = base_spec.cost,
            credits = available_credits,
            "build skipped; insufficient credits"
        );
        tower_selection.selected = None;
        return;
    }

    let occupied = towers.iter().any(|(_, pos, _)| pos.0 == target);
    let queued = build_queue
        .pending
        .iter()
        .any(|request| request.position == target);
    if occupied || queued {
        tower_selection.selected = None;
        return;
    }

    let command = TowerDefenseCommand::Build {
        tile: GridPoint::from_sim(target),
        kind: selection.current,
    };

    let issued_tick = authoritative_command_tick(
        &client_ctx.net_config,
        &tick,
        client_ctx.net_frame_state.as_deref(),
    );
    enqueue_command(
        command,
        client_ctx.local_player.id,
        issued_tick,
        &mut scheduling,
        &client_ctx.net_config,
        &mut client_ctx.pending_network,
        &mut client_ctx.alerts,
    );
    if client_ctx.net_config.is_client() {
        if let Some(prediction_state) = client_ctx.predictions.as_mut() {
            prediction_state.register_build(GridPoint::from_sim(target), base_spec.cost);
        }
    }
    tower_selection.selected = None;
}

pub(crate) fn handle_tower_commands(
    keys: Res<ButtonInput<KeyCode>>,
    mut selection: ResMut<TowerSelection>,
    towers: Query<(&Position, &Tower)>,
    economy: Res<FieldEconomy>,
    mut scheduling: CommandScheduling,
    tick: Res<SimTick>,
    mut client_ctx: ClientNetContext,
) {
    let Some(selected) = selection.selected else {
        return;
    };

    let Ok((position, tower)) = towers.get(selected) else {
        selection.selected = None;
        return;
    };

    if tower.owner != client_ctx.local_player.id {
        selection.selected = None;
        return;
    }

    let blueprint = tower.kind.blueprint();
    let tile = GridPoint::from_sim(position.0);
    let issued_tick = authoritative_command_tick(
        &client_ctx.net_config,
        &tick,
        client_ctx.net_frame_state.as_deref(),
    );

    if keys.just_pressed(KeyCode::KeyU) {
        if let Some(next) = blueprint.next_level(tower.level) {
            let predicted_spend = client_ctx
                .predictions
                .as_ref()
                .map(|state| state.pending_spend())
                .unwrap_or(0);
            let available_credits = economy.credits - predicted_spend;
            if available_credits >= next.cost {
                let command = TowerDefenseCommand::Upgrade { tile };
                enqueue_command(
                    command,
                    client_ctx.local_player.id,
                    issued_tick,
                    &mut scheduling,
                    &client_ctx.net_config,
                    &mut client_ctx.pending_network,
                    &mut client_ctx.alerts,
                );
            } else {
                if let Some(feed) = client_ctx.alerts.as_mut() {
                    feed.push(format!(
                        "Need {} credits to upgrade {:?} (have {}).",
                        next.cost, tower.kind, available_credits
                    ));
                }
                info!(
                    cost = next.cost,
                    credits = available_credits,
                    "Not enough credits to upgrade {:?}",
                    tower.kind
                );
            }
        } else {
            info!("Tower {:?} already at max tier", tower.kind);
        }
    }

    if keys.just_pressed(KeyCode::KeyX) {
        let command = TowerDefenseCommand::Sell { tile };
        enqueue_command(
            command,
            client_ctx.local_player.id,
            issued_tick,
            &mut scheduling,
            &client_ctx.net_config,
            &mut client_ctx.pending_network,
            &mut client_ctx.alerts,
        );
        selection.selected = None;
    }
}

pub(crate) fn handle_render_mode_toggle(
    keys: Res<ButtonInput<KeyCode>>,
    mut mode: ResMut<RenderMode>,
    mut settings: ResMut<RenderSettings>,
    mut timeline: ResMut<RenderTimeline>,
    mut debug_settings: ResMut<RenderDebugSettings>,
    mut delay_state: ResMut<RenderDelayState>,
) {
    let mut target = None;
    if keys.just_pressed(KeyCode::F1) {
        target = Some(RenderMode::Raw);
    } else if keys.just_pressed(KeyCode::F2) {
        target = Some(RenderMode::Smooth);
    }

    let Some(new_mode) = target else {
        // No mode toggle; check debug hotkeys.
        #[cfg(feature = "render_debug_overlay")]
        if keys.just_pressed(KeyCode::F3) {
            debug_settings.show_overlay = !debug_settings.show_overlay;
            info!(
                "render debug overlay {}",
                if debug_settings.show_overlay {
                    "enabled"
                } else {
                    "disabled"
                }
            );
        }
        if keys.just_pressed(KeyCode::F4) {
            debug_settings.log_metrics = !debug_settings.log_metrics;
            info!(
                "render metrics logging {}",
                if debug_settings.log_metrics {
                    "enabled"
                } else {
                    "disabled"
                }
            );
        }
        return;
    };

    if *mode == new_mode {
        return;
    }

    *mode = new_mode;
    match new_mode {
        RenderMode::Smooth => {
            settings.delay_ms = 120;
            settings.max_extrapolation_ms = 80;
            delay_state.reconfigure(settings.delay_ms);
        }
        RenderMode::Raw => {
            settings.delay_ms = 0;
            settings.max_extrapolation_ms = 0;
            delay_state.reconfigure(0);
        }
    }
    timeline.update_settings(settings.clone());
    info!("render mode switched to {:?}", new_mode);
}

pub(crate) fn update_network_indicator(
    net_config: Res<NetConfig>,
    stall_state: Option<Res<RenderStallState>>,
    hash_status: Option<Res<StateHashStatus>>,
    mut query: Query<&mut Text, With<NetworkIndicatorText>>,
) {
    let Ok(mut text) = query.get_single_mut() else {
        return;
    };
    if !net_config.is_client() {
        text.sections[0].value = "Network: Offline".into();
        text.sections[0].style.color = Color::srgb(0.7, 0.82, 0.92);
        return;
    }
    let stalled = stall_state
        .as_ref()
        .map(|state| state.is_stalled())
        .unwrap_or(false);
    if stalled {
        text.sections[0].value = "Network: Stall".into();
        text.sections[0].style.color = Color::srgb(1.0, 0.45, 0.32);
    } else {
        if let Some(status) =
            hash_status.and_then(|status| status.last_reported_tick.zip(status.last_reported_hash))
        {
            let (tick, hash) = status;
            text.sections[0].value = format!("Network: Stable (#{hash:016x} @ {tick})");
        } else {
            text.sections[0].value = "Network: Stable".into();
        }
        text.sections[0].style.color = Color::srgb(0.58, 0.96, 0.65);
    }
}

/// Run condition helper ensuring render systems only execute after the timeline is populated.
pub(crate) fn render_head_ready(head_state: Option<Res<RenderHeadState>>) -> bool {
    head_state
        .map(|state| state.apply_head > 0)
        .unwrap_or(false)
}

fn authoritative_command_tick(
    net_config: &NetConfig,
    sim_tick: &SimTick,
    net_frame_state: Option<&NetFrameState>,
) -> u64 {
    if net_config.is_client() {
        net_frame_state
            .map(|state| state.last_applied() as u64)
            .unwrap_or(sim_tick.0)
    } else {
        sim_tick.0
    }
}

fn enqueue_command(
    command: TowerDefenseCommand,
    player: PlayerId,
    issued_tick: u64,
    scheduling: &mut CommandScheduling,
    net_config: &NetConfig,
    pending_network: &mut Option<ResMut<PendingNetworkCommands>>,
    alerts: &mut Option<ResMut<AlertFeed>>,
) {
    let negotiated_latency = if net_config.is_client() {
        Some(
            u32::from(net_config.input_lead())
                .saturating_add(net_config.command_latency())
                .max(1),
        )
    } else {
        None
    };
    if let Some(negotiated_latency) = negotiated_latency {
        let mut buffer_latency = scheduling.command_buffer.latency_ticks();
        if buffer_latency != negotiated_latency {
            warn!(
                player,
                buffer_latency,
                negotiated_latency,
                "command latency mismatch; adjusting network target to negotiated value"
            );
            scheduling
                .command_buffer
                .set_latency_ticks(negotiated_latency);
            buffer_latency = negotiated_latency;
        }
        if buffer_latency == 0 {
            scheduling.command_buffer.set_latency_ticks(1);
        }
    }

    let scheduled_tick =
        scheduling
            .command_buffer
            .schedule_local(player, issued_tick, command.clone());
    let scheduled_tick_u32 = scheduled_tick.min(u32::MAX as u64) as u32;

    if net_config.is_client() {
        if let Some(queue) = pending_network.as_mut() {
            let command_debug = command.clone();
            queue.push(player, scheduled_tick_u32, command.clone());
            info!(
                player,
                issued = issued_tick,
                target = scheduled_tick_u32,
                command = ?command_debug,
                "queued tower command for network dispatch"
            );
        } else {
            warn!(
                "network mode active but PendingNetworkCommands resource missing; falling back to local scheduling"
            );
        }

        if let Some(feed) = alerts.as_deref_mut() {
            if let Some(message) = describe_command(&command) {
                feed.push(message);
            }
        }
    }

    let ui_payload = command.clone();
    scheduling.ui_command_bus.push(UiCommandEnvelope {
        player,
        issued_tick,
        payload: ui_payload,
        latency_override: None,
    });

    debug!(
        player,
        issued = issued_tick,
        target = scheduled_tick,
        "enqueue tower command"
    );
}

fn describe_command(command: &TowerDefenseCommand) -> Option<String> {
    Some(match command {
        TowerDefenseCommand::Build { tile, kind, .. } => {
            format!("Queued {:?} at ({}, {})", kind, tile.x, tile.y)
        }
        TowerDefenseCommand::Upgrade { tile } => {
            format!("Upgrade queued at ({}, {})", tile.x, tile.y)
        }
        TowerDefenseCommand::Sell { tile } => {
            format!("Sell queued at ({}, {})", tile.x, tile.y)
        }
    })
}

fn build_summary_lines(world: &mut World) -> Vec<ResourceSummaryLine> {
    let selection_kind = world
        .get_resource::<BuildSelection>()
        .map(|selection| selection.current)
        .unwrap_or(TowerKind::Arrow);
    let selected_entity = world
        .get_resource::<TowerSelection>()
        .and_then(|selection| selection.selected);
    let (credits, last_income, last_interest) = world
        .get_resource::<FieldEconomy>()
        .map(|economy| (economy.credits, economy.last_income, economy.last_interest))
        .unwrap_or((0, 0, 0));
    let base_state = world
        .get_resource::<BaseHealth>()
        .map(|base| (base.hp, base.max))
        .unwrap_or((0, 0));
    let (
        defeated,
        leaks,
        total_waves,
        completed_waves,
        current_wave,
        next_wave_ticks,
        upcoming_wave,
        upcoming_description,
        upcoming_boss,
    ) = world
        .get_resource::<Telemetry>()
        .map(|telemetry| {
            (
                telemetry.defeated,
                telemetry.leaks,
                telemetry.total_waves,
                telemetry.completed_waves,
                telemetry.current_wave,
                telemetry.next_wave_ticks,
                telemetry.upcoming_wave.clone(),
                telemetry.upcoming_description.clone(),
                telemetry.upcoming_boss,
            )
        })
        .unwrap_or((0, 0, 0, 0, None, None, None, None, false));
    let lane_count = world
        .get_resource::<Road>()
        .map(|road| road.lanes.len())
        .unwrap_or(0);
    let lane_snapshot = {
        let mut creep_query = world.query::<(&Creep, &Health)>();
        capture_lane_snapshot(lane_count, creep_query.iter(world))
    };

    let mut arrow_towers = 0;
    let mut cannon_towers = 0;
    let mut frost_towers = 0;
    let mut ready_towers = 0;
    let mut selected_summary: Option<(TowerKind, usize, WeaponSpec, WeaponState)> = None;

    {
        let mut tower_query = world.query::<(Entity, &Tower, &WeaponSpec, &WeaponState)>();
        for (entity, tower, spec, state) in tower_query.iter(world) {
            match tower.kind {
                TowerKind::Arrow => arrow_towers += 1,
                TowerKind::Cannon => cannon_towers += 1,
                TowerKind::Frost => frost_towers += 1,
            }
            if state.is_ready() {
                ready_towers += 1;
            }
            if Some(entity) == selected_entity {
                selected_summary = Some((tower.kind, tower.level, spec.clone(), state.clone()));
            }
        }
    }

    let blueprint = selection_kind.blueprint();
    let base_spec = blueprint.level(0);
    let wave_label = match current_wave {
        Some(current) => format!("{}/{}", current, total_waves),
        None => format!("{}/{}", completed_waves, total_waves),
    };
    let next_wave = next_wave_ticks
        .map(|ticks| format!("{:.1}s", ticks as f32 / 60.0))
        .unwrap_or_else(|| "-".to_string());

    let mut lines = Vec::new();
    lines.push(ResourceSummaryLine::new("Credits", credits.to_string()));
    lines.push(ResourceSummaryLine::new(
        "Deck",
        format!("{} ({}c)", blueprint.name, base_spec.cost),
    ));
    lines.push(ResourceSummaryLine::new("Wave", wave_label));
    lines.push(ResourceSummaryLine::new("Next Wave", next_wave));
    lines.push(ResourceSummaryLine::new(
        "Base Integrity",
        format!("{}/{}", base_state.0, base_state.1),
    ));
    if let Some(predictions) = world.get_resource::<ClientPredictionState>() {
        let pending = predictions.pending_count();
        if pending > 0 {
            lines.push(ResourceSummaryLine::new(
                "Pending builds",
                format!("{} (-{}c)", pending, predictions.pending_spend()),
            ));
        }
    }

    if lane_count == 0 {
        lines.push(ResourceSummaryLine::new("Lanes", "Map seeded".to_string()));
    } else {
        let lane_counts = &lane_snapshot.counts;
        let lane_integrity = &lane_snapshot.integrity;
        for (idx, count) in lane_counts.iter().enumerate() {
            let health_ratio = if *count > 0 { lane_integrity[idx] } else { 0.0 };
            let lane_label = ((b'A' + idx as u8) as char).to_string();
            let status = if *count == 0 {
                "clear".to_string()
            } else {
                let pct = (health_ratio * 100.0).round().clamp(0.0, 100.0) as i32;
                format!("{} creeps • {:>3}%", count, pct)
            };
            lines.push(ResourceSummaryLine::new(
                format!("Lane {}", lane_label),
                status,
            ));
        }
    }

    lines.push(ResourceSummaryLine::new(
        "Tower Grid",
        format!(
            "A:{} C:{} F:{} | Ready {}",
            arrow_towers, cannon_towers, frost_towers, ready_towers
        ),
    ));
    lines.push(ResourceSummaryLine::new(
        "Telemetry",
        format!(
            "Active {} • Neutralized {} • Leaks {}",
            lane_snapshot.alive, defeated, leaks
        ),
    ));

    if last_income > 0 || last_interest > 0 {
        lines.push(ResourceSummaryLine::new(
            "Last reward",
            format!("+{} (+{} interest)", last_income, last_interest),
        ));
    }

    lines.push(ResourceSummaryLine::new(
        "Camera",
        "F1-F3 focus lanes • Space reset • Scroll zoom".to_string(),
    ));
    lines.push(ResourceSummaryLine::new(
        "Commands",
        "1/2/3 build • U upgrade • X sell".to_string(),
    ));

    lines.push(ResourceSummaryLine::value_only(
        blueprint.summary.to_string(),
    ));

    if let Some(mut label) = upcoming_wave {
        if upcoming_boss {
            label.push_str(" (boss)");
        }
        lines.push(ResourceSummaryLine::new("Upcoming", label));
        if let Some(desc) = upcoming_description {
            lines.push(ResourceSummaryLine::value_only(desc));
        }
    }

    if let Some((kind, level, spec, state)) = selected_summary {
        let tower_blueprint = kind.blueprint();
        let cooldown_text = if state.is_ready() {
            "Ready".to_string()
        } else {
            format!("Cooldown {}", state.cooldown)
        };
        let damage = match spec.damage_model {
            DamageModel::Direct { amount, .. } => amount,
        };
        lines.push(ResourceSummaryLine::value_only(format!(
            "{} L{} -> dmg {} | {} | range {:.1}",
            tower_blueprint.name,
            level + 1,
            damage,
            cooldown_text,
            spec.range.to_num::<f32>()
        )));
        if let Some(next) = tower_blueprint.next_level(level) {
            lines.push(ResourceSummaryLine::new(
                "Upgrade",
                format!("{} ({}c)", next.label, next.cost),
            ));
        } else {
            lines.push(ResourceSummaryLine::value_only("Max tier".to_string()));
        }
        let refund = tower_blueprint.total_investment(level)
            * tower_blueprint.sell_refund_percent as i32
            / 100;
        lines.push(ResourceSummaryLine::new(
            "Sell",
            format!("{}c refund", refund),
        ));
    }

    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        commands::{GridPoint, TowerDefenseCommand},
        constants::SIM_TICKS_PER_SECOND,
        data::TowerKind,
        multiplayer::{ClientConfig, NetConfig, PendingNetworkCommands},
    };
    use bevy::{
        ecs::system::SystemState,
        prelude::{App, Res, ResMut, Vec2, Vec3},
    };
    use frontide_net_client::NetFrameState;
    use frontide_net_proto::FogPolicy;
    use std::net::SocketAddr;

    fn dummy_client_config() -> ClientConfig {
        ClientConfig {
            session_id: 1,
            bind_addr: "127.0.0.1:0".parse::<SocketAddr>().unwrap(),
            remote_addr: "127.0.0.1:0".parse::<SocketAddr>().unwrap(),
            start_tick: 0,
            sim_tick_rate: SIM_TICKS_PER_SECOND as u16,
            max_window: 64,
            grace_ticks: 2,
            input_lead: 2,
            max_credit: 8,
            snapshot_interval: 0,
            command_latency: 1,
            client_tag: "test".into(),
            fog_policy: FogPolicy::FullVisibility,
        }
    }

    #[test]
    fn enqueue_command_client_queues_network_only() {
        let mut app = App::new();
        app.insert_resource(CommandBuffer::<TowerDefenseCommand>::new(0));
        app.insert_resource(UiCommandBus::<TowerDefenseCommand>::default());
        app.insert_resource(PendingNetworkCommands::default());
        app.insert_resource(AlertFeed::default());
        app.insert_resource(crate::multiplayer::client_config(&dummy_client_config()));

        let issued_tick = 10u64;
        let command = TowerDefenseCommand::Build {
            tile: GridPoint { x: 4, y: -2 },
            kind: TowerKind::Arrow,
        };

        let mut world = app.world_mut();
        let mut state = SystemState::<(
            CommandScheduling,
            Option<ResMut<PendingNetworkCommands>>,
            Res<NetConfig>,
            Option<ResMut<AlertFeed>>,
        )>::new(&mut world);
        {
            let (mut scheduling, mut pending_opt, net_config, mut alerts) =
                state.get_mut(&mut world);
            enqueue_command(
                command.clone(),
                0,
                issued_tick,
                &mut scheduling,
                &net_config,
                &mut pending_opt,
                &mut alerts,
            );
        }
        state.apply(&mut world);

        {
            let pending = app.world().resource::<PendingNetworkCommands>();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending.first_target_tick(), Some(issued_tick as u32 + 3));
        }

        {
            let ui_bus = app.world().resource::<UiCommandBus<TowerDefenseCommand>>();
            assert!(!ui_bus.is_empty());
        }

        let mut world = app.world_mut();
        let mut buffer_state =
            SystemState::<ResMut<CommandBuffer<TowerDefenseCommand>>>::new(&mut world);
        {
            let mut buffer = buffer_state.get_mut(&mut world);
            assert_eq!(buffer.latency_ticks(), 3);
            let target_tick = issued_tick + buffer.latency_ticks() as u64;
            let drained = buffer.drain_tick(target_tick);
            assert_eq!(drained.len(), 1);
        }
        buffer_state.apply(&mut world);
    }

    #[test]
    fn enqueue_command_client_without_pending_falls_back_to_local() {
        let mut app = App::new();
        app.insert_resource(CommandBuffer::<TowerDefenseCommand>::new(2));
        app.insert_resource(UiCommandBus::<TowerDefenseCommand>::default());
        app.insert_resource(AlertFeed::default());
        app.insert_resource(crate::multiplayer::client_config(&dummy_client_config()));

        let issued_tick = 12u64;
        let command = TowerDefenseCommand::Upgrade {
            tile: GridPoint { x: 3, y: -1 },
        };

        let mut world = app.world_mut();
        let mut state = SystemState::<(
            CommandScheduling,
            Option<ResMut<PendingNetworkCommands>>,
            Res<NetConfig>,
            Option<ResMut<AlertFeed>>,
        )>::new(&mut world);
        {
            let (mut scheduling, mut pending_opt, net_config, mut alerts) =
                state.get_mut(&mut world);
            assert!(pending_opt.is_none());
            enqueue_command(
                command.clone(),
                0,
                issued_tick,
                &mut scheduling,
                &net_config,
                &mut pending_opt,
                &mut alerts,
            );
        }
        state.apply(&mut world);

        {
            let ui_bus = app.world().resource::<UiCommandBus<TowerDefenseCommand>>();
            assert!(!ui_bus.is_empty());
        }
        let mut world = app.world_mut();
        let mut buffer_state =
            SystemState::<ResMut<CommandBuffer<TowerDefenseCommand>>>::new(&mut world);
        {
            let mut buffer = buffer_state.get_mut(&mut world);
            let target_tick = issued_tick + buffer.latency_ticks() as u64;
            assert_eq!(buffer.drain_tick(target_tick).len(), 1);
        }
        buffer_state.apply(&mut world);
    }

    #[test]
    fn enqueue_command_offline_routes_via_ui_and_buffer() {
        let mut app = App::new();
        app.insert_resource(CommandBuffer::<TowerDefenseCommand>::new(2));
        app.insert_resource(UiCommandBus::<TowerDefenseCommand>::default());
        app.insert_resource(AlertFeed::default());
        app.insert_resource(crate::multiplayer::offline_config());

        let issued_tick = 7u64;
        let command = TowerDefenseCommand::Sell {
            tile: GridPoint { x: 1, y: 1 },
        };

        let mut world = app.world_mut();
        let mut state = SystemState::<(
            CommandScheduling,
            Option<ResMut<PendingNetworkCommands>>,
            Res<NetConfig>,
            Option<ResMut<AlertFeed>>,
        )>::new(&mut world);
        {
            let (mut scheduling, mut pending_opt, net_config, mut alerts) =
                state.get_mut(&mut world);
            assert!(pending_opt.is_none());
            enqueue_command(
                command.clone(),
                0,
                issued_tick,
                &mut scheduling,
                &net_config,
                &mut pending_opt,
                &mut alerts,
            );
        }
        state.apply(&mut world);

        {
            let ui_bus = app.world().resource::<UiCommandBus<TowerDefenseCommand>>();
            assert!(!ui_bus.is_empty());
        }

        let mut world = app.world_mut();
        let mut buffer_state =
            SystemState::<ResMut<CommandBuffer<TowerDefenseCommand>>>::new(&mut world);
        {
            let mut buffer = buffer_state.get_mut(&mut world);
            let target_tick = issued_tick + buffer.latency_ticks() as u64;
            let drained = buffer.drain_tick(target_tick);
            assert_eq!(drained.len(), 1);
        }
        buffer_state.apply(&mut world);
    }

    #[test]
    fn authoritative_tick_defaults_to_sim_when_offline() {
        let net_config = NetConfig::offline::<TowerDefenseCommand>();
        let sim_tick = SimTick(37);
        let result = authoritative_command_tick(&net_config, &sim_tick, None);
        assert_eq!(result, 37);
    }

    #[test]
    fn authoritative_tick_prefers_net_frame_state_for_clients() {
        let config = dummy_client_config();
        let net_config = NetConfig::client::<TowerDefenseCommand>(&config);
        let sim_tick = SimTick(5);
        let net_state = NetFrameState::new(72);
        let result = authoritative_command_tick(&net_config, &sim_tick, Some(&net_state));
        assert_eq!(result, 72);
    }

    #[test]
    fn authoritative_tick_falls_back_when_state_missing() {
        let config = dummy_client_config();
        let net_config = NetConfig::client::<TowerDefenseCommand>(&config);
        let sim_tick = SimTick(11);
        let result = authoritative_command_tick(&net_config, &sim_tick, None);
        assert_eq!(result, 11);
    }

    #[test]
    fn camera_spring_converges_without_overshoot() {
        let mut state = IsoCameraState::new(Vec3::new(40.0, 40.0, 200.0), 0);
        state.target = Vec3::new(0.0, 0.0, 200.0);
        for _ in 0..180 {
            state.integrate(1.0 / 60.0, false);
        }
        let translation = state.camera_translation();
        let delta = Vec2::new(translation.x, translation.y);
        assert!(delta.length() < 2.0);
    }

    #[test]
    fn camera_spring_boosts_idle_motion_when_stalled() {
        let mut state = IsoCameraState::new(Vec3::new(0.0, 0.0, 200.0), 0);
        let before = state.camera_translation().y;
        state.integrate(0.016, true);
        let after = state.camera_translation().y;
        assert_ne!(before, after);
    }
}

pub(crate) fn update_hover_visual(
    windows: Query<&Window, With<PrimaryWindow>>,
    camera_q: Query<(&Camera, &GlobalTransform)>,
    road: Res<Road>,
    selection: Res<BuildSelection>,
    economy: Res<FieldEconomy>,
    towers: Query<&Position, With<Tower>>,
    mut ghost_query: Query<(
        &mut Transform,
        &mut Handle<ColorMaterial>,
        &mut Visibility,
        &HoverGhost,
    )>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    mut color_cache: ResMut<IsoColorCache>,
) {
    let (mut transform, mut material_handle, mut visibility, hover) =
        match ghost_query.get_single_mut() {
            Ok(components) => components,
            Err(_) => return,
        };

    let window = match windows.get_single() {
        Ok(window) => window,
        Err(_) => return,
    };

    let Some(cursor_pos) = window.cursor_position() else {
        *visibility = Visibility::Hidden;
        return;
    };

    let (camera, camera_transform) = match camera_q.get_single() {
        Ok(tuple) => tuple,
        Err(_) => return,
    };

    let Some(world_pos) = camera.viewport_to_world_2d(camera_transform, cursor_pos) else {
        *visibility = Visibility::Hidden;
        return;
    };
    let snapped = snap_to_grid(world_pos);

    if !is_inside_bounds(snapped) {
        *visibility = Visibility::Hidden;
        return;
    }

    let target = SimVec2::from_i32(snapped.0, snapped.1);
    let iso = iso_from_sim(target);
    transform.translation = iso.extend(5.0);
    transform.rotation = hover.base_rotation;
    *visibility = Visibility::Visible;

    let blueprint = selection.current.blueprint();
    let base_spec = blueprint.level(0);
    let srgb = base_spec.sprite_color.to_srgba();
    let preview_color = Color::srgba(srgb.red, srgb.green, srgb.blue, 0.4);

    let occupied = towers.iter().any(|pos| pos.0 == target) || !road.is_build_tile(snapped);
    let mut scale = hover.base_scale;
    if occupied || economy.credits < base_spec.cost {
        *material_handle = hover.invalid_material.clone();
    } else {
        let handle = color_cache.material_handle(&mut materials, preview_color);
        *material_handle = handle;
        scale.x *= 1.08;
        scale.y *= 1.08;
    }
    transform.scale = scale;
}

pub(crate) fn spawn_muzzle_flashes(
    mut commands: Commands,
    mut events: EventReader<MuzzleFlashEvent>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    mut cache: ResMut<IsoColorCache>,
) {
    for event in events.read() {
        let iso = iso_from_sim(event.position);
        let handle = cache.material_handle(&mut materials, event.color);
        commands.spawn((
            SpriteBundle {
                sprite: Sprite {
                    color: Color::srgba(1.0, 0.95, 0.85, 0.9),
                    custom_size: Some(Vec2::new(TILE_PIXELS * 0.32, TILE_PIXELS * 0.16)),
                    ..default()
                },
                transform: Transform::from_xyz(iso.x, iso.y, 6.0),
                ..default()
            },
            handle,
            MuzzleFlash {
                life: 0.18,
                max_life: 0.18,
            },
        ));
    }
}

pub(crate) fn spawn_build_rejection_flashes(
    mut commands: Commands,
    mut events: EventReader<BuildRejectedEvent>,
) {
    for event in events.read() {
        let iso = iso_from_sim(event.position);
        commands.spawn((
            SpriteBundle {
                sprite: Sprite {
                    color: Color::srgba(1.0, 0.2, 0.2, 0.8),
                    custom_size: Some(Vec2::splat(TILE_PIXELS * 0.6)),
                    ..default()
                },
                transform: Transform::from_xyz(iso.x, iso.y, 6.5),
                ..default()
            },
            BuildRejectionFlash {
                life: 0.35,
                max_life: 0.35,
            },
        ));
    }
}

pub(crate) fn tick_build_rejection_flashes(
    mut commands: Commands,
    time: Res<Time>,
    mut query: Query<(
        Entity,
        &mut BuildRejectionFlash,
        &mut Sprite,
        &mut Transform,
    )>,
) {
    let dt = time.delta_seconds();
    for (entity, mut flash, mut sprite, mut transform) in &mut query {
        flash.life -= dt;
        let ratio = (flash.life / flash.max_life).clamp(0.0, 1.0);
        transform.scale = Vec3::splat(1.0 + (1.0 - ratio) * 0.5);
        let base = sprite.color.to_srgba();
        sprite.color = Color::srgba(base.red, base.green, base.blue, ratio * base.alpha);
        if flash.life <= 0.0 {
            commands.entity(entity).despawn_recursive();
        }
    }
}

pub(crate) fn tick_muzzle_flashes(
    mut commands: Commands,
    time: Res<Time>,
    mut query: Query<(Entity, &mut MuzzleFlash, &mut Sprite, &mut Transform)>,
) {
    let dt = time.delta_seconds();
    for (entity, mut flash, mut sprite, mut transform) in &mut query {
        flash.life -= dt;
        let ratio = (flash.life / flash.max_life).clamp(0.0, 1.0);
        transform.scale = Vec3::splat(1.0 + (1.0 - ratio) * 0.35);
        let base = sprite.color.to_srgba();
        sprite.color = Color::srgba(base.red, base.green, base.blue, ratio * base.alpha);
        if flash.life <= 0.0 {
            commands.entity(entity).despawn_recursive();
        }
    }
}

pub(crate) fn update_camera_pan(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    road: Res<Road>,
    flyover: Option<Res<IntroFlyover>>,
    mut camera_state: ResMut<IsoCameraState>,
) {
    if flyover.as_ref().map_or(false, |f| f.active) {
        return;
    }
    let mut direction = Vec2::ZERO;
    if keys.pressed(KeyCode::KeyW) || keys.pressed(KeyCode::ArrowUp) {
        direction.y += 1.0;
    }
    if keys.pressed(KeyCode::KeyS) || keys.pressed(KeyCode::ArrowDown) {
        direction.y -= 1.0;
    }
    if keys.pressed(KeyCode::KeyA) || keys.pressed(KeyCode::ArrowLeft) {
        direction.x -= 1.0;
    }
    if keys.pressed(KeyCode::KeyD) || keys.pressed(KeyCode::ArrowRight) {
        direction.x += 1.0;
    }

    if direction == Vec2::ZERO {
        return;
    }

    let delta = direction.normalize_or_zero() * CAMERA_PAN_SPEED * time.delta_seconds();
    camera_state.target.x =
        (camera_state.target.x + delta.x).clamp(road.world_min.x, road.world_max.x);
    camera_state.target.y =
        (camera_state.target.y + delta.y).clamp(road.world_min.y, road.world_max.y);
}

pub(crate) fn handle_camera_lane_focus(
    keys: Res<ButtonInput<KeyCode>>,
    road: Res<Road>,
    flyover: Option<Res<IntroFlyover>>,
    mut camera_state: ResMut<IsoCameraState>,
) {
    if flyover.as_ref().map_or(false, |f| f.active) {
        return;
    }

    let focus_keys = [KeyCode::F1, KeyCode::F2, KeyCode::F3];
    for (idx, key) in focus_keys.iter().enumerate() {
        if keys.just_pressed(*key) {
            if let Some(target) = road.lane_focus_points.get(idx) {
                camera_state.target.x = target.x.clamp(road.world_min.x, road.world_max.x);
                camera_state.target.y = target.y.clamp(road.world_min.y, road.world_max.y);
            }
            return;
        }
    }

    if keys.just_pressed(KeyCode::Space) {
        camera_state.target.x = road.iso_center.x.clamp(road.world_min.x, road.world_max.x);
        camera_state.target.y = road.iso_center.y.clamp(road.world_min.y, road.world_max.y);
    }
}

pub(crate) fn update_camera_zoom(
    mut scroll_events: EventReader<MouseWheel>,
    flyover: Option<Res<IntroFlyover>>,
    mut camera_state: ResMut<IsoCameraState>,
) {
    if flyover.as_ref().map_or(false, |f| f.active) {
        return;
    }
    let mut zoom_delta = 0;
    for event in scroll_events.read() {
        zoom_delta += event.y.signum() as i32;
    }
    if zoom_delta == 0 {
        return;
    }
    if zoom_delta > 0 && camera_state.zoom_index > 0 {
        camera_state.zoom_index -= 1;
    } else if zoom_delta < 0 && camera_state.zoom_index + 1 < CAMERA_ZOOM_LEVELS.len() {
        camera_state.zoom_index += 1;
    }
}

pub(crate) fn integrate_camera_motion(
    time: Res<Time>,
    stall_state: Option<Res<RenderStallState>>,
    mut camera_state: ResMut<IsoCameraState>,
) {
    let dt = time.delta_seconds();
    if dt <= 0.0 {
        return;
    }
    let stalled = stall_state
        .as_ref()
        .map(|s| s.is_stalled())
        .unwrap_or(false);
    camera_state.integrate(dt, stalled);
}

pub(crate) fn apply_camera_state(
    camera_state: Res<IsoCameraState>,
    mut camera_query: Query<(&mut Transform, &mut OrthographicProjection), With<IsometricCamera>>,
) {
    if let Ok((mut transform, mut projection)) = camera_query.get_single_mut() {
        transform.translation = camera_state.camera_translation();
        let desired_scale = camera_state.current_zoom();
        if (projection.scale - desired_scale).abs() > f32::EPSILON {
            projection.scale = desired_scale;
        }
    }
}

pub(crate) fn update_selection_marker(
    selection: Res<TowerSelection>,
    towers: Query<(&Position, Option<&RenderProxy>), With<Tower>>,
    mut marker_query: Query<(&SelectionMarker, &mut Transform, &mut Visibility)>,
    window: Query<&Window, With<PrimaryWindow>>,
    camera_q: Query<(&Camera, &GlobalTransform), With<IsometricCamera>>,
    timeline: Option<Res<RenderTimeline>>,
) {
    let Ok((marker, mut transform, mut visibility)) = marker_query.get_single_mut() else {
        return;
    };

    if let Some(entity) = selection.selected {
        if let Ok((position, proxy)) = towers.get(entity) {
            let world_pos = timeline
                .as_ref()
                .and_then(|timeline| {
                    proxy.and_then(|proxy| {
                        timeline
                            .sample_transform(proxy.net_id, &TransformPolicy::default())
                            .map(|(sample, _)| sample.pos)
                    })
                })
                .unwrap_or_else(|| {
                    let iso = iso_from_sim(position.0);
                    Vec3::new(iso.x, iso.y, 0.0)
                });
            transform.translation = Vec3::new(world_pos.x, world_pos.y, 4.5);
            transform.scale = marker.active_scale;
            transform.rotation = marker.base_rotation;
            *visibility = Visibility::Visible;
        } else {
            *visibility = Visibility::Hidden;
        }
    } else {
        let Ok(window) = window.get_single() else {
            *visibility = Visibility::Hidden;
            return;
        };
        let Ok((camera, camera_transform)) = camera_q.get_single() else {
            *visibility = Visibility::Hidden;
            return;
        };
        let Some(cursor) = window.cursor_position() else {
            *visibility = Visibility::Hidden;
            return;
        };
        let Some(world_pos) = camera.viewport_to_world_2d(camera_transform, cursor) else {
            *visibility = Visibility::Hidden;
            return;
        };
        let snapped = snap_to_grid(world_pos);
        if !is_inside_bounds(snapped) {
            *visibility = Visibility::Hidden;
            return;
        }
        let iso = iso_from_sim(SimVec2::from_i32(snapped.0, snapped.1));
        transform.translation = iso.extend(4.5);
        transform.scale = marker.base_scale;
        transform.rotation = marker.base_rotation;
        *visibility = Visibility::Visible;
    }

    if matches!(*visibility, Visibility::Hidden) {
        transform.scale = marker.base_scale;
        transform.rotation = marker.base_rotation;
    }
}

#[allow(dead_code)]
pub(crate) fn sync_transforms(
    mut query: Query<(&Position, &mut Transform, Option<&mut SpatialPosition>)>,
) {
    for (position, mut transform, spatial) in &mut query {
        let iso = iso_from_sim(position.0);
        transform.translation.x = iso.x;
        transform.translation.y = iso.y;
        if let Some(mut spatial) = spatial {
            spatial.center = position.0;
        }
    }
}

pub(crate) fn update_health_bar_visuals(
    time: Res<Time>,
    mut health_bars: Query<(&Parent, &mut HealthBarRoot, &Children)>,
    mut fills: Query<(&mut Transform, &mut Sprite), With<HealthBarFill>>,
    scalar_channels: Query<&RenderScalarChannels>,
    health_query: Query<&Health>,
) {
    let dt = time.delta_seconds();
    for (parent, mut root, children) in &mut health_bars {
        let fraction = scalar_channels
            .get(parent.get())
            .ok()
            .and_then(|channels| {
                channels
                    .entries
                    .iter()
                    .find(|entry| entry.name == "health")
                    .map(|entry| entry.value)
            })
            .or_else(|| {
                health_query
                    .get(parent.get())
                    .ok()
                    .map(|health| (health.hp.max(0) as f32) / (root.max_hp.max(1) as f32))
            })
            .unwrap_or(1.0);

        let target = fraction.clamp(0.0, 1.0);
        let alpha = (dt * 10.0).clamp(0.0, 1.0);
        root.smoothed_fraction = root.smoothed_fraction + (target - root.smoothed_fraction) * alpha;

        let clamped = root.smoothed_fraction;
        let offset = root.max_width * (clamped - 1.0) * 0.5;
        for &child in children {
            if let Ok((mut transform, mut sprite)) = fills.get_mut(child) {
                transform.scale.x = clamped;
                transform.translation.x = offset;
                if let Some(size) = sprite.custom_size.as_mut() {
                    size.x = root.max_width;
                } else {
                    sprite.custom_size = Some(Vec2::new(root.max_width, 5.0));
                }
                sprite.color = status_color(clamped);
            }
        }
    }
}

fn capture_lane_snapshot<'a>(
    lane_count: usize,
    creeps: impl Iterator<Item = (&'a Creep, &'a Health)>,
) -> LaneSnapshot {
    let mut counts = vec![0u32; lane_count];
    let mut integrity = vec![0.0f32; lane_count];
    let mut alive = 0u32;
    for (creep, health) in creeps {
        if !health.is_alive() || creep.leaked {
            continue;
        }
        alive += 1;
        if lane_count > 0 {
            let idx = creep.lane.min(lane_count - 1);
            counts[idx] += 1;
            let hp_ratio = (health.hp.max(0) as f32) / (creep.max_hp.max(1) as f32);
            integrity[idx] += hp_ratio;
        }
    }
    for (idx, count) in counts.iter().enumerate() {
        if *count > 0 {
            integrity[idx] /= *count as f32;
        }
    }
    LaneSnapshot {
        counts,
        integrity,
        alive,
    }
}

pub(crate) fn publish_resource_summary(
    mirror: Res<TowerSummaryMirror>,
    mut summary: ResMut<ResourceSummary>,
) {
    summary.set_header("Command Uplink");
    summary.set_lines(mirror.lines.clone());
}

pub(crate) fn configure_minimap(
    mut commands: Commands,
    existing: Option<Res<MinimapConfig>>,
    road: Res<Road>,
) {
    if existing.is_some() {
        return;
    }

    let mut config = MinimapConfig::default();
    config.world_min = road.world_min;
    config.world_max = road.world_max;
    config.tile_size = TILE_PIXELS;
    config.map_width = (MAX_X + 1) as u32;
    config.map_height = (MAX_Y * 2 + 1) as u32;
    config.perspective = None;
    config.size = Vec2::new(240.0, 200.0);

    commands.insert_resource(config);
}

pub(crate) fn ensure_lane_pressure_overlay(
    mut commands: Commands,
    minimap_root: Option<Res<MinimapRoot>>,
    state: Option<ResMut<LaneOverlayWidgetState>>,
) {
    let Some(mut state) = state else {
        return;
    };
    if state.attached {
        return;
    }
    let container = match state.container {
        Some(entity) => entity,
        None => return,
    };
    let Some(root) = minimap_root else {
        return;
    };
    commands.entity(root.0).add_child(container);
    state.attached = true;
}

pub(crate) fn update_lane_pressure_overlay(
    road: Res<Road>,
    creeps: Query<(&Creep, &Health)>,
    mut label_query: Query<(&LanePressureLabel, &mut Text)>,
    mut fill_query: Query<(&LanePressureFill, &mut Style, &mut BackgroundColor)>,
) {
    if road.lanes.is_empty() {
        for (_, mut text) in &mut label_query {
            text.sections[0].value = "Lane – offline".to_string();
        }
        for (_, mut style, mut color) in &mut fill_query {
            style.width = Val::Percent(4.0);
            color.0 = status_color(1.0);
        }
        return;
    }

    let snapshot = capture_lane_snapshot(road.lanes.len(), creeps.iter());
    let max_count = snapshot.counts.iter().copied().max().unwrap_or(0).max(1);

    for (LanePressureLabel { lane }, mut text) in &mut label_query {
        let lane_index = *lane;
        if lane_index >= snapshot.counts.len() {
            continue;
        }
        let count = snapshot.counts[lane_index];
        let integrity = snapshot.integrity[lane_index];
        let integrity_percent = (integrity * 100.0).round().clamp(0.0, 100.0) as i32;
        let lane_letter = (b'A' + lane_index as u8) as char;
        if count == 0 {
            text.sections[0].value = format!("Lane {lane_letter} – clear");
        } else {
            text.sections[0].value = format!(
                "Lane {lane_letter} – {:>2} creeps • {:>3}%",
                count, integrity_percent
            );
        }
    }

    for (LanePressureFill { lane }, mut style, mut color) in &mut fill_query {
        let lane_index = *lane;
        if lane_index >= snapshot.counts.len() {
            continue;
        }
        let count = snapshot.counts[lane_index];
        let width_ratio = (count as f32 / max_count as f32).clamp(0.0, 1.0);
        let min_width = if count == 0 { 4.0 } else { 8.0 };
        let width_percent = (width_ratio * 100.0).max(min_width);
        style.width = Val::Percent(width_percent.min(100.0));
        color.0 = status_color(snapshot.integrity[lane_index]);
    }
}

pub(crate) fn update_lane_minimap_markers(
    road: Res<Road>,
    creeps: Query<(&Creep, &Health)>,
    mut markers: Query<(&LaneMinimapMarker, &mut MinimapTracked)>,
) {
    if road.lanes.is_empty() {
        for (info, mut tracked) in &mut markers {
            tracked.size = info.base_size;
            tracked.color = info.base_color;
        }
        return;
    }

    let snapshot = capture_lane_snapshot(road.lanes.len(), creeps.iter());
    if snapshot.counts.is_empty() {
        for (info, mut tracked) in &mut markers {
            tracked.size = info.base_size;
            tracked.color = info.base_color;
        }
        return;
    }

    let max_count = snapshot.counts.iter().copied().max().unwrap_or(0).max(1);
    for (info, mut tracked) in &mut markers {
        if info.lane >= snapshot.counts.len() {
            continue;
        }
        let count = snapshot.counts[info.lane];
        let intensity = (count as f32 / max_count as f32).clamp(0.0, 1.0);
        let integrity = snapshot.integrity[info.lane];
        let size_scale = 0.85 + intensity * 0.75;
        tracked.size = info.base_size * size_scale.clamp(0.75, 1.75);
        let tint = status_color(integrity);
        tracked.color = blend_colors(info.base_color, tint, intensity * 0.85);
    }
}

fn status_color(ratio: f32) -> Color {
    if ratio < 0.25 {
        Color::srgba(0.95, 0.2, 0.2, 0.85)
    } else if ratio < 0.6 {
        Color::srgba(0.95, 0.68, 0.25, 0.85)
    } else {
        Color::srgba(0.2, 0.85, 0.45, 0.85)
    }
}

fn blend_colors(base: Color, overlay: Color, weight: f32) -> Color {
    let base = base.to_srgba();
    let overlay = overlay.to_srgba();
    let t = weight.clamp(0.0, 1.0);
    Color::srgba(
        base.red * (1.0 - t) + overlay.red * t,
        base.green * (1.0 - t) + overlay.green * t,
        base.blue * (1.0 - t) + overlay.blue * t,
        base.alpha * (1.0 - t) + overlay.alpha * t,
    )
}
