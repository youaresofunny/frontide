use std::{collections::BTreeMap, env, marker::PhantomData, net::SocketAddr, sync::Arc};

use bevy::{
    log::{debug, info, warn},
    prelude::*,
};
use frontide_core::{FixedCoreSet, FixedSimSchedule, SimTick};
use frontide_net_proto::{
    decode_command_payload, CapabilityFlags, FogPolicy, FrameCommand, SnapshotPacket,
};
use frontide_net_runtime::{
    transport::{
        ClientChannel, ClientEndpoint, TransportError as ClientTransportError, UdpClientChannel,
    },
    ConnectCfg, HandshakeCfg, RuntimeError, SessionId,
};
use frontide_orders::{CommandBuffer, CommandPayload, PlayerId, StampedCommand};
use frontide_replay::WorldHashEntry;
use frontide_sim_bridge::{BridgeError, FrameHandler, FrameReplayer};
use frontide_ui::AlertFeed;

/// Event emitted when a full snapshot payload has been reconstructed from the network stream.
#[derive(Event, Clone, Debug)]
pub struct NetSnapshotReady {
    pub base_tick: u32,
    pub payload: Vec<u8>,
}

/// Shared codec for encoding/decoding gameplay commands.
pub struct CommandCodec<Command>
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    encode: CommandEncodeFn<Command>,
    decode: CommandDecodeFn<Command>,
}

impl<Command> Clone for CommandCodec<Command>
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    fn clone(&self) -> Self {
        Self {
            encode: Arc::clone(&self.encode),
            decode: Arc::clone(&self.decode),
        }
    }
}

impl<Command> CommandCodec<Command>
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    pub fn new<E, D>(encode: E, decode: D) -> Self
    where
        E: Fn(&Command) -> Result<Vec<u8>, String> + Send + Sync + 'static,
        D: Fn(&[u8]) -> Result<Command, String> + Send + Sync + 'static,
    {
        Self {
            encode: Arc::new(encode),
            decode: Arc::new(decode),
        }
    }

    fn encode(&self, value: &Command) -> Result<Vec<u8>, String> {
        (self.encode)(value)
    }

    fn decode(&self, bytes: &[u8]) -> Result<Command, String> {
        (self.decode)(bytes)
    }
}

type CommandEncodeFn<Command> =
    Arc<dyn Fn(&Command) -> Result<Vec<u8>, String> + Send + Sync + 'static>;
type CommandDecodeFn<Command> =
    Arc<dyn Fn(&[u8]) -> Result<Command, String> + Send + Sync + 'static>;

/// Net client plugin exposing NSNM networking as reusable infrastructure.
pub struct FrontideNetClientPlugin<Command>
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    mode: NetClientMode,
    codec: CommandCodec<Command>,
    local_player: PlayerId,
    command_latency_override: Option<u32>,
}

impl<Command> FrontideNetClientPlugin<Command>
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    pub fn new(mode: NetClientMode, codec: CommandCodec<Command>) -> Self {
        Self {
            mode,
            codec,
            local_player: PlayerId::default(),
            command_latency_override: None,
        }
    }

    pub fn with_local_player(mut self, player: PlayerId) -> Self {
        self.local_player = player;
        self
    }

    pub fn with_command_latency(mut self, latency: u32) -> Self {
        self.command_latency_override = Some(latency);
        self
    }
}

impl<Command> Plugin for FrontideNetClientPlugin<Command>
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    fn build(&self, app: &mut App) {
        app.add_event::<NetSnapshotReady>();
        app.insert_resource(LocalPlayer::new(self.local_player));
        app.insert_resource(CommandCodecResource::<Command>::new(self.codec.clone()));
        app.insert_resource(PendingNetworkCommands::<Command>::default());
        app.insert_resource(CommandPredictionLog::<Command>::default());
        app.init_resource::<SnapshotHashTracker>();

        match self.mode.clone() {
            NetClientMode::Offline => {
                init_offline_mode::<Command>(app, self.command_latency_override);
            }
            NetClientMode::Client(settings) => {
                if let Err(err) =
                    init_client_mode::<Command>(app, settings, self.command_latency_override)
                {
                    warn!(
                        %err,
                        "failed to initialise NSNM client; falling back to offline mode"
                    );
                    init_offline_mode::<Command>(app, self.command_latency_override);
                }
            }
        }
    }
}

