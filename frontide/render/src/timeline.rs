use std::collections::VecDeque;

use bevy_ecs::system::Resource;

use bevy_math::{FloatExt, Quat, Vec3};

use crate::components::{NetEntityId, RenderSettings, ScalarMode, ScalarPolicy, TransformPolicy};
use crate::flags;
use crate::types::{AnimSample, FrameSnapshot, SnapshotTime, TransformSample, UnitSnapshot};

/// Queued snapshots awaiting ingestion into the render timeline.
#[derive(Resource, Default)]
pub struct SnapshotInbox {
    queue: VecDeque<FrameSnapshot>,
}

impl SnapshotInbox {
    /// Enqueue a snapshot for ingestion.
    pub fn push(&mut self, snapshot: FrameSnapshot) {
        self.queue.push_back(snapshot);
    }

    /// Drain all queued snapshots.
    pub fn drain(&mut self) -> Vec<FrameSnapshot> {
        self.queue.drain(..).collect()
    }
}

/// Sampled window for interpolation.
pub struct SampleWindow<'a> {
    pub target_secs: f64,
    pub before: SamplePoint<'a>,
    pub after: Option<SamplePoint<'a>>,
}

/// Borrowed snapshot data at a specific time.
#[derive(Clone, Copy)]
pub struct SamplePoint<'a> {
    pub time: SnapshotTime,
    pub unit: &'a UnitSnapshot,
}

const IDEAL_INTERVAL_MS: f64 = 50.0;
const JITTER_EMA_ALPHA: f64 = 0.2;
const JITTER_FLOOR_MS: f64 = 5.0;
const DELAY_GAIN: f64 = 1.5;
const ADJUST_RATE_MS_PER_SEC: f32 = 60.0;

/// Tracks arrival jitter and adjusts the render delay target.
#[derive(Resource, Debug, Clone)]
pub struct RenderDelayState {
    enabled: bool,
    baseline_delay_ms: u32,
    min_delay_ms: u32,
    max_delay_ms: u32,
    current_delay_ms: u32,
    target_delay_ms: u32,
    interval_ema_ms: f64,
    jitter_ema_ms: f64,
    last_arrival_wall_secs: Option<f64>,
    adjust_accumulator_ms: f32,
    adjustment_count: u64,
    last_adjustment_ms: u32,
}

impl RenderDelayState {
    /// Constructs a controller seeded with the provided baseline delay.
    pub fn new(baseline_delay_ms: u32, min_delay_ms: u32, max_delay_ms: u32) -> Self {
        let mut state = Self {
            enabled: baseline_delay_ms > 0,
            baseline_delay_ms,
            min_delay_ms: if baseline_delay_ms == 0 {
                0
            } else {
                min_delay_ms
            },
            max_delay_ms: if baseline_delay_ms == 0 {
                0
            } else {
                max_delay_ms
            },
            current_delay_ms: baseline_delay_ms,
            target_delay_ms: baseline_delay_ms,
            interval_ema_ms: IDEAL_INTERVAL_MS,
            jitter_ema_ms: 0.0,
            last_arrival_wall_secs: None,
            adjust_accumulator_ms: 0.0,
            adjustment_count: 0,
            last_adjustment_ms: baseline_delay_ms,
        };
        state.clamp_targets();
        state
    }

    /// Enables or disables the controller, resetting the baseline delay.
    pub fn reconfigure(&mut self, baseline_delay_ms: u32) {
        self.baseline_delay_ms = baseline_delay_ms;
        self.enabled = baseline_delay_ms > 0;
        self.current_delay_ms = baseline_delay_ms;
        self.target_delay_ms = baseline_delay_ms;
        self.interval_ema_ms = IDEAL_INTERVAL_MS;
        self.jitter_ema_ms = 0.0;
        self.adjust_accumulator_ms = 0.0;
        self.last_arrival_wall_secs = None;
        self.adjustment_count = 0;
        self.last_adjustment_ms = baseline_delay_ms;
        self.clamp_targets();
    }

