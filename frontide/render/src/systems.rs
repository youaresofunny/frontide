use bevy_app::prelude::*;
use bevy_app::{MainScheduleOrder, Update};
use bevy_ecs::prelude::*;
use bevy_time::Time;
use bevy_transform::components::Transform;
use bevy_utils::tracing::info;

use frontide_sim_bridge::snapshot::SnapshotData;

use crate::components::{
    InterpConfig, RenderAnimState, RenderProxy, RenderScalarChannels, RenderSettings,
    RenderTransform, ScalarChannel, ScalarPolicy,
};
use crate::timeline::{RenderDelayState, RenderStallState, RenderTimeline, SnapshotInbox};
use crate::types::FrameSnapshot;
use crate::{RenderHeadState, RenderSchedule};

/// Helper to push a snapshot into the render inbox.
pub fn enqueue_snapshot(world: &mut World, snapshot: FrameSnapshot) {
    if let Some(mut inbox) = world.get_resource_mut::<SnapshotInbox>() {
        inbox.push(snapshot);
    }
}

/// Helper to push a snapshot emitted via `frontide_sim_bridge` into the render inbox.
pub fn enqueue_sim_snapshot<F>(world: &mut World, snapshot: &SnapshotData, mut decode: F)
where
    F: FnMut(&[u8], u32) -> Option<FrameSnapshot>,
{
    if let Some(mut inbox) = world.get_resource_mut::<SnapshotInbox>() {
        let mut bytes = Vec::new();
        for chunk in &snapshot.chunks {
            bytes.extend_from_slice(chunk);
        }
        if let Some(frame) = decode(&bytes, snapshot.base_tick) {
            inbox.push(frame);
        }
    }
}

/// Frontide Render Layer plugin.
pub struct FrontideRenderPlugin {
    settings: RenderSettings,
}

impl Default for FrontideRenderPlugin {
    fn default() -> Self {
        Self {
            settings: RenderSettings::default(),
        }
    }
}

impl FrontideRenderPlugin {
    pub fn with_settings(settings: RenderSettings) -> Self {
        Self { settings }
    }
}

impl Plugin for FrontideRenderPlugin {
    fn build(&self, app: &mut App) {
        app.init_schedule(RenderSchedule);
        {
            let mut order = app.world_mut().resource_mut::<MainScheduleOrder>();
            order.insert_after(Update, RenderSchedule);
        }

        app.insert_resource(self.settings.clone())
            .init_resource::<SnapshotInbox>()
            .insert_resource(RenderTimeline::new(self.settings.clone()))
            .insert_resource(RenderDelayState::new(
                self.settings.delay_ms,
                self.settings.min_delay_ms,
                self.settings.max_delay_ms,
            ))
            .init_resource::<RenderStallState>()
            .init_resource::<RenderHeadState>()
            .init_resource::<RenderDebugSettings>()
            .add_systems(
                RenderSchedule,
                (
                    ingest_snapshots_system,
                    adjust_render_delay_system,
                    advance_render_time_system,
                    clamp_render_head_system,
                    update_render_stall_system,
                    reconcile_entities_system,
                    apply_render_transforms_system,
                    apply_render_scalars_system,
                    apply_render_anim_system,
                    update_render_head_state,
                )
                    .chain(),
            )
            .add_systems(RenderSchedule, render_debug_metrics_system);
    }
}

fn ingest_snapshots_system(
    time: Option<Res<Time>>,
    mut inbox: ResMut<SnapshotInbox>,
    mut timeline: ResMut<RenderTimeline>,
    mut delay_state: ResMut<RenderDelayState>,
) {
    let now_secs = time.as_ref().map(|t| t.elapsed_seconds_f64());
    for snapshot in inbox.drain() {
        let arrival_secs = now_secs.unwrap_or(snapshot.time.secs);
        delay_state.record_arrival(arrival_secs);
        timeline.push_snapshot(snapshot);
    }
}