/// Runtime mode for the client.
#[derive(Clone, Debug)]
pub enum NetClientMode {
    Offline,
    Client(NetClientSettings),
}

/// Settings negotiated with the authority.
#[derive(Clone, Debug)]
pub struct NetClientSettings {
    pub session_id: u32,
    pub bind_addr: SocketAddr,
    pub remote_addr: SocketAddr,
    pub start_tick: u32,
    pub sim_tick_rate: u16,
    pub max_window: u16,
    pub grace_ticks: u16,
    pub input_lead: u8,
    pub max_credit: u32,
    pub snapshot_interval: u16,
    pub command_latency: u32,
    pub client_tag: String,
    pub fog_policy: FogPolicy,
}

impl NetClientSettings {
    /// Attempts to load a client configuration from environment variables.
    ///
    /// Variables follow the pattern `<PREFIX>_REMOTE`, `<PREFIX>_BIND`, etc. Missing `REMOTE`
    /// results in `Ok(None)`, signalling offline mode.
    pub fn from_env(prefix: &str) -> Result<Option<Self>, String> {
        let remote_key = format!("{prefix}_REMOTE");
        let remote = match env::var(&remote_key) {
            Ok(value) => value,
            Err(env::VarError::NotPresent) => return Ok(None),
            Err(err) => {
                return Err(format!(
                    "unable to read {remote_key} from environment: {err}"
                ))
            }
        };

        let remote_addr = remote
            .parse::<SocketAddr>()
            .map_err(|err| format!("invalid {remote_key}: {err}"))?;

        let bind_key = format!("{prefix}_BIND");
        let bind_addr = env::var(&bind_key)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| "0.0.0.0:0".parse().expect("default bind addr"));

        let read_u32 = |suffix: &str| -> Option<u32> {
            let key = format!("{prefix}_{suffix}");
            env::var(key).ok().and_then(|value| value.parse().ok())
        };

        let session_id = read_u32("SESSION").unwrap_or(1);
        let start_tick = read_u32("START_TICK").unwrap_or(0);
        let sim_tick_rate = read_u32("SIM_HZ").unwrap_or(20);
        let max_window = read_u32("MAX_WINDOW").unwrap_or(64);
        let grace_ticks = read_u32("GRACE_TICKS").unwrap_or(1);
        let input_lead = read_u32("INPUT_LEAD").unwrap_or(2);
        let max_credit = read_u32("MAX_CREDIT").unwrap_or(8);
        let snapshot_interval = read_u32("SNAPSHOT_INTERVAL").unwrap_or(0);
        let command_latency = read_u32("LATENCY").unwrap_or_else(|| {
            read_u32("LATENCY_MS")
                .map(|ms| latency_ms_to_ticks(ms, sim_tick_rate))
                .unwrap_or(0)
        });
        let client_tag =
            env::var(format!("{prefix}_TAG")).unwrap_or_else(|_| "frontide.net.client".to_string());
        let fog_policy = match env::var(format!("{prefix}_FOG")) {
            Ok(value) => match value.as_str() {
                "secure" => FogPolicy::FogSecure,
                "full" => FogPolicy::FullVisibility,
                other => {
                    return Err(format!(
                        "invalid {prefix}_FOG value '{other}' (expected 'full' or 'secure')"
                    ))
                }
            },
            Err(env::VarError::NotPresent) => FogPolicy::FullVisibility,
            Err(err) => {
                return Err(format!(
                    "unable to read {prefix}_FOG from environment: {err}"
                ))
            }
        };

        let settings = NetClientSettings {
            session_id,
            bind_addr,
            remote_addr,
            start_tick,
            sim_tick_rate: sim_tick_rate
                .clamp(1, u16::MAX as u32)
                .try_into()
                .expect("sim tick rate fits u16"),
            max_window: max_window
                .clamp(4, u16::MAX as u32)
                .try_into()
                .expect("window fits u16"),
            grace_ticks: grace_ticks
                .min(u16::MAX as u32)
                .try_into()
                .expect("grace fits u16"),
            input_lead: input_lead
                .clamp(1, u8::MAX as u32)
                .try_into()
                .expect("input lead fits u8"),
            max_credit: max_credit.max(1),
            snapshot_interval: snapshot_interval
                .min(u16::MAX as u32)
                .try_into()
                .expect("snapshot interval fits u16"),
            command_latency,
            client_tag,
            fog_policy,
        };
        Ok(Some(settings))
    }
}

