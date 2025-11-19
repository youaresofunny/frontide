use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use anyhow::{anyhow, Context, Result};
use frontide_net_proto::{FogPolicy, Packet, SnapshotPacket};
use frontide_net_runtime::{
    transport::{ClientChannel, ClientEndpoint, TransportError as ClientTransportError},
    ConnectCfg, RuntimeError, SessionId,
};
use frontide_net_server::{
    runtime::{
        AuthorityChannel, AuthorityConfig, AuthorityRuntime, AuthoritySessionConfig, FogFilter,
        TransportError as ServerTransportError,
    },
    SealedFrame,
};
use frontide_sim_bridge::snapshot::{SnapshotCaptureError, SnapshotData, SnapshotProducer};

use crate::metrics::MetricsSink;
use crate::pcap::PcapRecorder;
use xxhash_rust::xxh3::xxh3_64;

/// Duration of a single simulated tick in milliseconds.
const TICK_INTERVAL_MS: u64 = 50;

/// Deterministic chaos harness configuration.
#[derive(Debug, Clone)]
pub struct ChaosConfig {
    /// Total number of authority broadcasts to simulate.
    pub ticks: u32,
    /// Number of active players at start (at least one).
    pub clients: usize,
    /// Optional activation tick for each client; defaults to 0.
    pub client_start_ticks: Vec<u32>,
    /// Loss percentage expressed as 0–100 (integer).
    pub loss_percent: u8,
    /// Maximum jitter in milliseconds applied per packet.
    pub jitter_ms: u32,
    /// Additional delay window used when a packet is selected for reordering (ms).
    pub reorder_window_ms: u32,
    /// Probability (0–100) that a packet is subjected to reordering delay.
    pub reorder_percent: u8,
    /// Seed used by the deterministic RNG.
    pub seed: u64,
}

/// Optional instrumentation for chaos runs.
#[derive(Default)]
pub struct ChaosInstrumentation {
    /// Metrics sink used to emit scenario summaries.
    pub metrics: Option<MetricsSink>,
    /// Shared PCAP recorder for synthetic packet captures.
    pub pcap: Option<PcapRecorder>,
}

impl Default for ChaosConfig {
    fn default() -> Self {
        Self {
            ticks: 600,
            clients: 2,
            client_start_ticks: Vec::new(),
            loss_percent: 0,
            jitter_ms: 0,
            reorder_window_ms: 0,
            reorder_percent: 0,
            seed: 0x4e554c4c5f434841,
        }
    }
}