    /// Updates min/max clamps sourced from configuration.
    pub fn set_clamps(&mut self, min_delay_ms: u32, max_delay_ms: u32) {
        if self.enabled {
            self.min_delay_ms = min_delay_ms;
            self.max_delay_ms = max_delay_ms.max(min_delay_ms);
        } else {
            self.min_delay_ms = 0;
            self.max_delay_ms = 0;
        }
        self.clamp_targets();
    }

    /// Ensures the baseline matches the supplied delay value.
    pub fn ensure_baseline(&mut self, baseline_delay_ms: u32) {
        if self.baseline_delay_ms != baseline_delay_ms {
            self.reconfigure(baseline_delay_ms);
        }
    }

    /// Records an authoritative frame arrival for jitter tracking.
    pub fn record_arrival(&mut self, arrival_secs: f64) {
        if !self.enabled {
            self.last_arrival_wall_secs = Some(arrival_secs);
            return;
        }
        if let Some(prev) = self.last_arrival_wall_secs {
            let delta_ms = ((arrival_secs - prev) * 1000.0).max(0.0);
            self.interval_ema_ms = ema(self.interval_ema_ms, delta_ms, JITTER_EMA_ALPHA);
            let jitter = (delta_ms - IDEAL_INTERVAL_MS).abs();
            self.jitter_ema_ms = ema(self.jitter_ema_ms, jitter, JITTER_EMA_ALPHA);
            let jitter_bonus = (self.jitter_ema_ms - JITTER_FLOOR_MS).max(0.0) * DELAY_GAIN;
            let desired = self.baseline_delay_ms as f64 + jitter_bonus;
            self.target_delay_ms = desired.round() as u32;
            self.clamp_targets();
        }
        self.last_arrival_wall_secs = Some(arrival_secs);
    }

    /// Steps the current delay towards the jitter-informed target.
    pub fn step_towards_target(&mut self, delta_seconds: f32) -> Option<u32> {
        if !self.enabled {
            return None;
        }
        self.adjust_accumulator_ms += delta_seconds * ADJUST_RATE_MS_PER_SEC;
        if self.adjust_accumulator_ms < 1.0 {
            return None;
        }
        let step = self.adjust_accumulator_ms.floor() as u32;
        self.adjust_accumulator_ms -= step as f32;

        let prev = self.current_delay_ms;
        if self.current_delay_ms < self.target_delay_ms {
            self.current_delay_ms = (self.current_delay_ms + step).min(self.target_delay_ms);
        } else if self.current_delay_ms > self.target_delay_ms {
            self.current_delay_ms = self
                .current_delay_ms
                .saturating_sub(step)
                .max(self.target_delay_ms);
        }
        if prev != self.current_delay_ms {
            self.last_adjustment_ms = self.current_delay_ms;
            self.adjustment_count = self.adjustment_count.saturating_add(1);
            Some(self.current_delay_ms)
        } else {
            None
        }
    }

    /// Returns the current controller metrics.
    pub fn metrics(&self) -> RenderDelayMetrics {
        RenderDelayMetrics {
            enabled: self.enabled,
            current_delay_ms: self.current_delay_ms,
            target_delay_ms: self.target_delay_ms,
            jitter_ms: self.jitter_ema_ms as f32,
            interval_ms: self.interval_ema_ms as f32,
            adjustment_count: self.adjustment_count,
            last_adjustment_ms: self.last_adjustment_ms,
        }
    }

    /// Returns the wall-clock timestamp of the last ingested snapshot.
    pub fn last_arrival_wall_secs(&self) -> Option<f64> {
        self.last_arrival_wall_secs
    }

    fn clamp_targets(&mut self) {
        self.target_delay_ms = self
            .target_delay_ms
            .clamp(self.min_delay_ms, self.max_delay_ms);
        self.current_delay_ms = self
            .current_delay_ms
            .clamp(self.min_delay_ms, self.max_delay_ms);
    }
}

fn ema(prev: f64, sample: f64, alpha: f64) -> f64 {
    prev * (1.0 - alpha) + sample * alpha
}

/// Snapshot of the render delay controller.
#[derive(Clone, Copy, Debug, Default)]
pub struct RenderDelayMetrics {
    pub enabled: bool,
    pub current_delay_ms: u32,
    pub target_delay_ms: u32,
    pub jitter_ms: f32,
    pub interval_ms: f32,
    pub adjustment_count: u64,
    pub last_adjustment_ms: u32,
}