fn latency_ms_to_ticks(ms: u32, sim_tick_rate: u32) -> u32 {
    if ms == 0 || sim_tick_rate == 0 {
        return 0;
    }
    let numerator = u64::from(ms) * u64::from(sim_tick_rate.max(1));
    let ticks = ((numerator + 999) / 1000).max(1);
    ticks.min(u32::MAX as u64) as u32
}

/// Tracks which simulated player is issuing commands in the local sandbox.
#[derive(Resource, Clone, Copy, Debug)]
pub struct LocalPlayer {
    pub id: PlayerId,
}

impl LocalPlayer {
    pub fn new(id: PlayerId) -> Self {
        Self { id }
    }
}

#[derive(Clone, Debug)]
enum NetMode {
    Offline,
    Client,
}

#[derive(Resource, Clone, Debug)]
pub struct NetConfig {
    mode: NetMode,
    command_latency: u32,
    input_lead: u8,
}

impl NetConfig {
    pub fn offline<Command>() -> Self
    where
        Command: CommandPayload,
    {
        Self {
            mode: NetMode::Offline,
            command_latency: 0,
            input_lead: CommandBuffer::<Command>::DEFAULT_LATENCY_TICKS as u8,
        }
    }

    pub fn client<Command>(settings: &NetClientSettings) -> Self
    where
        Command: CommandPayload,
    {
        Self {
            mode: NetMode::Client,
            command_latency: settings.command_latency,
            input_lead: settings.input_lead,
        }
    }

    pub fn is_client(&self) -> bool {
        matches!(self.mode, NetMode::Client)
    }

    pub fn command_latency(&self) -> u32 {
        self.command_latency
    }

    pub fn input_lead(&self) -> u8 {
        self.input_lead
    }
}

#[derive(Resource, Default, Debug)]
pub struct NetSession {
    pub assigned_player: Option<PlayerId>,
    pub input_lead: u8,
}

#[derive(Resource, Debug)]
pub struct NetReadyState {
    running: bool,
    state_hash_interval: u16,
}

impl Default for NetReadyState {
    fn default() -> Self {
        Self {
            running: false,
            state_hash_interval: 0,
        }
    }
}

impl NetReadyState {
    pub fn new(running: bool, state_hash_interval: u16) -> Self {
        Self {
            running,
            state_hash_interval,
        }
    }

    pub fn state_hash_interval(&self) -> u16 {
        self.state_hash_interval
    }

    pub fn running(&self) -> bool {
        self.running
    }

    pub fn update_state_hash_interval(&mut self, interval: u16) {
        self.state_hash_interval = interval;
    }

    pub fn mark_ready(&mut self, interval: u16) {
        self.running = true;
        self.state_hash_interval = interval;
    }
}

#[derive(Resource, Debug)]
pub struct NetFrameState {
    replayer: FrameReplayer,
}

impl NetFrameState {
    pub fn new(start_tick: u32) -> Self {
        Self {
            replayer: FrameReplayer::new(start_tick),
        }
    }

    pub fn last_applied(&self) -> u32 {
        self.replayer.last_applied()
    }

    fn replayer_mut(&mut self) -> &mut FrameReplayer {
        &mut self.replayer
    }
}

#[derive(Resource, Debug)]
pub struct PendingNetworkCommands<Command> {
    entries: Vec<PendingCommand<Command>>,
}

impl<Command> PendingNetworkCommands<Command> {
    pub fn push(&mut self, player: PlayerId, target_tick: u32, command: Command) {
        self.entries.push(PendingCommand {
            player,
            target_tick,
            command,
        });
    }

    fn drain(&mut self) -> Vec<PendingCommand<Command>> {
        std::mem::take(&mut self.entries)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn first_target_tick(&self) -> Option<u32> {
        self.entries.first().map(|entry| entry.target_tick)
    }

    pub fn target_ticks(&self) -> Vec<u32> {
        self.entries.iter().map(|entry| entry.target_tick).collect()
    }
}

#[derive(Debug)]
struct PendingCommand<Command> {
    player: PlayerId,
    target_tick: u32,
    command: Command,
}

impl<Command> Default for PendingNetworkCommands<Command> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

#[derive(Resource, Debug)]
pub struct CommandPredictionLog<Command> {
    entries: BTreeMap<u32, Vec<PredictedCommandEntry>>,
    _marker: PhantomData<Command>,
}

#[derive(Debug, Clone)]
struct PredictedCommandEntry {
    player: PlayerId,
    payload: Vec<u8>,
}

impl<Command> Default for CommandPredictionLog<Command> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            _marker: PhantomData,
        }
    }
}