/// Executes an in-process chaos scenario and returns aggregate stats.
pub fn run(
    config: ChaosConfig,
    connect_cfgs: Vec<ConnectCfg>,
    authority_cfg: AuthorityConfig,
    mut instrumentation: ChaosInstrumentation,
) -> Result<HarnessStats> {
    if connect_cfgs.len() != config.clients {
        return Err(anyhow!(
            "connect configuration count ({}) must match clients ({})",
            connect_cfgs.len(),
            config.clients
        ));
    }
    if authority_cfg.sessions.len() != config.clients {
        return Err(anyhow!(
            "authority session count ({}) must match clients ({})",
            authority_cfg.sessions.len(),
            config.clients
        ));
    }

    let router = ChaosRouterHandle::new(config.clone(), instrumentation.pcap.clone());
    let snapshot_interval = authority_cfg.handshake.snapshot_interval;
    let snapshot_source: Option<Box<dyn SnapshotProducer>> = if snapshot_interval > 0 {
        Some(Box::new(HarnessSnapshotProducer::new(config.seed)))
    } else {
        None
    };

    let fog_filter: Option<Box<dyn FogFilter>> =
        if matches!(authority_cfg.handshake.fog_policy, FogPolicy::FogSecure) {
            Some(Box::new(PassthroughFogFilter::default()))
        } else {
            None
        };

    let mut authority = AuthorityRuntime::with_snapshot_and_fog(
        authority_cfg,
        LoopbackAuthorityChannel::new(router.clone()),
        snapshot_source,
        fog_filter,
    )?;

    let mut clients = Vec::new();
    for (index, cfg) in connect_cfgs.into_iter().enumerate() {
        let start_tick = config.client_start_ticks.get(index).copied().unwrap_or(0);
        let channel = LoopbackClientChannel::new(router.clone(), cfg.session_id.0);
        clients.push(ClientHarness::new(cfg, channel, start_tick));
    }

    let mut stats = HarnessStats::default();

    for step in 0..config.ticks {
        let current_time = u64::from(step) * TICK_INTERVAL_MS;
        router.advance_time(current_time);

        // Pump active clients before the authority polls incoming packets so Hello/commands arrive.
        for client in clients.iter_mut() {
            client.pump(step, &router)?;
        }

        // Process everything pending on the authority side.
        authority.poll_incoming()?;

        let active_clients = clients.iter().filter(|c| c.is_active(step)).count();
        if active_clients > 0 && authority.ready_sessions() >= active_clients {
            authority.broadcast(step)?;
            stats.broadcasts += 1;
        }

        // Pump clients again to receive authoritative frames and submit follow-up commands.
        for client in clients.iter_mut() {
            client.pump(step, &router)?;
        }
    }

    stats.client_progress = clients.iter().map(|c| c.latest_frame).collect();
    stats.snapshots_applied = clients.iter().map(|c| c.snapshots_applied).collect();
    stats.state_hashes = clients.iter().map(|c| c.state_hashes.clone()).collect();

    println!(
        "[chaos] completed {} broadcasts; loss={}%, jitter={}ms, reorder={}%; progress={:?}",
        stats.broadcasts,
        config.loss_percent,
        config.jitter_ms,
        config.reorder_percent,
        stats.client_progress
    );

    if let Some(mut metrics) = instrumentation.metrics.take() {
        let base_labels = vec![("role", "chaos".to_string())];
        metrics
            .record_scalar(
                "frontide_nsnm_chaos_ticks",
                &base_labels,
                config.ticks as f64,
            )
            .context("failed to record chaos tick metrics")?;
        metrics
            .record_scalar(
                "frontide_nsnm_chaos_clients",
                &base_labels,
                config.clients as f64,
            )
            .context("failed to record chaos client metrics")?;
        metrics
            .record_scalar(
                "frontide_nsnm_chaos_loss_percent",
                &base_labels,
                f64::from(config.loss_percent),
            )
            .context("failed to record chaos loss metrics")?;
        metrics
            .record_scalar(
                "frontide_nsnm_chaos_jitter_ms",
                &base_labels,
                config.jitter_ms as f64,
            )
            .context("failed to record chaos jitter metrics")?;
        metrics
            .record_scalar(
                "frontide_nsnm_chaos_reorder_percent",
                &base_labels,
                f64::from(config.reorder_percent),
            )
            .context("failed to record chaos reorder metrics")?;
        for (idx, progress) in stats.client_progress.iter().enumerate() {
            let labels = vec![("role", "chaos".to_string()), ("client", idx.to_string())];
            metrics
                .record_scalar(
                    "frontide_nsnm_chaos_client_progress",
                    &labels,
                    *progress as f64,
                )
                .context("failed to record chaos client progress metrics")?;
        }
        for (idx, applied) in stats.snapshots_applied.iter().enumerate() {
            let labels = vec![("role", "chaos".to_string()), ("client", idx.to_string())];
            metrics
                .record_scalar("frontide_nsnm_chaos_snapshots", &labels, *applied as f64)
                .context("failed to record chaos snapshot metrics")?;
        }
    }

    Ok(stats)
}

#[derive(Debug, Default)]
pub struct HarnessStats {
    /// Total broadcasts executed by the authority.
    pub broadcasts: u32,
    /// Highest authoritative tick observed per client.
    pub client_progress: Vec<u32>,
    /// Number of snapshots each client applied.
    pub snapshots_applied: Vec<u32>,
    /// Reported state hash entries per client.
    pub state_hashes: Vec<Vec<(u32, u64)>>,
}

#[derive(Default, Debug)]
struct HarnessSnapshotProducer {
    salt: u64,
}

impl HarnessSnapshotProducer {
    fn new(seed: u64) -> Self {
        Self { salt: seed }
    }
}

impl SnapshotProducer for HarnessSnapshotProducer {
    fn capture_snapshot(&mut self, base_tick: u32) -> Result<SnapshotData, SnapshotCaptureError> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&base_tick.to_le_bytes());
        payload.extend_from_slice(&self.salt.to_le_bytes());
        Ok(SnapshotData {
            base_tick,
            chunks: vec![payload],
        })
    }
}

#[derive(Debug, Default)]
struct PassthroughFogFilter;

impl FogFilter for PassthroughFogFilter {
    fn filter_frame(&mut self, _session_id: u32, _frame: &mut SealedFrame) {}

    fn filter_snapshot(&mut self, _session_id: u32, _base_tick: u32, _chunks: &mut Vec<Vec<u8>>) {}
}