/// Tracks whether the render timeline has experienced prolonged gaps.
#[derive(Resource, Debug, Default)]
pub struct RenderStallState {
    stalled: bool,
    stall_started_secs: Option<f64>,
    last_arrival_secs: Option<f64>,
}

impl RenderStallState {
    /// Returns true when the client considers the stream stalled.
    pub fn is_stalled(&self) -> bool {
        self.stalled
    }

    /// Duration (seconds) the stall has persisted, if any.
    pub fn stall_duration_secs(&self, now_secs: f64) -> f32 {
        if self.stalled {
            if let Some(start) = self.stall_started_secs {
                return (now_secs - start).max(0.0) as f32;
            }
        }
        0.0
    }

    /// Timestamp (wall seconds) of the last ingested snapshot, if known.
    pub fn last_arrival_secs(&self) -> Option<f64> {
        self.last_arrival_secs
    }

    pub(crate) fn update(&mut self, last_arrival: Option<f64>, now_secs: f64, threshold_secs: f64) {
        if let Some(arrival) = last_arrival {
            self.last_arrival_secs = Some(arrival);
            if threshold_secs <= f64::EPSILON {
                self.stalled = false;
                self.stall_started_secs = None;
                return;
            }
            let stalled = now_secs - arrival >= threshold_secs;
            if stalled {
                if !self.stalled {
                    self.stall_started_secs = Some(now_secs);
                }
            } else {
                self.stall_started_secs = None;
            }
            self.stalled = stalled;
        }
    }
}

/// Render timeline that maintains a delay buffer of authoritative snapshots.
#[derive(Resource)]
pub struct RenderTimeline {
    settings: RenderSettings,
    frames: VecDeque<FrameSnapshot>,
    latest_secs: f64,
    render_cursor_secs: Option<f64>,
    catchup_speed: f32,
    catchup_active_frames: u64,
    catchup_accumulated_secs: f64,
}

impl RenderTimeline {
    /// Creates a timeline configured with the provided settings.
    pub fn new(settings: RenderSettings) -> Self {
        Self {
            settings,
            frames: VecDeque::new(),
            latest_secs: 0.0,
            render_cursor_secs: None,
            catchup_speed: 1.0,
            catchup_active_frames: 0,
            catchup_accumulated_secs: 0.0,
        }
    }

    /// Update runtime settings (and prune history if necessary).
    pub fn update_settings(&mut self, settings: RenderSettings) {
        self.settings = settings;
        self.prune_history();
        self.clamp_cursor();
    }

    /// Pushes a new authoritative snapshot into the timeline.
    pub fn push_snapshot(&mut self, snapshot: FrameSnapshot) {
        self.latest_secs = snapshot.time.secs;
        self.frames.push_back(snapshot);
        self.prune_history();
        if self.render_cursor_secs.is_none() {
            if let Some(target) = self.target_render_secs() {
                self.render_cursor_secs = Some(target);
            }
        }
    }

    /// Returns the latest authoritative tick observed.
    pub fn latest_tick(&self) -> Option<u64> {
        self.frames.back().map(|frame| frame.time.tick)
    }

    /// Computes the target render time (seconds since start) based on delay.
    pub fn render_time_secs(&self) -> Option<f64> {
        self.render_cursor_secs
    }

    fn target_render_secs(&self) -> Option<f64> {
        let latest = self.frames.back()?.time.secs;
        let desired_delay = self.settings.delay_ms as f64 * 0.001;
        let mut target = latest - desired_delay;
        let earliest = self.frames.front()?.time.secs;
        if target < earliest {
            target = earliest;
        }
        Some(target)
    }

    fn clamp_cursor(&mut self) {
        if let Some(cursor) = self.render_cursor_secs {
            let earliest = self
                .frames
                .front()
                .map(|frame| frame.time.secs)
                .unwrap_or(cursor);
            let mut clamped = cursor.max(earliest);
            if let Some(target) = self.target_render_secs() {
                if clamped > target {
                    clamped = target;
                }
            }
            self.render_cursor_secs = Some(clamped);
        } else if let Some(target) = self.target_render_secs() {
            self.render_cursor_secs = Some(target);
        }
    }

