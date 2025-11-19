use std::io::Cursor;

use bevy::prelude::{Quat, Vec3};
use bincode::Options;
use frontide_render::{FrameSnapshot, NetEntityId, SnapshotTime, TransformSample, UnitSnapshot};

/// Encodes a frame snapshot into a compact binary payload for NSNM transport.
pub fn encode_frame(frame: &FrameSnapshot) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut cursor = Cursor::new(&mut bytes);
    let options = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .allow_trailing_bytes();

    let time_secs = frame.time.secs as f32;
    options
        .serialize_into(&mut cursor, &time_secs)
        .expect("encode snapshot time");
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

/// Decodes a snapshot payload emitted by the authority into a render snapshot.
pub fn decode_frame(bytes: &[u8], tick: u32) -> Option<FrameSnapshot> {
    let mut cursor = Cursor::new(bytes);
    let options = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .allow_trailing_bytes();

    let time_secs: f32 = options.deserialize_from(&mut cursor).ok()?;
    let unit_count: u32 = options.deserialize_from(&mut cursor).ok()?;

    let mut frame = FrameSnapshot::new(SnapshotTime {
        tick: tick as u64,
        secs: time_secs as f64,
    });

    for _ in 0..unit_count {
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
                Vec3::new(pos_x, pos_y, pos_z),
                Quat::from_xyzw(rot_x, rot_y, rot_z, rot_w),
                Vec3::new(vel_x, vel_y, vel_z),
            ));
        }

        let scalar_count: u16 = options.deserialize_from(&mut cursor).ok()?;
        for _ in 0..scalar_count {
            let name: String = options.deserialize_from(&mut cursor).ok()?;
            let value: f32 = options.deserialize_from(&mut cursor).ok()?;
            if let Some(key) = resolve_scalar_key(name.as_str()) {
                unit.scalars.push((key, value));
            }
        }

        let flag_count: u16 = options.deserialize_from(&mut cursor).ok()?;
        for _ in 0..flag_count {
            let name: String = options.deserialize_from(&mut cursor).ok()?;
            let value: bool = options.deserialize_from(&mut cursor).ok()?;
            if let Some(key) = resolve_flag_key(name.as_str()) {
                unit.flags.push((key, value));
            }
        }

        frame.units.insert(NetEntityId(net_id), unit);
    }

    Some(frame)
}

fn resolve_scalar_key(name: &str) -> Option<&'static str> {
    match name {
        "health" => Some("health"),
        "cooldown" => Some("cooldown"),
        _ => None,
    }
}

fn resolve_flag_key(name: &str) -> Option<&'static str> {
    match name {
        "boss" => Some("boss"),
        "moving" => Some("moving"),
        _ => None,
    }
}