/// In-process client harness that drives a `ClientEndpoint`.
struct ClientHarness<C: ClientChannel> {
    endpoint: ClientEndpoint<C>,
    start_step: u32,
    ready_logged: bool,
    latest_frame: u32,
    next_submit: u32,
    submitted: u32,
    max_submissions: u32,
    session_id: u32,
    input_lead: u32,
    snapshots_applied: u32,
    pending_snapshots: BTreeMap<u32, PendingSnapshot>,
    state_hashes: Vec<(u32, u64)>,
}

impl<C: ClientChannel> ClientHarness<C> {
    fn new(cfg: ConnectCfg, channel: C, start_step: u32) -> Self {
        let start_tick = cfg.start_tick;
        Self {
            endpoint: ClientEndpoint::new(cfg.clone(), channel),
            start_step,
            ready_logged: false,
            latest_frame: start_tick,
            next_submit: start_tick + cfg.input_lead,
            submitted: 0,
            max_submissions: 0,
            session_id: cfg.session_id.0,
            input_lead: cfg.input_lead.max(1),
            snapshots_applied: 0,
            pending_snapshots: BTreeMap::new(),
            state_hashes: Vec::new(),
        }
    }

    fn is_active(&self, step: u32) -> bool {
        step >= self.start_step
    }

    fn pump(&mut self, step: u32, router: &ChaosRouterHandle) -> Result<()> {
        if !self.is_active(step) {
            return Ok(());
        }

        self.endpoint
            .tick()
            .map_err(|err| anyhow!("client transport error: {err}"))?;

        if self.endpoint.runtime().is_ready() && !self.ready_logged {
            self.ready_logged = true;
            self.max_submissions = router.config().ticks;
            println!(
                "[chaos] session {} handshake complete (player {:?}, snapshot={} ticks)",
                self.session_id,
                self.endpoint.assigned_player(),
                self.endpoint.snapshot_interval()
            );
            self.next_submit = self.latest_frame.saturating_add(self.input_lead);
        }

        let frames = self.endpoint.poll_authoritative_frames();
        if let Some(last) = frames.last() {
            self.latest_frame = last.frame_tick;
            self.endpoint.advance_window(last.frame_tick);
        }

        for snapshot in self.endpoint.poll_snapshots() {
            if snapshot.chunk_count == 0 {
                continue;
            }
            if snapshot.chunk_index + 1 == snapshot.chunk_count {
                if snapshot.base_tick > self.latest_frame {
                    self.latest_frame = snapshot.base_tick;
                }
                self.endpoint.advance_window(self.latest_frame);
                self.next_submit = self.latest_frame.saturating_add(self.input_lead);
                self.snapshots_applied = self.snapshots_applied.saturating_add(1);
                println!(
                    "[chaos] session {} applied snapshot {} (base_tick={})",
                    self.session_id, snapshot.snapshot_id, snapshot.base_tick
                );
            }
            if let Some((tick, hash)) = self.process_snapshot(&snapshot) {
                self.endpoint.report_state_hash(tick, hash);
                self.state_hashes.push((tick, hash));
            }
        }

        if self.ready_logged && self.submitted < self.max_submissions {
            if self.latest_frame + self.input_lead >= self.next_submit {
                let payload = format!("cmd:{}:{}", self.session_id, self.next_submit).into_bytes();
                match self
                    .endpoint
                    .submit_local_cmds(self.next_submit, vec![payload])
                {
                    Ok(()) => {
                        self.submitted += 1;
                        self.next_submit = self.next_submit.saturating_add(1);
                    }
                    Err(RuntimeError::TickBeforeLead { .. }) => {
                        // Command lead not yet satisfied; try in later pump.
                    }
                    Err(RuntimeError::Credit(_)) => {
                        // Credit exhausted; flush after acknowledgements arrive.
                    }
                    Err(err) => {
                        println!(
                            "[chaos] session {:?} submission failed for tick {}: {}",
                            self.endpoint.assigned_player(),
                            self.next_submit,
                            err
                        );
                    }
                }
            }
        }

        Ok(())
    }