fn adjust_render_delay_system(
    time: Option<Res<Time>>,
    mut settings: ResMut<RenderSettings>,
    mut timeline: ResMut<RenderTimeline>,
    mut delay_state: ResMut<RenderDelayState>,
) {
    delay_state.ensure_baseline(settings.delay_ms);
    delay_state.set_clamps(settings.min_delay_ms, settings.max_delay_ms);
    let delta = time.map(|t| t.delta_seconds()).unwrap_or(0.0);
    if delta <= 0.0 {
        return;
    }
    if let Some(next_delay) = delay_state.step_towards_target(delta) {
        if settings.delay_ms != next_delay {
            settings.delay_ms = next_delay;
            timeline.update_settings(settings.clone());
        }
    }
}

fn advance_render_time_system(time: Option<Res<Time>>, mut timeline: ResMut<RenderTimeline>) {
    if let Some(delta) = time.map(|t| t.delta_seconds()) {
        timeline.advance_render_time(delta);
    }
}

fn clamp_render_head_system(mut timeline: ResMut<RenderTimeline>) {
    let Some(apply_head) = timeline.latest_tick() else {
        return;
    };
    if apply_head == 0 {
        return;
    }
    timeline.clamp_render_cursor_to_tick(apply_head.saturating_sub(1));
}

fn update_render_stall_system(
    time: Option<Res<Time>>,
    settings: Res<RenderSettings>,
    delay_state: Res<RenderDelayState>,
    mut stall_state: ResMut<RenderStallState>,
) {
    let Some(now) = time.map(|t| t.elapsed_seconds_f64()) else {
        return;
    };
    let last_arrival = delay_state.last_arrival_wall_secs();
    let threshold_secs = settings.hard_resync_gap_ms as f64 * 0.001;
    stall_state.update(last_arrival, now, threshold_secs);
}

fn reconcile_entities_system(
    timeline: Res<RenderTimeline>,
    mut query: Query<(
        &RenderProxy,
        Option<&mut RenderScalarChannels>,
        Option<&mut RenderAnimState>,
    )>,
) {
    for (proxy, scalars, anim_state) in &mut query {
        if timeline.contains_entity(proxy.net_id) {
            continue;
        }
        if let Some(mut channels) = scalars {
            for entry in channels.entries.iter_mut() {
                entry.value = 0.0;
            }
        }
        if let Some(mut anim) = anim_state {
            anim.clip = None;
            anim.normalized_time = 0.0;
        }
    }
}

fn apply_render_transforms_system(
    timeline: Res<RenderTimeline>,
    mut query: Query<(&RenderProxy, Option<&InterpConfig>, &mut Transform), With<RenderTransform>>,
) {
    for (proxy, config, mut transform) in &mut query {
        let policy = config.map(|cfg| cfg.transform).unwrap_or_default();
        if let Some((sample, _mode)) = timeline.sample_transform(proxy.net_id, &policy) {
            transform.translation = sample.pos;
            transform.rotation = sample.rot;
            // scale is left untouched to allow art-driven scaling
        }
    }
}

fn scalar_policy_for(config: Option<&InterpConfig>, channel: &ScalarChannel) -> ScalarPolicy {
    channel
        .policy
        .or_else(|| config.map(|cfg| cfg.scalar_policy(channel.name)))
        .unwrap_or_else(ScalarPolicy::default)
}

fn apply_render_scalars_system(
    timeline: Res<RenderTimeline>,
    mut query: Query<(
        &RenderProxy,
        Option<&InterpConfig>,
        &mut RenderScalarChannels,
    )>,
) {
    for (proxy, config, mut channels) in &mut query {
        for entry in channels.entries.iter_mut() {
            let policy = scalar_policy_for(config, entry);
            if let Some((value, _mode)) = timeline.sample_scalar(proxy.net_id, entry.name, policy) {
                entry.value = value;
            }
        }
    }
}