impl<Command> CommandPredictionLog<Command> {
    pub fn record(&mut self, player: PlayerId, tick: u32, payload: Vec<u8>) {
        self.entries
            .entry(tick)
            .or_default()
            .push(PredictedCommandEntry { player, payload });
    }

    pub fn confirm(&mut self, player: PlayerId, tick: u32, payload: &[u8]) -> bool {
        let Some(entries) = self.entries.get_mut(&tick) else {
            return false;
        };
        if let Some(index) = entries
            .iter()
            .position(|entry| entry.player == player && entry.payload == payload)
        {
            entries.remove(index);
            if entries.is_empty() {
                self.entries.remove(&tick);
            }
            true
        } else {
            false
        }
    }

    pub fn expire_through(&mut self, max_tick: u32) -> usize {
        let keys: Vec<u32> = self
            .entries
            .range(..=max_tick)
            .map(|(tick, _)| *tick)
            .collect();
        let mut purged = 0usize;
        for key in keys {
            if let Some(entries) = self.entries.remove(&key) {
                purged += entries.len();
            }
        }
        purged
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.values().map(Vec::len).sum()
    }
}

#[derive(Resource, Clone)]
struct CommandCodecResource<Command>
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    codec: CommandCodec<Command>,
}

impl<Command> CommandCodecResource<Command>
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    fn new(codec: CommandCodec<Command>) -> Self {
        Self { codec }
    }
}

#[derive(Resource, Default, Debug)]
struct SnapshotHashTracker {
    pending: BTreeMap<u32, PendingSnapshot>,
}

#[derive(Debug, Clone)]
struct PendingSnapshot {
    base_tick: u32,
    chunk_count: u16,
    chunks: Vec<Option<Vec<u8>>>,
}

impl PendingSnapshot {
    fn new(base_tick: u32, chunk_count: u16) -> Self {
        let len = chunk_count.max(1) as usize;
        Self {
            base_tick,
            chunk_count,
            chunks: vec![None; len],
        }
    }

    fn ingest(&mut self, index: u16, payload: Vec<u8>) {
        if index >= self.chunk_count {
            return;
        }
        let idx = index as usize;
        if idx >= self.chunks.len() {
            self.chunks.resize(idx + 1, None);
        }
        self.chunks[idx] = Some(payload);
    }

    fn is_complete(&self) -> bool {
        self.chunks.iter().all(|chunk| chunk.is_some())
    }

    fn into_bytes(self) -> Vec<u8> {
        let mut bytes = Vec::new();
        for chunk in self.chunks.into_iter().flatten() {
            bytes.extend_from_slice(&chunk);
        }
        bytes
    }
}

struct CompletedSnapshot {
    base_tick: u32,
    bytes: Vec<u8>,
}

impl SnapshotHashTracker {
    fn ingest(&mut self, packet: &SnapshotPacket) -> Option<CompletedSnapshot> {
        if packet.chunk_count == 0 {
            return None;
        }
        let entry = self
            .pending
            .entry(packet.snapshot_id)
            .or_insert_with(|| PendingSnapshot::new(packet.base_tick, packet.chunk_count));
        if entry.base_tick != packet.base_tick || entry.chunk_count != packet.chunk_count {
            *entry = PendingSnapshot::new(packet.base_tick, packet.chunk_count);
        }
        entry.ingest(packet.chunk_index, packet.payload.clone());
        if entry.is_complete() {
            let pending = self
                .pending
                .remove(&packet.snapshot_id)
                .expect("pending snapshot");
            let base_tick = pending.base_tick;
            let bytes = pending.into_bytes();
            Some(CompletedSnapshot { base_tick, bytes })
        } else {
            None
        }
    }
}

pub struct NetClientEndpoint {
    endpoint: ClientEndpoint<UdpClientChannel>,
}

impl NetClientEndpoint {
    fn new(endpoint: ClientEndpoint<UdpClientChannel>) -> Self {
        Self { endpoint }
    }

    pub fn report_state_hash(&mut self, tick: u32, hash: u64) {
        self.endpoint.report_state_hash(tick, hash);
    }

