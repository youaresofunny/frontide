use bevy_app::App;
use bevy_transform::components::{GlobalTransform, Transform};
use bincode::Options;
use frontide_render::{
    enqueue_sim_snapshot, enqueue_snapshot, FrameSnapshot, FrontideRenderPlugin, NetEntityId,
    RenderScalarChannels, RenderSettings, RenderTimeline, RenderTransform, ScalarChannel,
    SnapshotTime, TransformSample, UnitSnapshot,
};
use frontide_sim_bridge::snapshot::SnapshotData;

fn make_snapshot(tick: u32, x: f32, health: f32) -> FrameSnapshot {
    let mut unit = UnitSnapshot::default();
    unit.transform = Some(TransformSample::new(
        bevy_math::Vec3::new(x, 0.0, 0.0),
        bevy_math::Quat::IDENTITY,
        bevy_math::Vec3::ZERO,
    ));
    unit.scalars.push(("health", health));
    let mut frame = FrameSnapshot::new(SnapshotTime {
        tick: tick as u64,
        secs: tick as f64 * 0.05,
    });
    frame.units.insert(NetEntityId(42), unit);
    frame
}

fn encode_snapshot(frame: &FrameSnapshot) -> Vec<u8> {
    use std::io::Cursor;
    let mut bytes = Vec::new();
    let mut cursor = Cursor::new(&mut bytes);
    let options = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .allow_trailing_bytes();

    let secs = frame.time.secs as f32;
    options
        .serialize_into(&mut cursor, &secs)
        .expect("encode time");
    let count = frame.units.len() as u32;
    options
        .serialize_into(&mut cursor, &count)
        .expect("encode unit count");
    let mut entries: Vec<_> = frame.units.iter().collect();
    entries.sort_by_key(|(net_id, _)| net_id.0);

    for (net_id, unit) in entries {
        options
            .serialize_into(&mut cursor, &net_id.0)
            .expect("encode net id");
        let has_transform = unit.transform.is_some();
        options
            .serialize_into(&mut cursor, &has_transform)
            .expect("encode transform flag");
        if let Some(transform) = &unit.transform {
            options
                .serialize_into(&mut cursor, &transform.pos.x)
                .expect("encode pos x");
            options
                .serialize_into(&mut cursor, &transform.pos.y)
                .expect("encode pos y");
            options
                .serialize_into(&mut cursor, &transform.pos.z)
                .expect("encode pos z");
            options
                .serialize_into(&mut cursor, &transform.rot.x)
                .expect("encode rot x");
            options
                .serialize_into(&mut cursor, &transform.rot.y)
                .expect("encode rot y");
            options
                .serialize_into(&mut cursor, &transform.rot.z)
                .expect("encode rot z");
            options
                .serialize_into(&mut cursor, &transform.rot.w)
                .expect("encode rot w");
            options
                .serialize_into(&mut cursor, &transform.vel.x)
                .expect("encode vel x");
            options
                .serialize_into(&mut cursor, &transform.vel.y)
                .expect("encode vel y");
            options
                .serialize_into(&mut cursor, &transform.vel.z)
                .expect("encode vel z");
        }
        let scalar_count = unit.scalars.len() as u16;
        options
            .serialize_into(&mut cursor, &scalar_count)
            .expect("encode scalar count");
        for (name, value) in &unit.scalars {
            options
                .serialize_into(&mut cursor, name)
                .expect("encode scalar name");
            options
                .serialize_into(&mut cursor, value)
                .expect("encode scalar value");
        }
        let flag_count = unit.flags.len() as u16;
        options
            .serialize_into(&mut cursor, &flag_count)
            .expect("encode flag count");
        for (name, value) in &unit.flags {
            options
                .serialize_into(&mut cursor, name)
                .expect("encode flag name");
            options
                .serialize_into(&mut cursor, value)
                .expect("encode flag value");
        }
    }
    bytes
}