    fn process_snapshot(&mut self, packet: &SnapshotPacket) -> Option<(u32, u64)> {
        if packet.chunk_count == 0 {
            return None;
        }
        let entry = self
            .pending_snapshots
            .entry(packet.snapshot_id)
            .or_insert_with(|| PendingSnapshot::new(packet.base_tick, packet.chunk_count));
        if entry.base_tick != packet.base_tick || entry.chunk_count != packet.chunk_count {
            *entry = PendingSnapshot::new(packet.base_tick, packet.chunk_count);
        }
        entry.ingest(packet.chunk_index, &packet.payload);
        if entry.is_complete() {
            let pending = self
                .pending_snapshots
                .remove(&packet.snapshot_id)
                .expect("pending snapshot exists");
            let bytes = pending.into_bytes();
            let hash = xxh3_64(&bytes);
            return Some((packet.base_tick, hash));
        }
        None
    }
}

#[derive(Clone, Debug)]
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

    fn ingest(&mut self, index: u16, payload: &[u8]) {
        if index >= self.chunk_count {
            return;
        }
        let idx = index as usize;
        if idx >= self.chunks.len() {
            self.chunks.resize(idx + 1, None);
        }
        self.chunks[idx] = Some(payload.to_vec());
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

/// Deterministic chaos router shared by all endpoints.
#[derive(Clone)]
struct ChaosRouterHandle {
    state: Rc<RefCell<ChaosRouterState>>,
}

impl ChaosRouterHandle {
    fn new(config: ChaosConfig, recorder: Option<PcapRecorder>) -> Self {
        Self {
            state: Rc::new(RefCell::new(ChaosRouterState::new(config, recorder))),
        }
    }

    fn advance_time(&self, time_ms: u64) {
        self.state.borrow_mut().advance_time(time_ms);
    }

    fn config(&self) -> ChaosConfig {
        self.state.borrow().config.clone()
    }

    fn schedule_to_server(&self, session: u32, packet: Packet) {
        self.state
            .borrow_mut()
            .schedule(Direction::ToServer, session, packet);
    }

    fn schedule_to_client(&self, session: u32, packet: Packet) {
        self.state
            .borrow_mut()
            .schedule(Direction::ToClient, session, packet);
    }

    fn poll_for_server(&self) -> Option<(u32, Packet)> {
        self.state.borrow_mut().pop_ready(Direction::ToServer, None)
    }

    fn poll_for_client(&self, session: u32) -> Option<Packet> {
        self.state
            .borrow_mut()
            .pop_ready(Direction::ToClient, Some(session))
            .map(|(_, packet)| packet)
    }
}

/// Shared chaos router state.
struct ChaosRouterState {
    config: ChaosConfig,
    time_ms: u64,
    rng: Lcg,
    queue: BinaryHeap<QueuedPacket>,
    wall_start: SystemTime,
    pcap: Option<PcapRecorder>,
}

impl ChaosRouterState {
    fn new(config: ChaosConfig, recorder: Option<PcapRecorder>) -> Self {
        let seed = config.seed ^ 0x9e37_79b9_7f4a_7c15;
        Self {
            config,
            time_ms: 0,
            rng: Lcg::new(seed),
            queue: BinaryHeap::new(),
            wall_start: SystemTime::now(),
            pcap: recorder,
        }
    }

    fn advance_time(&mut self, time_ms: u64) {
        self.time_ms = time_ms;
    }

    fn schedule(&mut self, direction: Direction, session: u32, packet: Packet) {
        if self.should_drop() {
            return;
        }
        if let Some(recorder) = &self.pcap {
            if let Ok(bytes) = packet.encode() {
                let (src, dst) = match direction {
                    Direction::ToServer => (chaos_client_addr(session), chaos_server_addr()),
                    Direction::ToClient => (chaos_server_addr(), chaos_client_addr(session)),
                };
                let ts = self
                    .wall_start
                    .checked_add(Duration::from_millis(self.time_ms))
                    .unwrap_or(self.wall_start);
                if let Err(err) = recorder.record_udp(src, dst, &bytes, ts) {
                    eprintln!("[chaos] failed to write pcap entry: {err}");
                }
            }
        }
        let base_delay = if self.config.jitter_ms == 0 {
            0
        } else {
            self.rng.next_u32() % (self.config.jitter_ms + 1)
        };
        let reorder_delay = if self.should_reorder() {
            if self.config.reorder_window_ms == 0 {
                TICK_INTERVAL_MS
            } else {
                u64::from(self.rng.next_u32() % (self.config.reorder_window_ms + 1))
            }
        } else {
            0
        };
        let arrival = self.time_ms + u64::from(base_delay) + reorder_delay;
        self.queue.push(QueuedPacket {
            direction,
            session,
            arrival,
            packet,
        });
    }

    fn pop_ready(
        &mut self,
        direction: Direction,
        filter_session: Option<u32>,
    ) -> Option<(u32, Packet)> {
        let mut deferred = Vec::new();
        let mut result = None;
        while let Some(pkt) = self.queue.pop() {
            if pkt.arrival > self.time_ms {
                deferred.push(pkt);
                continue;
            }
            if pkt.direction != direction {
                deferred.push(pkt);
                continue;
            }
            if let Some(session) = filter_session {
                if pkt.session != session {
                    deferred.push(pkt);
                    continue;
                }
            }
            result = Some((pkt.session, pkt.packet));
            break;
        }
        for pkt in deferred {
            self.queue.push(pkt);
        }
        result
    }

    fn should_drop(&mut self) -> bool {
        if self.config.loss_percent == 0 {
            return false;
        }
        let roll = self.rng.next_u32() % 100;
        roll < u32::from(self.config.loss_percent)
    }

    fn should_reorder(&mut self) -> bool {
        if self.config.reorder_percent == 0 {
            return false;
        }
        let roll = self.rng.next_u32() % 100;
        roll < u32::from(self.config.reorder_percent)
    }
}

fn chaos_server_addr() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 5000))
}