    /// Records the deterministic world hash for the specified tick.
    pub fn record_world_hash(&mut self, tick: SimTick, hash: u64) {
        self.endpoint.runtime_mut().record_world_hash(tick, hash);
    }

    /// Returns the latest recorded world-hash entry, if any.
    pub fn latest_world_hash(&self) -> Option<WorldHashEntry> {
        self.endpoint.runtime().latest_world_hash()
    }

    /// Returns the recorded hash for the provided tick if still retained.
    pub fn tick_hash(&self, tick: SimTick) -> Option<u64> {
        self.endpoint.runtime().tick_hash(tick)
    }
}

fn init_offline_mode<Command>(app: &mut App, command_latency_override: Option<u32>)
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    let latency =
        command_latency_override.unwrap_or(CommandBuffer::<Command>::DEFAULT_LATENCY_TICKS);
    app.insert_resource(CommandBuffer::<Command>::new(latency));
    app.insert_resource(NetConfig::offline::<Command>());
    app.insert_resource(NetSession::default());
    app.insert_resource(NetReadyState::new(true, 0));
    app.insert_resource(NetFrameState::new(0));
}

fn init_client_mode<Command>(
    app: &mut App,
    settings: NetClientSettings,
    command_latency_override: Option<u32>,
) -> Result<(), ClientTransportError>
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    let mut handshake = HandshakeCfg::default();
    handshake.sim_tick_rate = settings.sim_tick_rate;
    handshake.max_window = settings.max_window;
    handshake.grace_ticks = settings.grace_ticks;
    handshake.input_lead = settings.input_lead;
    handshake.snapshot_interval = settings.snapshot_interval;
    handshake.client_tag = settings.client_tag.clone();
    handshake.fog_policy = settings.fog_policy;
    handshake.capabilities = if matches!(settings.fog_policy, FogPolicy::FogSecure) {
        CapabilityFlags::FOG_SECURE
    } else {
        CapabilityFlags::NONE
    };

    let connect_cfg = ConnectCfg {
        session_id: SessionId(settings.session_id),
        start_tick: settings.start_tick,
        input_lead: settings.input_lead as u32,
        max_window: u32::from(settings.max_window),
        max_credit: settings.max_credit,
        handshake,
    };

    let channel = UdpClientChannel::new(settings.bind_addr, settings.remote_addr)?;
    let endpoint = ClientEndpoint::new(connect_cfg, channel);

    app.insert_resource(NetConfig::client::<Command>(&settings));
    app.insert_resource(NetSession {
        assigned_player: None,
        input_lead: settings.input_lead,
    });
    app.insert_resource(NetReadyState::default());
    app.insert_resource(NetFrameState::new(settings.start_tick));
    app.insert_resource(SnapshotHashTracker::default());
    app.insert_non_send_resource(NetClientEndpoint::new(endpoint));

    let latency_ticks = command_latency_override
        .or(Some(
            settings.command_latency + u32::from(settings.input_lead),
        ))
        .unwrap_or(CommandBuffer::<Command>::DEFAULT_LATENCY_TICKS);

    app.insert_resource(CommandBuffer::<Command>::new(latency_ticks.max(1)));

    app.add_systems(
        FixedSimSchedule,
        drive_client_network::<Command>.in_set(FixedCoreSet::NetlockRecvWindow),
    );
    app.add_systems(
        FixedSimSchedule,
        flush_client_network::<Command>.in_set(FixedCoreSet::NetlockSend),
    );

    info!(
        session = settings.session_id,
        bind = %settings.bind_addr,
        remote = %settings.remote_addr,
        lead = settings.input_lead,
        window = settings.max_window,
        credit = settings.max_credit,
        "enabled NSNM client networking"
    );

    Ok(())
}