fn apply_render_anim_system(
    timeline: Res<RenderTimeline>,
    time: Option<Res<Time>>,
    mut query: Query<(&RenderProxy, Option<&InterpConfig>, &mut RenderAnimState)>,
) {
    let dt = time.map(|t| t.delta_seconds()).unwrap_or(0.0);
    for (proxy, config, mut anim_state) in &mut query {
        let policy = config.map(|cfg| cfg.anim).unwrap_or_default();
        if let Some((sample, _mode)) = timeline.sample_anim(proxy.net_id) {
            if anim_state.clip == Some(sample.clip) {
                anim_state.normalized_time = sample.normalized_time;
            } else {
                anim_state.blend_from = anim_state.clip;
                anim_state.blend_weight = 1.0;
                anim_state.blend_timer = 0.0;
                anim_state.blend_duration = (policy.crossfade_ms as f32).max(16.0) / 1000.0;
                anim_state.clip = Some(sample.clip);
                anim_state.normalized_time = sample.normalized_time;
            }
        } else if let Some(current_clip) = anim_state.clip {
            // No fresh sample—advance idle animation locally so VFX keep moving.
            let idle_rate = 0.5_f32;
            anim_state.normalized_time = (anim_state.normalized_time + idle_rate * dt).fract();
            anim_state.clip = Some(current_clip);
        }

        if anim_state.blend_from.is_some() && anim_state.blend_duration > 0.0 {
            anim_state.blend_timer = (anim_state.blend_timer + dt).min(anim_state.blend_duration);
            let t = (anim_state.blend_timer / anim_state.blend_duration)
                .max(0.0)
                .min(1.0);
            anim_state.blend_weight = 1.0 - t;
            if anim_state.blend_weight <= 0.0 {
                anim_state.blend_from = None;
            }
        } else {
            anim_state.blend_weight = 0.0;
            anim_state.blend_from = None;
        }
    }
}

/// Debug configuration for render metrics logging.
#[derive(Resource, Clone, Debug)]
pub struct RenderDebugSettings {
    /// Emit metrics every `log_frequency` frames when true.
    pub log_metrics: bool,
    /// Number of frames between log entries.
    pub log_frequency: u32,
    /// When true, the debug overlay (if compiled) is displayed.
    #[cfg(feature = "debug_overlay")]
    pub show_overlay: bool,
}

impl Default for RenderDebugSettings {
    fn default() -> Self {
        Self {
            log_metrics: false,
            log_frequency: 120,
            #[cfg(feature = "debug_overlay")]
            show_overlay: false,
        }
    }
}

fn render_debug_metrics_system(
    settings: Res<RenderDebugSettings>,
    timeline: Res<RenderTimeline>,
    delay_state: Res<RenderDelayState>,
    mut frame_counter: Local<u32>,
) {
    if !settings.log_metrics {
        *frame_counter = 0;
        return;
    }

    let frequency = settings.log_frequency.max(1);
    *frame_counter += 1;
    if *frame_counter < frequency {
        return;
    }

    *frame_counter = 0;
    let metrics = timeline.metrics();
    let delay_metrics = delay_state.metrics();
    info!(
        latest_tick = metrics.latest_tick,
        latest_secs = metrics.latest_time_secs,
        render_secs = metrics.render_time_secs,
        buffer_span = metrics.buffer_span_secs,
        history_secs = metrics.history_budget_secs,
        buffer_fill_ratio = metrics.buffer_fill_ratio,
        frame_count = metrics.frame_count,
        delay_ms = metrics.delay_ms,
        target_delay_ms = delay_metrics.target_delay_ms,
        jitter_ms = delay_metrics.jitter_ms,
        actual_delay_secs = metrics.actual_delay_secs,
        desired_delay_secs = metrics.desired_delay_secs,
        catchup_speed = metrics.catchup_speed,
        max_extrapolation_ms = metrics.max_extrapolation_ms,
        head_lag_ticks = metrics.head_lag_ticks,
        catchup_frames = metrics.catchup_active_frames,
        catchup_time_secs = metrics.catchup_accumulated_secs,
        delay_adjustments = delay_metrics.adjustment_count,
        last_adjustment_ms = delay_metrics.last_adjustment_ms,
        "render timeline metrics"
    );
}

fn update_render_head_state(mut state: ResMut<RenderHeadState>, timeline: Res<RenderTimeline>) {
    if let Some(apply) = timeline.latest_tick() {
        state.apply_head = apply;
    }
    if let Some(render) = timeline.render_head_tick() {
        state.render_head = render;
    }
}