    /// Advances the render cursor toward the delayed target time.
    pub fn advance_render_time(&mut self, delta_seconds: f32) {
        if delta_seconds <= 0.0 {
            return;
        }
        let delta = delta_seconds as f64;
        let Some(target) = self.target_render_secs() else {
            return;
        };
        let latest_secs = self
            .frames
            .back()
            .map(|frame| frame.time.secs)
            .unwrap_or(target);
        let mut cursor = self.render_cursor_secs.unwrap_or(target);
        let desired_delay = self.settings.delay_ms as f64 * 0.001;
        let actual_delay = (latest_secs - cursor).max(0.0);
        let threshold_secs = self.settings.catchup_threshold_ms as f64 * 0.001;
        let mut speed = 1.0f64;
        if threshold_secs > 0.0 && actual_delay - desired_delay > threshold_secs {
            let excess = actual_delay - desired_delay;
            let ratio = (excess / threshold_secs).clamp(0.0, 1.0);
            let extra = (self.settings.catchup_max_speed - 1.0) as f64 * ratio;
            speed += extra;
        }
        self.catchup_speed = speed as f32;
        if speed > 1.0 {
            self.catchup_active_frames = self.catchup_active_frames.saturating_add(1);
            self.catchup_accumulated_secs += delta;
        }

        let remaining = (target - cursor).abs();
        if remaining <= f64::EPSILON {
            self.render_cursor_secs = Some(target);
            return;
        }
        let step = (delta * speed).min(remaining);
        let direction = if target >= cursor { 1.0 } else { -1.0 };
        cursor += direction * step;
        let earliest = self
            .frames
            .front()
            .map(|frame| frame.time.secs)
            .unwrap_or(cursor);
        if cursor < earliest {
            cursor = earliest;
        }
        self.render_cursor_secs = Some(cursor);
    }

    /// Returns current buffer/timing metrics for diagnostics.
    pub fn metrics(&self) -> RenderTimelineMetrics {
        let latest_secs = self
            .frames
            .back()
            .map(|frame| frame.time.secs)
            .unwrap_or(0.0);
        let latest_tick = self.frames.back().map(|frame| frame.time.tick).unwrap_or(0);
        let render_tick = self.render_head_tick().unwrap_or(latest_tick);
        let head_lag_ticks = latest_tick.saturating_sub(render_tick);
        let earliest_secs = self
            .frames
            .front()
            .map(|frame| frame.time.secs)
            .unwrap_or(latest_secs);
        let span_secs = (latest_secs - earliest_secs).max(0.0);
        let history_secs = self.history_secs();
        let fill_ratio = if history_secs <= f64::EPSILON {
            0.0
        } else {
            (span_secs / history_secs).clamp(0.0, 1.0)
        };
        let render_time_secs = self.render_time_secs().unwrap_or(latest_secs);
        let actual_delay_secs = (latest_secs - render_time_secs).max(0.0);
        let desired_delay_secs = self.settings.delay_ms as f64 * 0.001;

        RenderTimelineMetrics {
            latest_tick,
            latest_time_secs: latest_secs,
            render_time_secs,
            buffer_span_secs: span_secs,
            history_budget_secs: history_secs,
            buffer_fill_ratio: fill_ratio,
            frame_count: self.frames.len() as u32,
            delay_ms: self.settings.delay_ms,
            max_extrapolation_ms: self.settings.max_extrapolation_ms,
            actual_delay_secs,
            desired_delay_secs,
            catchup_speed: self.catchup_speed,
            head_lag_ticks,
            catchup_active_frames: self.catchup_active_frames,
            catchup_accumulated_secs: self.catchup_accumulated_secs,
        }
    }

    /// Returns the tick corresponding to the current render cursor if known.
    pub fn render_head_tick(&self) -> Option<u64> {
        let render_secs = self.render_cursor_secs?;
        self.frames
            .iter()
            .rev()
            .find(|frame| frame.time.secs <= render_secs)
            .map(|frame| frame.time.tick)
            .or_else(|| self.frames.front().map(|frame| frame.time.tick))
    }