fn drive_client_network<Command>(
    mut client: NonSendMut<NetClientEndpoint>,
    mut session: ResMut<NetSession>,
    mut ready_state: ResMut<NetReadyState>,
    mut frame_state: ResMut<NetFrameState>,
    mut command_buffer: ResMut<CommandBuffer<Command>>,
    mut predictions: ResMut<CommandPredictionLog<Command>>,
    mut local_player: ResMut<LocalPlayer>,
    codec: Res<CommandCodecResource<Command>>,
    mut hash_tracker: ResMut<SnapshotHashTracker>,
    mut snapshot_events: EventWriter<NetSnapshotReady>,
    mut alerts: Option<ResMut<AlertFeed>>,
    net_config: Res<NetConfig>,
) where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    if let Err(err) = client.endpoint.tick() {
        warn!(%err, "failed to pump NSNM client transport");
    }

    if let Some(player) = client.endpoint.assigned_player() {
        if session.assigned_player != Some(player) {
            info!(player, "assigned local player slot");
        }
        session.assigned_player = Some(player);
        local_player.id = player;

        let negotiated = u32::from(net_config.input_lead())
            .saturating_add(net_config.command_latency())
            .max(1);
        if command_buffer.latency_ticks() != negotiated {
            info!(
                negotiated,
                current = command_buffer.latency_ticks(),
                "adjusting command buffer latency to negotiated lead"
            );
            command_buffer.set_latency_ticks(negotiated);
        }
    }

    let frames = client.endpoint.poll_authoritative_frames();
    let mut applied_frame = false;
    if !frames.is_empty() {
        let frame_count = frames.len();
        let first_tick = frames.first().map(|frame| frame.frame_tick).unwrap_or(0);
        let last_tick = frames.last().map(|frame| frame.frame_tick).unwrap_or(0);
        let mut applied = Ok(());
        {
            let mut handler = CommandFrameHandler {
                buffer: &mut command_buffer,
                codec: codec.codec.clone(),
                predictions: Some(&mut *predictions),
            };
            applied = frame_state
                .replayer_mut()
                .apply_frames(&mut handler, frames);
        }
        match applied {
            Ok(()) => {
                applied_frame = true;
                info!(
                    frame_count,
                    first_tick, last_tick, "applied authoritative frame batch"
                );
            }
            Err(err) => warn!(%err, "failed to apply authoritative frame sequence"),
        }
    }

    let mut snapshot_count = 0usize;
    let mut last_snapshot_tick = None;
    for packet in client.endpoint.poll_snapshots() {
        if let Some(completed) = hash_tracker.ingest(&packet) {
            snapshot_events.send(NetSnapshotReady {
                base_tick: completed.base_tick,
                payload: completed.bytes,
            });
        }
        snapshot_count += 1;
        last_snapshot_tick = Some(packet.base_tick);
    }
    if snapshot_count > 0 {
        info!(
            snapshot_count,
            last_base_tick = last_snapshot_tick.unwrap_or_default(),
            "ingested authoritative snapshots"
        );
    }

    let mut desync_events = Vec::new();
    for event in client.endpoint.poll_desyncs() {
        desync_events.push(event);
    }

    for event in &desync_events {
        warn!(
            tick = event.tick,
            expected = format_args!("{:016x}", event.expected_hash),
            reported = format_args!("{:016x}", event.reported_hash),
            offenders = ?event.offenders,
            "state hash mismatch reported by authority"
        );
        if let Some(feed) = alerts.as_mut() {
            let mut message = format!(
                "Desync detected at tick {} (expected {:016x}, got {:016x})",
                event.tick, event.expected_hash, event.reported_hash
            );
            if !event.offenders.is_empty() {
                let offenders: Vec<String> =
                    event.offenders.iter().map(|id| id.to_string()).collect();
                message.push_str(&format!(" | offenders: {}", offenders.join(", ")));
            }
            feed.push_with_duration(message, 6.0);
        }
    }
    if !desync_events.is_empty() {
        info!(
            count = desync_events.len(),
            "processed desync notifications"
        );
    }

    if applied_frame {
        let interval = client.endpoint.runtime().negotiated_state_hash_interval();
        if ready_state.running() {
            ready_state.update_state_hash_interval(interval);
        } else {
            ready_state.mark_ready(interval);
            info!("entered shared simulation; authoritative frames in sync");
        }
        info!(
            progress_tick = frame_state.last_applied(),
            "authoritative progress advanced"
        );
        let stale = predictions.expire_through(frame_state.last_applied());
        if stale > 0 {
            warn!(
                stale,
                max_tick = frame_state.last_applied(),
                "predicted commands expired without authoritative confirmation"
            );
        }
    }

    // State hash reporting now occurs via the render pipeline (world hash buffer).
}

fn flush_client_network<Command>(
    mut client: NonSendMut<NetClientEndpoint>,
    mut pending: ResMut<PendingNetworkCommands<Command>>,
    mut predictions: ResMut<CommandPredictionLog<Command>>,
    session: Res<NetSession>,
    frame_state: Res<NetFrameState>,
    codec: Res<CommandCodecResource<Command>>,
) where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    let _ = flush_pending_commands(
        &mut client.endpoint,
        pending.as_mut(),
        predictions.as_mut(),
        &session,
        &frame_state,
        &codec.codec,
    );
}

