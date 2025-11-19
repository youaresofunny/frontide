use bevy_app::App;
use bevy_ecs::component::Component;
use blake3;
use frontide_core::{
    register_snapshot_component, rng::RngSeed, SimId, SimIdAllocator, SimIdComponent, SimTick,
};
use frontide_net_proto::{CapabilityFlags, ChecksumKind, FogPolicy, PROTOCOL_VERSION};
use frontide_net_runtime::{ConnectCfg, HandshakeCfg, SessionId};
use frontide_net_server::runtime::{
    AuthorityConfig, AuthorityHandshakeConfig, AuthoritySessionConfig,
};
use frontide_net_tools::chaos::{
    apply_client_start_ticks, make_authority_sessions, make_client_configs, ChaosConfig,
    ChaosInstrumentation,
};
use frontide_replay_tools::{bisect_replay, open, verify_replays, ReplayHandle};
use frontide_snapshot::{load_snapshot, take_snapshot, SnapshotMetadata, SnapshotPlugin};
use hex_literal::hex;
use serde::{Deserialize, Serialize};
use std::fs;
use tempfile::NamedTempFile;

#[derive(Component, Serialize, Deserialize)]
struct Counter {
    value: u32,
}

#[test]
fn golden_snapshot_reload() {
    const INITIAL_TICKS: u32 = 12;
    const EXTRA_TICKS: u32 = 8;
    const EXPECTED_COUNTER: u32 = 20;

    let mut app = App::new();
    app.add_plugins(SnapshotPlugin);
    register_snapshot_component::<Counter>(&mut app);
    app.world_mut().insert_resource(SimTick(0));
    app.world_mut().insert_resource(RngSeed(1));
    app.world_mut().insert_resource(SimIdAllocator::default());
    app.world_mut().insert_resource(SnapshotMetadata::default());
    app.world_mut()
        .spawn((SimIdComponent(SimId(1)), Counter { value: 0 }));

    advance_counters(app.world_mut(), INITIAL_TICKS);
    let (_meta, bytes) = take_snapshot(app.world_mut()).expect("snapshot");
    let initial_hash = blake3::hash(&bytes);

    let mut resumed = App::new();
    resumed.add_plugins(SnapshotPlugin);
    register_snapshot_component::<Counter>(&mut resumed);
    resumed
        .world_mut()
        .insert_resource(SimIdAllocator::default());
    resumed.world_mut().insert_resource(SimTick(0));
    resumed.world_mut().insert_resource(RngSeed(0));
    resumed
        .world_mut()
        .insert_resource(SnapshotMetadata::default());
    {
        let entity = resumed.world_mut().spawn(Counter { value: 0 }).id();
        resumed.world_mut().despawn(entity);
    }
    load_snapshot(resumed.world_mut(), &bytes).expect("reload snapshot");
    advance_counters(resumed.world_mut(), EXTRA_TICKS);

    let counter_value = {
        let world = resumed.world_mut();
        let mut query = world.query::<&Counter>();
        query.iter(&world).next().unwrap().value
    };
    assert_eq!(counter_value, EXPECTED_COUNTER);

    let (_meta2, resume_bytes) = take_snapshot(resumed.world_mut()).expect("snapshot");
    let resume_hash = blake3::hash(&resume_bytes);

    assert_eq!(initial_hash.as_bytes(), &SNAPSHOT_RELOAD_INITIAL_HASH);
    assert_eq!(resume_hash.as_bytes(), &SNAPSHOT_RELOAD_FINAL_HASH);
}

#[test]
fn golden_nsnm_checksum() {
    let mut chaos_cfg = ChaosConfig::default();
    chaos_cfg.ticks = 90;
    chaos_cfg.clients = 3;
    chaos_cfg.loss_percent = 0;
    chaos_cfg.jitter_ms = 0;
    chaos_cfg.reorder_percent = 0;
    let client_count = chaos_cfg.clients;
    apply_client_start_ticks(&mut chaos_cfg, client_count);

    let mut base_connect = base_connect_cfg();
    base_connect.handshake.snapshot_interval = 15;
    let connect_cfgs = make_client_configs(&base_connect, chaos_cfg.clients);

    let mut authority_cfg = base_authority_cfg(make_authority_sessions(
        chaos_cfg.clients,
        base_connect.session_id.0,
    ));
    authority_cfg.handshake.snapshot_interval = 15;
    authority_cfg.state_hash_interval = 15;

    let stats = frontide_net_tools::chaos::run(
        chaos_cfg.clone(),
        connect_cfgs,
        authority_cfg,
        ChaosInstrumentation::default(),
    )
    .expect("chaos harness executes");
    assert_eq!(stats.client_progress.len(), chaos_cfg.clients);
    assert_eq!(stats.state_hashes.len(), chaos_cfg.clients);
    assert!(
        stats.state_hashes.iter().all(|hashes| !hashes.is_empty()),
        "each client must report state hashes"
    );
}