fn decode_snapshot(bytes: &[u8], tick: u32) -> Option<FrameSnapshot> {
    use std::io::Cursor;
    let mut cursor = Cursor::new(bytes);
    let options = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .allow_trailing_bytes();

    let secs: f32 = options.deserialize_from(&mut cursor).ok()?;
    let count: u32 = options.deserialize_from(&mut cursor).ok()?;

    let mut frame = FrameSnapshot::new(SnapshotTime {
        tick: tick as u64,
        secs: secs as f64,
    });
    for _ in 0..count {
        let net_id: u64 = options.deserialize_from(&mut cursor).ok()?;
        let has_transform: bool = options.deserialize_from(&mut cursor).ok()?;
        let mut unit = UnitSnapshot::default();
        if has_transform {
            let pos_x: f32 = options.deserialize_from(&mut cursor).ok()?;
            let pos_y: f32 = options.deserialize_from(&mut cursor).ok()?;
            let pos_z: f32 = options.deserialize_from(&mut cursor).ok()?;
            let rot_x: f32 = options.deserialize_from(&mut cursor).ok()?;
            let rot_y: f32 = options.deserialize_from(&mut cursor).ok()?;
            let rot_z: f32 = options.deserialize_from(&mut cursor).ok()?;
            let rot_w: f32 = options.deserialize_from(&mut cursor).ok()?;
            let vel_x: f32 = options.deserialize_from(&mut cursor).ok()?;
            let vel_y: f32 = options.deserialize_from(&mut cursor).ok()?;
            let vel_z: f32 = options.deserialize_from(&mut cursor).ok()?;
            unit.transform = Some(TransformSample::new(
                bevy_math::Vec3::new(pos_x, pos_y, pos_z),
                bevy_math::Quat::from_xyzw(rot_x, rot_y, rot_z, rot_w),
                bevy_math::Vec3::new(vel_x, vel_y, vel_z),
            ));
        }
        let scalar_count: u16 = options.deserialize_from(&mut cursor).ok()?;
        for _ in 0..scalar_count {
            let name: String = options.deserialize_from(&mut cursor).ok()?;
            let value: f32 = options.deserialize_from(&mut cursor).ok()?;
            if name == "health" {
                unit.scalars.push(("health", value));
            }
        }
        let flag_count: u16 = options.deserialize_from(&mut cursor).ok()?;
        for _ in 0..flag_count {
            let name: String = options.deserialize_from(&mut cursor).ok()?;
            let value: bool = options.deserialize_from(&mut cursor).ok()?;
            if name == "boss" {
                unit.flags.push(("boss", value));
            }
        }
        frame.units.insert(NetEntityId(net_id), unit);
    }
    Some(frame)
}

#[test]
fn timeline_samples_replayed_snapshots() {
    let mut app = App::new();
    app.insert_resource(RenderSettings::default());
    app.add_plugins(FrontideRenderPlugin::default());
    {
        let world = app.world_mut();
        let mut settings = world.resource_mut::<RenderSettings>();
        settings.delay_ms = 0;
        settings.max_extrapolation_ms = 0;
    }
    let settings_clone = app.world().resource::<RenderSettings>().clone();
    app.world_mut()
        .resource_mut::<RenderTimeline>()
        .update_settings(settings_clone);

    // Prepare an entity with render components.
    let entity = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            RenderTransform,
            RenderScalarChannels::default(),
        ))
        .id();
    app.world_mut()
        .entity_mut(entity)
        .insert((frontide_render::RenderProxy {
            net_id: NetEntityId(42),
        },));
    {
        let mut channels = app
            .world_mut()
            .get_mut::<RenderScalarChannels>(entity)
            .expect("scalar channels");
        channels.entries.push(ScalarChannel::new("health"));
    }

    // Inject snapshots via enqueue_snapshot.
    let snapshot0 = make_snapshot(1, 1.0, 0.5);
    enqueue_snapshot(app.world_mut(), snapshot0.clone());
    let snapshot1 = make_snapshot(2, 2.0, 0.25);
    enqueue_snapshot(app.world_mut(), snapshot1.clone());

    // Run systems once to ingest and apply.
    app.update();
    app.world_mut()
        .resource_mut::<RenderTimeline>()
        .advance_render_time(1.0);
    app.update();

    // Verify transform interpolation worked.
    {
        let transform = app
            .world()
            .get::<bevy_transform::components::Transform>(entity)
            .expect("transform exists");
        assert!(
            transform.translation.x >= 0.5 && transform.translation.x <= 2.0,
            "transform interpolated outside expected range"
        );
    }
    {
        let channels = app
            .world()
            .get::<RenderScalarChannels>(entity)
            .expect("scalar channels exist");
        let health = channels
            .entries
            .iter()
            .find(|entry| entry.name == "health")
            .map(|entry| entry.value)
            .expect("health channel present");
        assert!(health <= 0.5 && health >= 0.25);
    }

    // Now push a snapshot via enqueue_sim_snapshot (chunked payload).
    let encoded = encode_snapshot(&snapshot1);
    let snapshot_data = SnapshotData {
        base_tick: snapshot1.time.tick as u32,
        chunks: vec![encoded],
    };
    enqueue_sim_snapshot(app.world_mut(), &snapshot_data, decode_snapshot);

    // Run again and ensure timeline ingested the chunked snapshot.
    app.update();
    let timeline = app.world().resource::<RenderTimeline>();
    assert!(timeline.latest_tick().unwrap_or(0) >= 2);
}