fn flush_pending_commands<Command, C: ClientChannel>(
    endpoint: &mut ClientEndpoint<C>,
    pending: &mut PendingNetworkCommands<Command>,
    predictions: &mut CommandPredictionLog<Command>,
    session: &NetSession,
    frame_state: &NetFrameState,
    codec: &CommandCodec<Command>,
) -> usize
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    let progress_tick = frame_state.last_applied();
    let lead = u32::from(session.input_lead);
    endpoint.advance_window(progress_tick);

    let commands = pending.drain();
    let mut grouped: BTreeMap<u32, Vec<PendingCommand<Command>>> = BTreeMap::new();
    for command in commands {
        grouped
            .entry(command.target_tick)
            .or_default()
            .push(command);
    }
    if !grouped.is_empty() {
        info!(
            pending_ticks = grouped.len(),
            first_pending_tick = *grouped.keys().next().unwrap_or(&progress_tick),
            "preparing client command batches"
        );
    }

    let mut requeue = Vec::new();
    let mut next_tick = progress_tick.saturating_add(lead);
    let mut send_cursor = endpoint.stats().send_high;
    'outer: for (target_tick, commands) in grouped {
        let base_tick = target_tick.max(progress_tick.saturating_add(lead));
        let scheduled_tick = base_tick.max(send_cursor.saturating_add(1)).max(next_tick);
        next_tick = scheduled_tick.saturating_add(1);
        let command_count = commands.len();
        let pad_start = padding_start_tick(send_cursor, scheduled_tick, progress_tick);
        let mut pad_cursor = send_cursor;
        for pad_tick in pad_start..scheduled_tick {
            match endpoint.submit_local_cmds(pad_tick, Vec::new()) {
                Ok(()) => {
                    debug!(tick = pad_tick, "submitted padding tick");
                    pad_cursor = pad_tick;
                }
                Err(err) => {
                    warn!(
                        tick = pad_tick,
                        ?err,
                        "failed to submit padding tick; requeueing command batch"
                    );
                    requeue.extend(commands.into_iter());
                    continue 'outer;
                }
            }
        }
        if pad_start < scheduled_tick {
            send_cursor = pad_cursor;
        }

        let mut payloads = Vec::with_capacity(commands.len());
        let mut encode_failed = false;
        for pending in &commands {
            match codec.encode(&pending.command) {
                Ok(bytes) => payloads.push(bytes),
                Err(err) => {
                    warn!(
                        %err,
                        tick = scheduled_tick,
                        "failed to encode command payload; dropping"
                    );
                    encode_failed = true;
                    break;
                }
            }
        }
        if encode_failed {
            continue;
        }

        let payload_bytes: usize = payloads.iter().map(|bytes| bytes.len()).sum();
        let payload_submission = payloads.clone();
        match endpoint.submit_local_cmds(scheduled_tick, payload_submission) {
            Ok(()) => {
                debug!(
                    tick = scheduled_tick,
                    count = commands.len(),
                    "submitted NSNM client commands"
                );
                info!(
                    tick = scheduled_tick,
                    count = command_count,
                    bytes = payload_bytes,
                    "dispatched client command batch"
                );
                for (pending, bytes) in commands.iter().zip(payloads.iter()) {
                    predictions.record(pending.player, scheduled_tick, bytes.clone());
                }
                send_cursor = scheduled_tick;
            }
            Err(RuntimeError::HandshakeNotReady) | Err(RuntimeError::TickBeforeLead { .. }) => {
                info!(
                    tick = scheduled_tick,
                    count = command_count,
                    "deferring client command batch until runtime ready"
                );
                requeue.extend(commands.into_iter());
            }
            Err(RuntimeError::Credit(err)) => {
                warn!(
                    ?err,
                    tick = scheduled_tick,
                    "credit exhausted when submitting commands"
                );
                requeue.extend(commands.into_iter());
            }
            Err(RuntimeError::DuplicateLocalTick { tick: dup }) => {
                warn!(
                    tick = dup,
                    "duplicate local tick submission; dropping batch"
                );
                send_cursor = send_cursor.max(dup);
            }
        }
    }

    pending.entries = requeue;
    if !pending.entries.is_empty() {
        info!(
            requeue_count = pending.entries.len(),
            "queued commands for retry on next network flush"
        );
    }
    let requeued = pending.entries.len();

    if let Err(err) = endpoint.tick() {
        warn!(%err, "failed to flush NSNM client transport");
    }
    requeued
}