fn chaos_client_addr(session: u32) -> SocketAddr {
    let octet = 2 + ((session % 250) as u8);
    let port = 20000 + (session % 40000) as u16;
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(10, 0, octet, 1), port))
}

/// Direction of a scheduled packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    ToServer,
    ToClient,
}

#[derive(Debug, Clone)]
struct QueuedPacket {
    direction: Direction,
    session: u32,
    arrival: u64,
    packet: Packet,
}

impl PartialEq for QueuedPacket {
    fn eq(&self, other: &Self) -> bool {
        self.arrival == other.arrival
            && self.direction == other.direction
            && self.session == other.session
    }
}

impl Eq for QueuedPacket {}

impl PartialOrd for QueuedPacket {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for QueuedPacket {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse ordering to make BinaryHeap act as min-heap on arrival time.
        other
            .arrival
            .cmp(&self.arrival)
            .then_with(|| self.session.cmp(&other.session))
    }
}

/// Lightweight deterministic RNG (LCG).
struct Lcg {
    state: u64,
}

impl Lcg {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u32(&mut self) -> u32 {
        self.state = self
            .state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.state >> 32) as u32
    }
}

/// Loopback implementation for clients.
#[derive(Clone)]
struct LoopbackClientChannel {
    router: ChaosRouterHandle,
    session: u32,
}

impl LoopbackClientChannel {
    fn new(router: ChaosRouterHandle, session: u32) -> Self {
        Self { router, session }
    }
}

impl ClientChannel for LoopbackClientChannel {
    fn recv(&mut self) -> Result<Option<Packet>, ClientTransportError> {
        Ok(self.router.poll_for_client(self.session))
    }

    fn send(&mut self, packet: Packet) -> Result<(), ClientTransportError> {
        self.router.schedule_to_server(self.session, packet);
        Ok(())
    }
}

/// Loopback implementation for the authority.
#[derive(Clone)]
struct LoopbackAuthorityChannel {
    router: ChaosRouterHandle,
}

impl LoopbackAuthorityChannel {
    fn new(router: ChaosRouterHandle) -> Self {
        Self { router }
    }
}

impl AuthorityChannel for LoopbackAuthorityChannel {
    fn recv(&mut self) -> Result<Option<(u32, Packet)>, ServerTransportError> {
        Ok(self.router.poll_for_server())
    }

    fn send(&mut self, session_id: u32, packet: Packet) -> Result<(), ServerTransportError> {
        self.router.schedule_to_client(session_id, packet);
        Ok(())
    }
}

/// Builds connect configurations for a set of sequential session identifiers.
pub fn make_client_configs(base_cfg: &ConnectCfg, count: usize) -> Vec<ConnectCfg> {
    (0..count)
        .map(|index| {
            let session_id = base_cfg.session_id.0 + index as u32;
            let mut cfg = base_cfg.clone();
            cfg.session_id = SessionId(session_id);
            cfg
        })
        .collect()
}

/// Builds authority session definitions matching the provided clients.
pub fn make_authority_sessions(clients: usize, start_session: u32) -> Vec<AuthoritySessionConfig> {
    (0..clients)
        .map(|index| AuthoritySessionConfig {
            session_id: start_session + u32::try_from(index).expect("session fits in u32"),
            player_id: u8::try_from(index).expect("player id fits in u8"),
        })
        .collect()
}