    /// Ensures the render cursor never moves past the specified tick.
    pub fn clamp_render_cursor_to_tick(&mut self, max_tick: u64) {
        let Some(render_secs) = self.render_cursor_secs else {
            return;
        };
        let Some(limit_secs) = self.tick_secs_at_or_before(max_tick) else {
            return;
        };
        if render_secs > limit_secs {
            self.render_cursor_secs = Some(limit_secs);
        }
    }

    fn tick_secs_at_or_before(&self, tick: u64) -> Option<f64> {
        self.frames
            .iter()
            .rev()
            .find(|frame| frame.time.tick <= tick)
            .map(|frame| frame.time.secs)
    }

    fn max_extrap_secs(&self) -> f64 {
        self.settings.max_extrapolation_ms as f64 * 0.001
    }

    fn history_secs(&self) -> f64 {
        self.settings.history_ms as f64 * 0.001
    }

    fn prune_history(&mut self) {
        if let Some(latest) = self.frames.back() {
            let cutoff = latest.time.secs - self.history_secs();
            while let Some(front) = self.frames.front() {
                if front.time.secs < cutoff && self.frames.len() > 2 {
                    self.frames.pop_front();
                } else {
                    break;
                }
            }
        }
        self.clamp_cursor();
    }

    /// Looks up the samples required to render the specified entity at the current render time.
    pub fn sample_window(&self, entity: NetEntityId) -> Option<SampleWindow<'_>> {
        let target_secs = self.render_time_secs()?;
        let mut before: Option<SamplePoint> = None;

        for frame in &self.frames {
            if let Some(unit) = frame.units.get(&entity) {
                let point = SamplePoint {
                    time: frame.time,
                    unit,
                };
                if frame.time.secs >= target_secs {
                    let before_point = before.unwrap_or(point);
                    let after_point = if frame.time.secs == before_point.time.secs {
                        None
                    } else {
                        Some(point)
                    };
                    return Some(SampleWindow {
                        target_secs,
                        before: before_point,
                        after: after_point,
                    });
                }
                before = Some(point);
            }
        }

        before.map(|before| SampleWindow {
            target_secs,
            before,
            after: None,
        })
    }

    /// Computes a transform sample for the provided entity, using the supplied policy.
    pub fn sample_transform(
        &self,
        entity: NetEntityId,
        policy: &TransformPolicy,
    ) -> Option<(TransformSample, InterpMode)> {
        let window = self.sample_window(entity)?;
        let TransformPolicyData { transform, mode } =
            compute_transform(window, policy, self.max_extrap_secs());
        transform.map(|t| (t, mode.unwrap_or(InterpMode::Hold)))
    }

    /// Samples a scalar channel for the provided entity.
    pub fn sample_scalar(
        &self,
        entity: NetEntityId,
        channel: &'static str,
        policy: ScalarPolicy,
    ) -> Option<(f32, InterpMode)> {
        let window = self.sample_window(entity)?;
        compute_scalar(window, channel, policy, self.max_extrap_secs())
    }

    /// Samples the animation state for the provided entity.
    pub fn sample_anim(&self, entity: NetEntityId) -> Option<(AnimSample, InterpMode)> {
        let window = self.sample_window(entity)?;
        compute_anim(window, self.max_extrap_secs())
    }

    /// Returns true if any snapshot in the buffer still references the entity.
    pub fn contains_entity(&self, entity: NetEntityId) -> bool {
        self.frames
            .iter()
            .rev()
            .any(|frame| frame.units.contains_key(&entity))
    }
}

