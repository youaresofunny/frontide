use bevy_math::{Quat, Vec3};
use frontide_render::{
    flags, FrameSnapshot, InterpMode, NetEntityId, RenderDelayState, RenderSettings,
    RenderTimeline, SnapshotTime, TransformPolicy, TransformSample, UnitSnapshot,
};

fn snapshot_with_entity(
    tick: u32,
    secs: f64,
    pos_x: f32,
    flags: &[(&'static str, bool)],
) -> FrameSnapshot {
    let mut unit = UnitSnapshot::default();
    unit.transform = Some(TransformSample::new(
        Vec3::new(pos_x, 0.0, 0.0),
        Quat::IDENTITY,
        Vec3::new(2.0, 0.0, 0.0),
    ));
    for &(name, value) in flags {
        unit.flags.push((name, value));
    }
    let mut frame = FrameSnapshot::new(SnapshotTime {
        tick: tick as u64,
        secs,
    });
    frame.units.insert(NetEntityId(1), unit);
    frame
}

fn empty_snapshot(tick: u32, secs: f64) -> FrameSnapshot {
    FrameSnapshot::new(SnapshotTime {
        tick: tick as u64,
        secs,
    })
}

#[test]
fn interpolation_remains_bounded_under_jitter() {
    let mut settings = RenderSettings::default();
    settings.delay_ms = 40;
    let mut timeline = RenderTimeline::new(settings);
    for i in 0..20 {
        let jitter = if i % 2 == 0 { 0.0 } else { 0.01 };
        timeline.push_snapshot(snapshot_with_entity(
            i,
            (i as f64 * 0.05) + jitter,
            i as f32 * 4.0,
            &[(flags::MOVING, true)],
        ));
    }
    let mut last_pos = None;
    for _ in 0..120 {
        timeline.advance_render_time(1.0 / 60.0);
        if let Some((sample, _)) =
            timeline.sample_transform(NetEntityId(1), &TransformPolicy::default())
        {
            if let Some(prev) = last_pos {
                let delta = sample.pos.distance(prev);
                assert!(delta < 6.0, "interpolated jump exceeded bounds: {delta}");
            }
            last_pos = Some(sample.pos);
        }
    }
}

#[test]
fn delay_controller_grows_under_jitter() {
    let mut delay = RenderDelayState::new(120, 60, 200);
    delay.record_arrival(0.0);
    delay.record_arrival(0.05);
    delay.record_arrival(0.095);
    delay.record_arrival(0.22);
    let metrics = delay.metrics();
    assert!(metrics.target_delay_ms > 120);
    delay.step_towards_target(0.5);
    let metrics = delay.metrics();
    assert!(metrics.adjustment_count > 0);
}

#[test]
fn catchup_telemetry_counts_frames() {
    let mut settings = RenderSettings::default();
    settings.delay_ms = 40;
    settings.catchup_threshold_ms = 10;
    settings.catchup_max_speed = 1.6;
    let mut timeline = RenderTimeline::new(settings);
    for i in 0..4 {
        timeline.push_snapshot(snapshot_with_entity(
            i,
            i as f64 * 0.05,
            i as f32 * 3.0,
            &[(flags::MOVING, true)],
        ));
    }
    timeline.advance_render_time(0.016);
    for i in 4..10 {
        timeline.push_snapshot(snapshot_with_entity(
            i,
            i as f64 * 0.05,
            i as f32 * 3.0,
            &[(flags::MOVING, true)],
        ));
    }
    timeline.advance_render_time(0.05);
    let metrics = timeline.metrics();
    assert!(metrics.catchup_active_frames > 0);
    assert!(metrics.catchup_accumulated_secs > 0.0);
}

#[test]
fn extrapolation_respects_blocking_flags() {
    let mut settings = RenderSettings::default();
    settings.delay_ms = 0;
    settings.max_extrapolation_ms = 200;
    let mut timeline = RenderTimeline::new(settings.clone());
    timeline.push_snapshot(snapshot_with_entity(0, 0.0, 0.0, &[(flags::MOVING, true)]));
    timeline.push_snapshot(empty_snapshot(1, 0.05));
    timeline.push_snapshot(empty_snapshot(2, 0.1));
    timeline.advance_render_time(0.1);
    let (_, mode) = timeline
        .sample_transform(NetEntityId(1), &TransformPolicy::default())
        .expect("sample");
    assert!(matches!(mode, InterpMode::Extrapolated { .. }));

    let mut blocked = RenderTimeline::new(settings);
    blocked.push_snapshot(snapshot_with_entity(
        0,
        0.0,
        0.0,
        &[(flags::MOVING, true), (flags::BLOCK_EXTRAPOLATION, true)],
    ));
    blocked.push_snapshot(empty_snapshot(1, 0.05));
    blocked.push_snapshot(empty_snapshot(2, 0.1));
    blocked.advance_render_time(0.1);
    let (_, mode) = blocked
        .sample_transform(NetEntityId(1), &TransformPolicy::default())
        .expect("sample");
    assert!(matches!(mode, InterpMode::Hold));
}

#[test]
fn gaps_hold_render_cursor_until_future_arrives() {
    let mut settings = RenderSettings::default();
    settings.delay_ms = 0;
    settings.max_extrapolation_ms = 20;
    let mut timeline = RenderTimeline::new(settings.clone());
    timeline.push_snapshot(snapshot_with_entity(0, 0.0, 0.0, &[(flags::MOVING, true)]));
    // Advance well beyond the extrapolation budget so we should hold position.
    for _ in 0..10 {
        timeline.advance_render_time(0.01);
    }
    let (_, mode) = timeline
        .sample_transform(NetEntityId(1), &TransformPolicy::default())
        .expect("sample");
    assert!(matches!(mode, InterpMode::Hold));

    // Once a future snapshot arrives the cursor should resume interpolation.
    timeline.push_snapshot(snapshot_with_entity(1, 0.05, 1.0, &[(flags::MOVING, true)]));
    timeline.advance_render_time(0.05);
    let (_, mode) = timeline
        .sample_transform(NetEntityId(1), &TransformPolicy::default())
        .expect("sample");
    assert!(!matches!(mode, InterpMode::Hold));
}

#[test]
fn teleport_detection_snaps_large_deltas() {
    let mut settings = RenderSettings::default();
    settings.delay_ms = 0;
    let mut timeline = RenderTimeline::new(settings);
    timeline.push_snapshot(snapshot_with_entity(0, 0.0, 0.0, &[]));
    timeline.push_snapshot(snapshot_with_entity(1, 0.05, 20.0, &[]));
    timeline.advance_render_time(0.02);
    let (_, mode) = timeline
        .sample_transform(NetEntityId(1), &TransformPolicy::default())
        .expect("sample");
    assert!(matches!(mode, InterpMode::Snap));
}