pub fn apply_client_start_ticks(config: &mut ChaosConfig, clients: usize) {
    if config.client_start_ticks.len() < clients {
        config
            .client_start_ticks
            .extend(std::iter::repeat(0).take(clients - config.client_start_ticks.len()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontide_net_proto::{
        CapabilityFlags, ChecksumKind, FogPolicy, HelloPacket, PROTOCOL_VERSION,
    };
    use frontide_net_runtime::HandshakeCfg;
    use frontide_net_server::runtime::AuthorityHandshakeConfig;

    fn base_connect_cfg() -> ConnectCfg {
        let mut handshake = HandshakeCfg::default();
        handshake.max_window = 16;
        handshake.grace_ticks = 0;
        handshake.input_lead = 1;
        handshake.client_tag = "chaos-test".to_string();
        ConnectCfg {
            session_id: SessionId(10),
            start_tick: 0,
            input_lead: 1,
            max_window: 16,
            max_credit: 4,
            handshake,
        }
    }

    fn base_authority_cfg(sessions: Vec<AuthoritySessionConfig>) -> AuthorityConfig {
        let state_hash_interval = 60u16;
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
            max_credit: 4,
            sessions,
            handshake,
            state_hash_interval: state_hash_interval as u32,
        }
    }

    #[test]
    fn router_applies_loss_and_jitter() {
        let mut cfg = ChaosConfig::default();
        cfg.loss_percent = 100;
        cfg.jitter_ms = 10;
        let router = ChaosRouterHandle::new(cfg, None);
        let hello = HelloPacket {
            protocol_version: PROTOCOL_VERSION,
            sim_tick_rate: 20,
            command_schema_crc: 0,
            checksum_kind: ChecksumKind::Xxh3,
            fog_policy: FogPolicy::FullVisibility,
            capabilities: CapabilityFlags::NONE,
            client_nonce: 0,
            client_tag: "router-test".to_string(),
            signature: None,
        };
        router.schedule_to_server(1, Packet::Hello(hello));
        assert!(router.poll_for_server().is_none());
    }

    #[test]
    fn chaos_harness_runs_simple_scenario() {
        let mut chaos_cfg = ChaosConfig::default();
        chaos_cfg.ticks = 10;
        chaos_cfg.loss_percent = 0;
        chaos_cfg.jitter_ms = 0;
        chaos_cfg.reorder_percent = 0;
        chaos_cfg.clients = 1;

        let connect_cfgs = make_client_configs(&base_connect_cfg(), 1);
        let authority_cfg = base_authority_cfg(make_authority_sessions(1, 10));

        let stats = run(
            chaos_cfg.clone(),
            connect_cfgs,
            authority_cfg,
            ChaosInstrumentation::default(),
        )
        .expect("chaos harness executes");
        assert_eq!(stats.client_progress.len(), chaos_cfg.clients);
    }

    #[test]
    fn late_join_client_catches_up_with_snapshot() {
        let mut chaos_cfg = ChaosConfig::default();
        chaos_cfg.ticks = 180;
        chaos_cfg.clients = 2;
        chaos_cfg.loss_percent = 0;
        chaos_cfg.jitter_ms = 0;
        chaos_cfg.reorder_percent = 0;
        chaos_cfg.client_start_ticks = vec![0, 60];

        let mut base_cfg = base_connect_cfg();
        base_cfg.handshake.snapshot_interval = 20;
        let connect_cfgs = make_client_configs(&base_cfg, chaos_cfg.clients);

        let mut authority_cfg = base_authority_cfg(make_authority_sessions(
            chaos_cfg.clients,
            base_cfg.session_id.0,
        ));
        authority_cfg.handshake.snapshot_interval = 20;

        let snapshot_interval = u32::from(authority_cfg.handshake.snapshot_interval).max(1);
        let stats = run(
            chaos_cfg.clone(),
            connect_cfgs,
            authority_cfg,
            ChaosInstrumentation::default(),
        )
        .expect("chaos harness executes");
        assert_eq!(stats.client_progress.len(), chaos_cfg.clients);
        let min_expected = chaos_cfg.ticks.saturating_sub(snapshot_interval);
        assert!(
            stats
                .client_progress
                .iter()
                .all(|progress| *progress >= min_expected),
            "clients should reach tick >= {min_expected}, got {:?}",
            stats.client_progress
        );
        assert!(
            stats.snapshots_applied.len() == chaos_cfg.clients && stats.snapshots_applied[1] >= 1,
            "late joiner must apply at least one snapshot ({:?})",
            stats.snapshots_applied
        );
    }
}