fn padding_start_tick(send_cursor: u32, scheduled_tick: u32, progress_tick: u32) -> u32 {
    if scheduled_tick == 0 {
        return 0;
    }
    let min_allowed = progress_tick.saturating_add(1);
    let candidate = send_cursor.saturating_add(1).max(min_allowed);
    candidate.min(scheduled_tick)
}

#[cfg(test)]
mod padding_tests {
    use super::padding_start_tick;

    #[test]
    fn respects_existing_cursor() {
        assert_eq!(padding_start_tick(70, 80, 64), 71);
    }

    #[test]
    fn honours_lead_constraint() {
        assert_eq!(padding_start_tick(60, 80, 64), 65);
    }

    #[test]
    fn returns_scheduled_when_no_gap() {
        assert_eq!(padding_start_tick(80, 80, 64), 80);
    }

    #[test]
    fn handles_zero_scheduled_tick() {
        assert_eq!(padding_start_tick(10, 0, 0), 0);
    }
}

#[cfg(test)]
mod prediction_tests {
    use super::CommandPredictionLog;
    use frontide_orders::PlayerId;

    #[test]
    fn confirms_and_removes_entries() {
        let mut log = CommandPredictionLog::<()>::default();
        let player: PlayerId = 0;
        log.record(player, 42, vec![1, 2, 3]);
        assert!(log.confirm(player, 42, &[1, 2, 3]));
        assert_eq!(log.len(), 0);
    }

    #[test]
    fn expire_through_reports_stale_predictions() {
        let mut log = CommandPredictionLog::<()>::default();
        let player: PlayerId = 1;
        log.record(player, 10, vec![4, 5]);
        log.record(player, 12, vec![9]);
        let purged = log.expire_through(11);
        assert_eq!(purged, 1);
        assert_eq!(log.len(), 1);
    }
}

#[cfg(test)]
mod client_settings_tests {
    use super::{latency_ms_to_ticks, NetClientSettings};
    use std::env;

    #[test]
    fn latency_ms_env_maps_to_ticks() {
        let prefix = "TEST_NET";
        env::set_var(format!("{prefix}_REMOTE"), "127.0.0.1:9100");
        env::set_var(format!("{prefix}_LATENCY_MS"), "250");
        env::set_var(format!("{prefix}_SIM_HZ"), "20");
        let settings = NetClientSettings::from_env(prefix).unwrap().unwrap();
        assert_eq!(settings.command_latency, 5);
        env::remove_var(format!("{prefix}_REMOTE"));
        env::remove_var(format!("{prefix}_LATENCY_MS"));
        env::remove_var(format!("{prefix}_SIM_HZ"));
    }

    #[test]
    fn latency_helper_rounds_up_to_next_tick() {
        assert_eq!(latency_ms_to_ticks(49, 20), 1);
        assert_eq!(latency_ms_to_ticks(50, 20), 1);
        assert_eq!(latency_ms_to_ticks(51, 20), 2);
    }
}

struct CommandFrameHandler<'a, Command>
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    buffer: &'a mut CommandBuffer<Command>,
    codec: CommandCodec<Command>,
    predictions: Option<&'a mut CommandPredictionLog<Command>>,
}

impl<'a, Command> FrameHandler for CommandFrameHandler<'a, Command>
where
    Command: CommandPayload + Clone + Send + Sync + 'static,
{
    fn apply_frame(&mut self, tick: u32, commands: &[FrameCommand]) -> Result<(), BridgeError> {
        for entry in commands {
            let bundles = decode_command_payload(&entry.payload)
                .map_err(|err| BridgeError::Simulation(err.to_string()))?;
            for bytes in bundles {
                if let Some(predictions) = self.predictions.as_mut() {
                    if predictions.confirm(entry.player_id, tick, &bytes) {
                        continue;
                    }
                }
                let payload = self.codec.decode(&bytes).map_err(BridgeError::Simulation)?;
                let stamped = StampedCommand::from_payload(entry.player_id, tick as u64, payload);
                self.buffer.insert(stamped);
            }
        }
        Ok(())
    }
}