fn compute_transform(
    window: SampleWindow<'_>,
    policy: &TransformPolicy,
    max_extrap_secs: f64,
) -> TransformPolicyData {
    let before_sample = window.before.unit.transform.clone();
    let after_point = window.after.as_ref();
    let after_sample = after_point.and_then(|point| point.unit.transform.clone());

    if before_sample.is_none() {
        return TransformPolicyData {
            transform: None,
            mode: None,
        };
    }
    let mut result = before_sample.unwrap();

    if let (Some(after), Some(after_point)) = (after_sample.clone(), after_point) {
        let t0 = window.before.time.secs;
        let t1 = after_point.time.secs;
        let denom = (t1 - t0).max(f64::EPSILON);
        let alpha_f64 = ((window.target_secs - t0) / denom).clamp(0.0, 1.0);
        let alpha = alpha_f64 as f32;

        // Snap detection to avoid smoothing large teleports.
        if result.pos.distance(after.pos) > policy.position_snap_distance
            || quaternion_angle(result.rot, after.rot) > policy.rotation_snap_radians
        {
            return TransformPolicyData {
                transform: Some(after),
                mode: Some(InterpMode::Snap),
            };
        }

        let interpolated = hermite_blend(
            result.pos,
            result.vel,
            after.pos,
            after.vel,
            alpha,
            denom as f32,
        );
        result.pos = interpolated;
        result.rot = result.rot.slerp(after.rot, alpha);

        return TransformPolicyData {
            transform: Some(result),
            mode: Some(InterpMode::Interpolated { alpha }),
        };
    }

    // Extrapolate from last known sample.
    let dt = window.target_secs - window.before.time.secs;
    if dt <= 0.0 {
        return TransformPolicyData {
            transform: Some(result),
            mode: Some(InterpMode::Hold),
        };
    }

    if dt > max_extrap_secs || !may_extrapolate(window.before.unit) {
        return TransformPolicyData {
            transform: Some(result),
            mode: Some(InterpMode::Hold),
        };
    }

    if result.vel != Vec3::ZERO {
        let dtf = dt as f32;
        result.pos += result.vel * dtf;
    }
    TransformPolicyData {
        transform: Some(result),
        mode: Some(InterpMode::Extrapolated { seconds: dt as f32 }),
    }
}

fn has_flag(unit: &UnitSnapshot, name: &'static str) -> bool {
    unit.flags
        .iter()
        .any(|(flag, value)| *flag == name && *value)
}

fn may_extrapolate(unit: &UnitSnapshot) -> bool {
    has_flag(unit, flags::MOVING)
        && !has_flag(unit, flags::BLOCK_EXTRAPOLATION)
        && !has_flag(unit, flags::ATTACKING)
        && !has_flag(unit, flags::FOW_EDGE)
}

fn hermite_blend(
    start: Vec3,
    start_vel: Vec3,
    end: Vec3,
    end_vel: Vec3,
    alpha: f32,
    duration: f32,
) -> Vec3 {
    if duration <= f32::EPSILON {
        return start.lerp(end, alpha);
    }
    if start_vel.length_squared() <= f32::EPSILON && end_vel.length_squared() <= f32::EPSILON {
        return start.lerp(end, alpha);
    }
    let s = alpha.clamp(0.0, 1.0);
    let s2 = s * s;
    let s3 = s2 * s;
    let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
    let h10 = s3 - 2.0 * s2 + s;
    let h01 = -2.0 * s3 + 3.0 * s2;
    let h11 = s3 - s2;
    let tangent0 = start_vel * duration;
    let tangent1 = end_vel * duration;
    start * h00 + tangent0 * h10 + end * h01 + tangent1 * h11
}

struct TransformPolicyData {
    transform: Option<TransformSample>,
    mode: Option<InterpMode>,
}

/// Runtime diagnostics describing the render buffer.
#[derive(Clone, Debug, Default)]
pub struct RenderTimelineMetrics {
    pub latest_tick: u64,
    pub latest_time_secs: f64,
    pub render_time_secs: f64,
    pub buffer_span_secs: f64,
    pub history_budget_secs: f64,
    pub buffer_fill_ratio: f64,
    pub frame_count: u32,
    pub delay_ms: u32,
    pub max_extrapolation_ms: u32,
    pub actual_delay_secs: f64,
    pub desired_delay_secs: f64,
    pub catchup_speed: f32,
    pub head_lag_ticks: u64,
    pub catchup_active_frames: u64,
    pub catchup_accumulated_secs: f64,
}