#[test]
fn golden_replay_diff_detects_tick() {
    let handle_a = build_replay_handle(&[(1, &[1u8][..]), (2, &[2u8][..]), (3, &[3u8][..])]);
    let mutated_commands = vec![(1, vec![1u8]), (2, vec![9u8]), (3, vec![3u8])];
    let handle_b = build_replay_handle_from_vec(mutated_commands.clone());

    let diff = verify_replays(&handle_a, &handle_b).expect("diff detected");
    assert_eq!(diff.tick.unwrap().0, 2);

    let mutated_for_runner = mutated_commands.clone();
    let outcome = bisect_replay(&handle_a, SimTick(0), SimTick(3), move |target| {
        let cap = target.0 as u32;
        let filtered: Vec<(u32, Vec<u8>)> = mutated_for_runner
            .iter()
            .filter(|(tick, _)| *tick <= cap)
            .map(|(tick, payload)| (*tick, payload.clone()))
            .collect();
        Ok(build_replay_handle_from_vec(filtered))
    })
    .expect("bisect executes");
    assert!(outcome.last_diff.is_some());
}

const SNAPSHOT_RELOAD_INITIAL_HASH: [u8; 32] =
    hex!("e6b9a3664e6fa0c731decbda1cadb65ca070bbb902125adcff3682ecb167f0cd");
const SNAPSHOT_RELOAD_FINAL_HASH: [u8; 32] =
    hex!("933475ed6392a9f94f7412f94e017317054d8f90ab920868ed8691f4e7e92dbc");

fn advance_counters(world: &mut bevy_ecs::world::World, ticks: u32) {
    for _ in 0..ticks {
        {
            let mut sim_tick = world.resource_mut::<SimTick>();
            sim_tick.0 += 1;
        }
        let mut query = world.query::<&mut Counter>();
        for mut counter in query.iter_mut(world) {
            counter.value += 1;
        }
    }
}

fn build_replay_handle(commands: &[(u32, &[u8])]) -> ReplayHandle {
    let temp = NamedTempFile::new().expect("temp file");
    let bytes = build_replay_bytes_from_slice(commands);
    fs::write(temp.path(), &bytes).expect("write replay");
    let handle = open(temp.path()).expect("open replay");
    temp.close().ok();
    handle
}

fn build_replay_bytes_from_slice(commands: &[(u32, &[u8])]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"FRREP\0\0\0");
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&1u64.to_le_bytes());
    bytes.extend_from_slice(&30u32.to_le_bytes());
    bytes.extend_from_slice(&0xAAAAu32.to_le_bytes());
    bytes.extend_from_slice(&0xBBBBu32.to_le_bytes());
    bytes.extend_from_slice(&0xCCCCu32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&(commands.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&[0u8; 32]);

    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&0xDEADBEEFu32.to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(b"Test");

    for (tick, payload) in commands {
        bytes.extend_from_slice(&tick.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&10u16.to_le_bytes());
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
    }

    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes
}

fn build_replay_handle_from_vec(commands: Vec<(u32, Vec<u8>)>) -> ReplayHandle {
    let temp = NamedTempFile::new().expect("temp file");
    let borrowed: Vec<(u32, &[u8])> = commands
        .iter()
        .map(|(tick, payload)| (*tick, payload.as_slice()))
        .collect();
    let bytes = build_replay_bytes_from_slice(&borrowed);
    fs::write(temp.path(), &bytes).expect("write replay");
    let handle = open(temp.path()).expect("open replay");
    temp.close().ok();
    handle
}

fn base_connect_cfg() -> ConnectCfg {
    let mut handshake = HandshakeCfg::default();
    handshake.max_window = 16;
    handshake.grace_ticks = 0;
    handshake.input_lead = 1;
    handshake.client_tag = "golden-chaos-client".to_string();
    ConnectCfg {
        session_id: SessionId(100),
        start_tick: 0,
        input_lead: 1,
        max_window: 16,
        max_credit: 8,
        handshake,
    }
}

fn base_authority_cfg(sessions: Vec<AuthoritySessionConfig>) -> AuthorityConfig {
    let state_hash_interval = 15u16;
    let handshake = AuthorityHandshakeConfig {
        protocol_version: PROTOCOL_VERSION,
        sim_tick_rate: 20,
        command_schema_crc: 0,
        checksum_kind: ChecksumKind::Xxh3,
        fog_policy: FogPolicy::FullVisibility,
        capabilities: CapabilityFlags::NONE,
        input_lead: 1,
        snapshot_interval: 0,
        state_hash_interval,
        authority_nonce: 1,
    };
    AuthorityConfig {
        start_tick: 0,
        grace_ticks: 0,
        max_window: 16,
        max_credit: 8,
        sessions,
        handshake,
        state_hash_interval: state_hash_interval as u32,
    }
}