fn compute_scalar(
    window: SampleWindow<'_>,
    channel: &'static str,
    policy: ScalarPolicy,
    max_extrap_secs: f64,
) -> Option<(f32, InterpMode)> {
    let before = extract_scalar(window.before.unit, channel);
    let after_point = window.after.as_ref();
    let after = after_point.and_then(|point| extract_scalar(point.unit, channel));

    let Some(mut value) = before.or(after) else {
        return None;
    };

    let mut mode = InterpMode::Hold;

    if let (Some(before_value), Some(after_value), Some(after_point)) = (before, after, after_point)
    {
        let t0 = window.before.time.secs;
        let t1 = after_point.time.secs;
        if t1 > t0 {
            let denom = (t1 - t0).max(f64::EPSILON);
            let alpha = ((window.target_secs - t0) / denom).clamp(0.0, 1.0) as f32;
            let blended = match policy.mode {
                ScalarMode::Step => before_value,
                ScalarMode::Linear => before_value.lerp(after_value, alpha),
                ScalarMode::Smooth => {
                    let smooth = alpha * alpha * (3.0 - 2.0 * alpha);
                    before_value.lerp(after_value, smooth)
                }
            };
            value = blended;
            mode = InterpMode::Interpolated { alpha };
        }
    } else if after.is_none() {
        // Extrapolation – hold last known value until delta exceeds max extrapolation window.
        let dt = window.target_secs - window.before.time.secs;
        if dt > max_extrap_secs {
            mode = InterpMode::Hold;
        } else {
            mode = InterpMode::Extrapolated { seconds: dt as f32 };
        }
    }

    if let Some((lo, hi)) = policy.clamp {
        value = value.clamp(lo, hi);
    }

    Some((value, mode))
}

fn compute_anim(
    window: SampleWindow<'_>,
    max_extrap_secs: f64,
) -> Option<(AnimSample, InterpMode)> {
    let before = window.before.unit.anim.clone();
    let after_point = window.after.as_ref();
    let after = after_point.and_then(|point| point.unit.anim.clone());

    if before.is_none() && after.is_none() {
        return None;
    }

    if let (Some(before_sample), Some(after_sample), Some(after_point)) =
        (before.clone(), after.clone(), after_point)
    {
        if before_sample.clip == after_sample.clip {
            let t0 = window.before.time.secs;
            let t1 = after_point.time.secs;
            let denom = (t1 - t0).max(f64::EPSILON);
            let alpha = ((window.target_secs - t0) / denom).clamp(0.0, 1.0) as f32;
            let blended = AnimSample {
                clip: before_sample.clip,
                normalized_time: before_sample
                    .normalized_time
                    .lerp(after_sample.normalized_time, alpha),
            };
            return Some((blended, InterpMode::Interpolated { alpha }));
        }
    }

    let has_after = after.is_some();
    if let Some(sample) = before.or(after) {
        let dt = window.target_secs - window.before.time.secs;
        if !has_after && dt > max_extrap_secs {
            return Some((sample, InterpMode::Hold));
        }
        return Some((sample, InterpMode::Hold));
    }

    None
}

fn extract_scalar(unit: &UnitSnapshot, channel: &'static str) -> Option<f32> {
    unit.scalars
        .iter()
        .find(|(name, _)| *name == channel)
        .map(|(_, value)| *value)
}

fn quaternion_angle(a: Quat, b: Quat) -> f32 {
    let dot = a.dot(b).abs().clamp(-1.0, 1.0);
    2.0 * dot.acos()
}

/// How a transform sample was produced.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InterpMode {
    Interpolated { alpha: f32 },
    Extrapolated { seconds: f32 },
    Hold,
    Snap,
}

#[cfg(test)]
mod tests {
    use super::RenderStallState;

    #[test]
    fn stall_state_transitions() {
        let mut state = RenderStallState::default();
        state.update(Some(0.0), 0.1, 0.25);
        assert!(!state.is_stalled());
        state.update(Some(0.0), 0.4, 0.25);
        assert!(state.is_stalled());
        let duration = state.stall_duration_secs(0.6);
        assert!(duration > 0.0);
        state.update(Some(0.5), 0.6, 0.25);
        assert!(!state.is_stalled());
        assert_eq!(state.stall_duration_secs(0.8), 0.0);
    }
}
