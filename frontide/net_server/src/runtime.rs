//! Transport-facing authority runtime for NSNM v1.
//!
//! This module connects the deterministic [`FrameQueue`] to a transport channel
//! that delivers NSNM packets to and from connected clients. It intentionally
//! avoids any direct socket dependencies so upper layers can select UDP,
//! QUIC, or in-process harnesses without altering the authoritative logic.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::convert::TryFrom;
use std::fmt::Debug;
use std::io::{self, ErrorKind};
use std::net::{SocketAddr, UdpSocket};

use frontide_net_proto::{
    AckRange, AckSet, CapabilityFlags, ChecksumKind, CommandBundlePacket, CommandFrame,
    DesyncPacket, FogPolicy, HelloPacket, NackRequestPacket, Packet, PacketDecodeError,
    PacketEncodeError, SnapshotPacket, WelcomePacket, WindowConfig, PROTOCOL_VERSION,
};
use frontide_sim_bridge::snapshot::{SnapshotData, SnapshotProducer};
use thiserror::Error;
use tracing::{info, warn};
use xxhash_rust::xxh3::xxh3_64;

use crate::{FrameQueue, FrameQueueConfig, IngestError, PlayerId, ResendQueue, SealedFrame};

/// Maximum UDP datagram size supported by the authority.
const UDP_MAX_DATAGRAM: usize = 64 * 1024;

/// Configuration for a single client session connected to the authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthoritySessionConfig {
    /// Session identifier advertised during the handshake.
    pub session_id: u32,
    /// Deterministic player slot assigned to the session.
    pub player_id: PlayerId,
}

/// Handshake parameters advertised by the authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityHandshakeConfig {
    /// Protocol version supported by the authority.
    pub protocol_version: u16,
    /// Simulation tick rate (Hz) enforced by the authority.
    pub sim_tick_rate: u16,
    /// CRC of the command schema expected from clients.
    pub command_schema_crc: u32,
    /// Checksum algorithm used for frame hashes.
    pub checksum_kind: ChecksumKind,
    /// Fog policy enforced for the session.
    pub fog_policy: FogPolicy,
    /// Capability bits granted by the authority.
    pub capabilities: CapabilityFlags,
    /// Required client input lead (ticks ahead of authority progress).
    pub input_lead: u8,
    /// Snapshot streaming interval (0 disables snapshots).
    pub snapshot_interval: u16,
    /// Interval in ticks at which rolling state hashes are computed (0 disables hashes).
    pub state_hash_interval: u16,
    /// Nonce mixed into handshake-derived hashes.
    pub authority_nonce: u64,
}

/// Configuration for the authoritative runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityConfig {
    /// First simulation tick the authority will broadcast.
    pub start_tick: u32,
    /// Grace ticks before sealing frames with missing submissions.
    pub grace_ticks: u32,
    /// Maximum admissible window span.
    pub max_window: u32,
    /// Maximum number of in-flight frames tracked for resend.
    pub max_credit: u32,
    /// Sessions participating in the lockstep.
    pub sessions: Vec<AuthoritySessionConfig>,
    /// Handshake parameters advertised to clients.
    pub handshake: AuthorityHandshakeConfig,
    /// Rolling state hash interval (ticks, 0 disables hashes).
    pub state_hash_interval: u32,
}

/// Trait implemented by authoritative fog filters that can redact outgoing data.
pub trait FogFilter: Debug + Send {
    /// Applies per-session filtering to an authoritative frame before broadcast.
    fn filter_frame(&mut self, session_id: u32, frame: &mut SealedFrame);

    /// Applies per-session filtering to outgoing snapshot chunks.
    fn filter_snapshot(&mut self, session_id: u32, base_tick: u32, chunks: &mut Vec<Vec<u8>>);
}

/// Packet channel abstraction for the authority.
pub trait AuthorityChannel {
    /// Receives the next `(session_id, packet)` tuple if available.
    fn recv(&mut self) -> Result<Option<(u32, Packet)>, TransportError>;
    /// Sends a packet to the specified session.
    fn send(&mut self, session_id: u32, packet: Packet) -> Result<(), TransportError>;
}

/// Errors surfaced while driving the authority transport.
#[derive(Debug, Error)]
pub enum TransportError {
    /// Authority configuration failed validation.
    #[error("invalid authority config: {0}")]
    InvalidConfig(String),
    /// The session referenced by a packet is unknown.
    #[error("unknown session {session_id}")]
    UnknownSession {
        /// Session identifier that was not registered with the authority.
        session_id: u32,
    },
    /// Packet session identifier did not match the transport envelope.
    #[error("packet session mismatch: expected {expected}, got {got}")]
    SessionMismatch {
        /// Session identifier carried by the transport envelope.
        expected: u32,
        /// Session identifier encoded inside the packet payload.
        got: u32,
    },
    /// Handshake negotiation failed.
    #[error("handshake error for session {session_id}: {reason}")]
    Handshake {
        /// Session identifier associated with the failure.
        session_id: u32,
        /// Human-readable reason for the failure.
        reason: String,
    },
    /// Client acted before completing the handshake.
    #[error("session {session_id} handshake not completed")]
    HandshakeIncomplete {
        /// Session identifier that is not yet ready.
        session_id: u32,
    },
    /// Packet serialisation failed.
    #[error("packet encode error: {0}")]
    Encode(#[from] PacketEncodeError),
    /// Packet deserialisation failed.
    #[error("packet decode error: {0}")]
    Decode(#[from] PacketDecodeError),
    /// Underlying ingest error from the frame queue.
    #[error(transparent)]
    Ingest(#[from] IngestError),
    /// I/O failure in the transport channel.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Miscellaneous transport failure.
    #[error("transport error: {0}")]
    Other(String),
}

impl TransportError {
    /// Creates an ad-hoc transport error.
    pub fn other(msg: impl Into<String>) -> Self {
        Self::Other(msg.into())
    }
}

/// UDP implementation of the authority channel.
#[derive(Debug)]
pub struct UdpAuthorityChannel {
    socket: UdpSocket,
    addr_by_session: HashMap<u32, SocketAddr>,
    session_by_addr: HashMap<SocketAddr, u32>,
    recv_buf: Vec<u8>,
}

impl UdpAuthorityChannel {
    /// Binds the authority socket and registers peer session addresses.
    pub fn new(
        bind_addr: SocketAddr,
        peers: impl IntoIterator<Item = (u32, SocketAddr)>,
    ) -> Result<Self, TransportError> {
        let socket = UdpSocket::bind(bind_addr)?;
        socket.set_nonblocking(true)?;
        let mut addr_by_session = HashMap::new();
        let mut session_by_addr = HashMap::new();
        for (session_id, addr) in peers {
            if addr_by_session.insert(session_id, addr).is_some() {
                return Err(TransportError::InvalidConfig(format!(
                    "duplicate session id {} in UDP channel config",
                    session_id
                )));
            }
            if session_by_addr.insert(addr, session_id).is_some() {
                return Err(TransportError::InvalidConfig(format!(
                    "duplicate address {} in UDP channel config",
                    addr
                )));
            }
        }
        Ok(Self {
            socket,
            addr_by_session,
            session_by_addr,
            recv_buf: vec![0; UDP_MAX_DATAGRAM],
        })
    }

    /// Returns the bound socket address for the authority runtime.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// Returns the registered peer address for a session, if available.
    pub fn peer_addr(&self, session_id: u32) -> Option<SocketAddr> {
        self.addr_by_session.get(&session_id).copied()
    }
}

impl AuthorityChannel for UdpAuthorityChannel {
    fn recv(&mut self) -> Result<Option<(u32, Packet)>, TransportError> {
        loop {
            match self.socket.recv_from(&mut self.recv_buf) {
                Ok((len, addr)) => {
                    let Some(&session_id) = self.session_by_addr.get(&addr) else {
                        continue;
                    };
                    let packet = Packet::decode(&self.recv_buf[..len])?;
                    return Ok(Some((session_id, packet)));
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => return Ok(None),
                Err(err) => return Err(TransportError::Io(err)),
            }
        }
    }

    fn send(&mut self, session_id: u32, packet: Packet) -> Result<(), TransportError> {
        let addr = self
            .addr_by_session
            .get(&session_id)
            .copied()
            .ok_or(TransportError::UnknownSession { session_id })?;
        let bytes = packet.encode()?;
        self.socket.send_to(&bytes, addr)?;
        Ok(())
    }
}

/// Authoritative runtime that integrates [`FrameQueue`] with an outbound channel.
#[derive(Debug)]
pub struct AuthorityRuntime<C: AuthorityChannel> {
    frame_queue: FrameQueue,
    resend_queue: ResendQueue,
    channel: C,
    sessions: HashMap<u32, SessionState>,
    handshake: AuthorityHandshakeConfig,
    window_config: WindowConfig,
    snapshot_source: Option<Box<dyn SnapshotProducer>>,
    fog_filter: Option<Box<dyn FogFilter>>,
    snapshot_interval: u16,
    state_hash_interval: u32,
    next_snapshot_id: u32,
    latest_snapshot: Option<SnapshotRecord>,
    last_snapshot_tick: u32,
    pending_snapshot_data: Option<SnapshotData>,
    state_hash_history: BTreeMap<u32, u64>,
    reported_desyncs: HashMap<u32, u32>,
}

#[derive(Debug)]
struct SessionState {
    player_id: PlayerId,
    last_ack: AckSet,
    handshake_complete: bool,
    last_snapshot_sent: Option<u32>,
}

#[derive(Debug, Clone)]
struct SnapshotRecord {
    snapshot_id: u32,
    base_tick: u32,
    chunks: Vec<Vec<u8>>,
}

/// Snapshot of authority runtime statistics for tooling/telemetry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityStats {
    /// Latest authoritative tick sealed by the runtime.
    pub progress_tick: u32,
    /// Lowest admissible tick in the sliding window.
    pub window_min: u32,
    /// Highest admissible tick in the sliding window.
    pub window_max: u32,
    /// Number of sessions that completed the handshake.
    pub ready_sessions: usize,
    /// Total registered session count.
    pub session_count: usize,
    /// Number of pending resend batches queued for delivery.
    pub resend_queue_depth: usize,
}

/// Maximum number of state-hash records retained for client verification.
const STATE_HASH_HISTORY_LIMIT: usize = 64;

impl<C: AuthorityChannel> AuthorityRuntime<C> {
    /// Constructs a new authority runtime without snapshot support.
    pub fn new(config: AuthorityConfig, channel: C) -> Result<Self, TransportError> {
        Self::with_snapshot_producer(config, channel, None)
    }

    /// Constructs a new authority runtime with an optional snapshot producer.
    pub fn with_snapshot_producer(
        config: AuthorityConfig,
        channel: C,
        snapshot_source: Option<Box<dyn SnapshotProducer>>,
    ) -> Result<Self, TransportError> {
        Self::with_snapshot_and_fog(config, channel, snapshot_source, None)
    }

    /// Constructs a new authority runtime with snapshot support and optional fog filtering.
    pub fn with_snapshot_and_fog(
        config: AuthorityConfig,
        channel: C,
        snapshot_source: Option<Box<dyn SnapshotProducer>>,
        fog_filter: Option<Box<dyn FogFilter>>,
    ) -> Result<Self, TransportError> {
        let AuthorityConfig {
            start_tick,
            grace_ticks,
            max_window,
            max_credit,
            sessions: session_configs,
            handshake,
            state_hash_interval,
        } = config;
        let player_count = session_configs.len();
        if player_count == 0 {
            return Err(TransportError::InvalidConfig(
                "authority requires at least one player".to_string(),
            ));
        }

        let mut seen_sessions = HashSet::new();
        let mut seen_players = HashSet::new();
        for session in &session_configs {
            if !seen_sessions.insert(session.session_id) {
                return Err(TransportError::InvalidConfig(format!(
                    "duplicate session id {}",
                    session.session_id
                )));
            }
            if !seen_players.insert(session.player_id) {
                return Err(TransportError::InvalidConfig(format!(
                    "duplicate player id {}",
                    session.player_id
                )));
            }
            if usize::from(session.player_id) >= player_count {
                return Err(TransportError::InvalidConfig(format!(
                    "player id {} out of range for {} configured players",
                    session.player_id, player_count
                )));
            }
        }

        if handshake.protocol_version != PROTOCOL_VERSION {
            return Err(TransportError::InvalidConfig(format!(
                "handshake protocol version {} incompatible with build ({})",
                handshake.protocol_version, PROTOCOL_VERSION
            )));
        }

        if handshake.fog_policy == FogPolicy::FogSecure && fog_filter.is_none() {
            return Err(TransportError::InvalidConfig(
                "fog-secure policy requires a fog filter".to_string(),
            ));
        }

        let max_window_u16 = u16::try_from(max_window).map_err(|_| {
            TransportError::InvalidConfig(format!(
                "max_window {} exceeds protocol limit {}",
                max_window,
                u16::MAX
            ))
        })?;
        let grace_u16 = u16::try_from(grace_ticks).map_err(|_| {
            TransportError::InvalidConfig(format!(
                "grace_ticks {} exceeds protocol limit {}",
                grace_ticks,
                u16::MAX
            ))
        })?;

        let queue_cfg = FrameQueueConfig::new(player_count, grace_ticks, max_window, max_credit);
        let mut sessions = HashMap::new();
        for session in session_configs {
            sessions.insert(
                session.session_id,
                SessionState {
                    player_id: session.player_id,
                    last_ack: AckSet::default(),
                    handshake_complete: false,
                    last_snapshot_sent: None,
                },
            );
        }

        let mut handshake = handshake;
        let window_config = WindowConfig::new(max_window_u16, grace_u16, handshake.input_lead);
        let snapshot_interval = handshake.snapshot_interval;
        let final_state_hash_interval = if snapshot_source.is_some() {
            let handshake_interval = u32::from(handshake.state_hash_interval);
            if handshake_interval != 0 {
                handshake_interval
            } else {
                state_hash_interval
            }
        } else {
            0
        };
        handshake.state_hash_interval = final_state_hash_interval.min(u32::from(u16::MAX)) as u16;

        Ok(Self {
            frame_queue: FrameQueue::new(start_tick, queue_cfg),
            resend_queue: ResendQueue::new(),
            channel,
            sessions,
            handshake,
            window_config,
            snapshot_source,
            fog_filter,
            snapshot_interval,
            state_hash_interval: final_state_hash_interval,
            next_snapshot_id: 1,
            latest_snapshot: None,
            last_snapshot_tick: start_tick,
            pending_snapshot_data: None,
            state_hash_history: BTreeMap::new(),
            reported_desyncs: HashMap::new(),
        })
    }

    /// Returns the number of registered sessions.
    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    /// Returns the number of sessions that have completed the handshake.
    pub fn ready_sessions(&self) -> usize {
        self.sessions
            .values()
            .filter(|session| session.handshake_complete)
            .count()
    }

    /// Returns aggregated runtime statistics for tooling/telemetry.
    pub fn stats(&self) -> AuthorityStats {
        let (window_min, window_max) = self.frame_queue.window_bounds();
        AuthorityStats {
            progress_tick: self.frame_queue.progress_tick(),
            window_min,
            window_max,
            ready_sessions: self.ready_sessions(),
            session_count: self.session_count(),
            resend_queue_depth: self.resend_queue.len(),
        }
    }

    /// Processes incoming packets from the channel.
    pub fn poll_incoming(&mut self) -> Result<(), TransportError> {
        while let Some((session_id, packet)) = self.channel.recv()? {
            match packet {
                Packet::Hello(hello) => {
                    self.handle_hello(session_id, hello)?;
                }
                Packet::CommandBundle(bundle) => {
                    self.handle_command_bundle(session_id, bundle)?;
                }
                Packet::NackRequest(nack) => {
                    self.handle_nack(session_id, nack)?;
                }
                Packet::Welcome(_)
                | Packet::AuthoritativeFrame(_)
                | Packet::Snapshot(_)
                | Packet::Desync(_) => {
                    // TODO: handle handshake/snapshot flows in later milestones.
                }
            }
        }
        Ok(())
    }

    fn handle_hello(
        &mut self,
        envelope_session: u32,
        packet: HelloPacket,
    ) -> Result<(), TransportError> {
        let handshake = self.handshake.clone();
        let window_config = self.window_config;

        let mismatched = |reason: String| TransportError::Handshake {
            session_id: envelope_session,
            reason,
        };

        if packet.protocol_version != handshake.protocol_version {
            return Err(mismatched(format!(
                "protocol mismatch: expected {}, got {}",
                handshake.protocol_version, packet.protocol_version
            )));
        }
        if packet.sim_tick_rate != handshake.sim_tick_rate {
            return Err(mismatched(format!(
                "tick-rate mismatch: expected {}, got {}",
                handshake.sim_tick_rate, packet.sim_tick_rate
            )));
        }
        if packet.command_schema_crc != handshake.command_schema_crc {
            return Err(mismatched(format!(
                "command schema mismatch: expected {:#010x}, got {:#010x}",
                handshake.command_schema_crc, packet.command_schema_crc
            )));
        }
        if packet.checksum_kind != handshake.checksum_kind {
            return Err(mismatched(format!(
                "checksum mismatch: expected {:?}, got {:?}",
                handshake.checksum_kind, packet.checksum_kind
            )));
        }
        if packet.fog_policy != handshake.fog_policy {
            return Err(mismatched(format!(
                "fog policy mismatch: expected {:?}, got {:?}",
                handshake.fog_policy, packet.fog_policy
            )));
        }
        if !packet.capabilities.contains(handshake.capabilities) {
            return Err(mismatched(format!(
                "capability mismatch: required {:#010x}, got {:#010x}",
                handshake.capabilities.bits(),
                packet.capabilities.bits()
            )));
        }

        let player_id = {
            let session = self.session_mut(envelope_session)?;
            session.player_id
        };

        let welcome = WelcomePacket {
            protocol_version: handshake.protocol_version,
            session_id: envelope_session,
            assigned_player: player_id,
            sim_tick_rate: handshake.sim_tick_rate,
            command_schema_crc: handshake.command_schema_crc,
            checksum_kind: handshake.checksum_kind,
            fog_policy: handshake.fog_policy,
            capabilities: handshake.capabilities,
            window: window_config,
            authority_nonce: handshake.authority_nonce,
            snapshot_interval: handshake.snapshot_interval,
            state_hash_interval: handshake.state_hash_interval,
            signature: None,
        };
        self.channel
            .send(envelope_session, Packet::Welcome(welcome))?;
        if let Some(session) = self.sessions.get_mut(&envelope_session) {
            session.handshake_complete = true;
            session.last_snapshot_sent = None;
        }
        self.reported_desyncs.remove(&envelope_session);
        self.send_snapshot_to_session(envelope_session)?;
        Ok(())
    }

    fn handle_command_bundle(
        &mut self,
        envelope_session: u32,
        bundle: CommandBundlePacket,
    ) -> Result<(), TransportError> {
        if bundle.session_id != envelope_session {
            return Err(TransportError::SessionMismatch {
                expected: envelope_session,
                got: bundle.session_id,
            });
        }
        let ack_set = bundle.ack_set.clone();
        info!(
            session = envelope_session,
            frames = bundle.frames.len(),
            ack_ranges = ack_set.len(),
            state_hash = bundle
                .state_hash
                .map(|hash| format!("{hash:016x}"))
                .as_deref()
                .unwrap_or("-"),
            "received command bundle"
        );
        let player_id = {
            let session = self.session_mut(envelope_session)?;
            if !session.handshake_complete {
                return Err(TransportError::HandshakeIncomplete {
                    session_id: envelope_session,
                });
            }
            session.last_ack = ack_set.clone();
            session.player_id
        };
        if !ack_set.ranges().is_empty() {
            let progress = self.frame_queue.progress_tick();
            let mut clamped_any = false;
            let mut prune_ticks = Vec::new();
            for range in ack_set.ranges() {
                if range.start > progress {
                    clamped_any = true;
                    continue;
                }
                let end = range.end.min(progress);
                if end < range.start {
                    clamped_any = true;
                    continue;
                }
                if end != range.end {
                    clamped_any = true;
                }
                for tick in range.start..=end {
                    let all_acknowledged = self.sessions.iter().all(|(_, session)| {
                        session
                            .last_ack
                            .ranges()
                            .iter()
                            .any(|r| tick >= r.start && tick <= r.end)
                    });
                    if all_acknowledged {
                        prune_ticks.push(tick);
                    }
                }
            }
            if !prune_ticks.is_empty() {
                prune_ticks.sort_unstable();
                prune_ticks.dedup();
                let mut ranges = Vec::new();
                let mut start = prune_ticks[0];
                let mut prev = start;
                for &tick in prune_ticks.iter().skip(1) {
                    if tick == prev + 1 {
                        prev = tick;
                        continue;
                    }
                    ranges.push(AckRange::new(start, prev).expect("valid ack range"));
                    start = tick;
                    prev = tick;
                }
                ranges.push(AckRange::new(start, prev).expect("valid ack range"));
                let pruned = AckSet::new(ranges).unwrap_or_default();
                if !pruned.ranges().is_empty() {
                    self.frame_queue.prune_resend_cache(&pruned);
                }
            }
            if clamped_any {
                tracing::warn!(
                    session = envelope_session,
                    ack_high = ack_set.highest_tick().unwrap_or(0),
                    progress,
                    "received ack beyond authoritative progress; ignoring excess range"
                );
            }
        }
        if let Some(reported_hash) = bundle.state_hash {
            if let Some(hash_tick) = ack_set.highest_tick() {
                self.verify_state_hash(envelope_session, player_id, hash_tick, reported_hash)?;
            }
        }
        for CommandFrame { tick, payload } in bundle.frames {
            info!(
                session = envelope_session,
                player = player_id,
                tick,
                bytes = payload.len(),
                "command frame payload received"
            );
            self.frame_queue.ingest_command(player_id, tick, payload)?;
            info!(
                session = envelope_session,
                player = player_id,
                tick,
                "ingested command frame"
            );
        }
        Ok(())
    }

    fn handle_nack(
        &mut self,
        envelope_session: u32,
        packet: NackRequestPacket,
    ) -> Result<(), TransportError> {
        if packet.session_id != envelope_session {
            return Err(TransportError::SessionMismatch {
                expected: envelope_session,
                got: packet.session_id,
            });
        }
        if !self.session_mut(envelope_session)?.handshake_complete {
            return Err(TransportError::HandshakeIncomplete {
                session_id: envelope_session,
            });
        }
        self.resend_queue.ingest_nack(&self.frame_queue, &packet);
        Ok(())
    }

    fn session_mut(&mut self, session_id: u32) -> Result<&mut SessionState, TransportError> {
        self.sessions
            .get_mut(&session_id)
            .ok_or(TransportError::UnknownSession { session_id })
    }

    /// Seals ready frames and broadcasts them to all connected sessions.
    pub fn broadcast(&mut self, authority_tick: u32) -> Result<(), TransportError> {
        let mut frames = self.seal_ready_frames(authority_tick);
        self.annotate_frames_with_state_hash(&mut frames)?;
        self.broadcast_sealed_frames(&mut frames)?;
        self.finalize_broadcast()
    }

    /// Seals ready frames without broadcasting them.
    pub fn seal_ready_frames(&mut self, authority_tick: u32) -> Vec<SealedFrame> {
        self.frame_queue.seal_ready_frames(authority_tick)
    }

    /// Broadcasts a set of pre-sealed frames to all connected sessions.
    pub fn broadcast_sealed_frames(
        &mut self,
        frames: &mut [SealedFrame],
    ) -> Result<(), TransportError> {
        self.annotate_frames_with_state_hash(frames)?;
        for frame in frames {
            self.broadcast_frame(frame.clone())?;
        }
        Ok(())
    }

    /// Finalises a broadcast round (snapshots/resends).
    pub fn finalize_broadcast(&mut self) -> Result<(), TransportError> {
        self.maybe_capture_snapshot()?;
        self.flush_resends()
    }

    fn annotate_frames_with_state_hash(
        &mut self,
        frames: &mut [SealedFrame],
    ) -> Result<(), TransportError> {
        if self.state_hash_interval == 0 {
            return Ok(());
        }
        for frame in frames.iter_mut() {
            if frame.tick == 0 || frame.tick % self.state_hash_interval != 0 {
                continue;
            }
            if let Some(hash) = frame.state_hash {
                self.record_state_hash(frame.tick, hash);
                continue;
            }
            if let Some(hash) = self.state_hash_history.get(&frame.tick).copied() {
                frame.state_hash = Some(hash);
                continue;
            }
            if let Some(hash) = self.frame_queue.state_hash(frame.tick) {
                frame.state_hash = Some(hash);
                self.record_state_hash(frame.tick, hash);
                continue;
            }
            if let Some(hash) = self.compute_state_hash(frame.tick)? {
                frame.state_hash = Some(hash);
                self.frame_queue.set_state_hash(frame.tick, Some(hash));
            }
        }
        Ok(())
    }

    fn maybe_capture_snapshot(&mut self) -> Result<(), TransportError> {
        let interval = self.snapshot_interval;
        if interval == 0 {
            self.pending_snapshot_data = None;
            return Ok(());
        }
        let progress = self.frame_queue.progress_tick();
        if progress == 0 || progress == self.last_snapshot_tick {
            return Ok(());
        }
        let interval_u32 = u32::from(interval);
        if progress % interval_u32 != 0 {
            return Ok(());
        }

        let data = if let Some(data) = self.pending_snapshot_data.take() {
            if data.base_tick == progress {
                Some(data)
            } else {
                self.pending_snapshot_data = Some(data);
                self.capture_snapshot_data(progress)?
            }
        } else {
            self.capture_snapshot_data(progress)?
        };

        if let Some(data) = data {
            self.ingest_snapshot_data(progress, data)
        } else {
            Ok(())
        }
    }

    fn send_snapshot_to_session(&mut self, session_id: u32) -> Result<(), TransportError> {
        let Some(record) = self.latest_snapshot.clone() else {
            return Ok(());
        };
        self.send_snapshot_with_record(session_id, &record)
    }

    fn send_snapshot_with_record(
        &mut self,
        session_id: u32,
        record: &SnapshotRecord,
    ) -> Result<(), TransportError> {
        let Some(session) = self.sessions.get_mut(&session_id) else {
            return Err(TransportError::UnknownSession { session_id });
        };
        if !session.handshake_complete {
            return Ok(());
        }
        if session.last_snapshot_sent == Some(record.snapshot_id) {
            return Ok(());
        }
        session.last_snapshot_sent = Some(record.snapshot_id);
        let mut chunks = record.chunks.clone();
        self.maybe_filter_snapshot(session_id, record.base_tick, &mut chunks);
        let chunk_count = u16::try_from(chunks.len()).map_err(|_| {
            TransportError::other("snapshot contained too many chunks for protocol")
        })?;

        for (index, chunk) in chunks.into_iter().enumerate() {
            let packet = SnapshotPacket {
                session_id,
                snapshot_id: record.snapshot_id,
                base_tick: record.base_tick,
                chunk_index: u16::try_from(index)
                    .map_err(|_| TransportError::other("snapshot chunk index overflow"))?,
                chunk_count,
                payload: chunk,
            };
            self.channel.send(session_id, Packet::Snapshot(packet))?;
        }

        let frames = self.frame_queue.frames_since(record.base_tick);
        self.resend_queue.enqueue_frames(session_id, frames);
        Ok(())
    }

    fn capture_snapshot_data(&mut self, tick: u32) -> Result<Option<SnapshotData>, TransportError> {
        let Some(producer) = self.snapshot_source.as_mut() else {
            return Ok(None);
        };
        let data = producer
            .capture_snapshot(tick)
            .map_err(|err| TransportError::other(err.to_string()))?;
        if data.chunks.is_empty() {
            return Ok(None);
        }
        Ok(Some(data))
    }

    fn should_apply_fog_filter(&self) -> bool {
        matches!(self.handshake.fog_policy, FogPolicy::FogSecure)
    }

    fn maybe_filter_frame(&mut self, session_id: u32, frame: &mut SealedFrame) {
        if self.should_apply_fog_filter() {
            if let Some(filter) = self.fog_filter.as_deref_mut() {
                filter.filter_frame(session_id, frame);
            }
        }
    }

    fn maybe_filter_snapshot(
        &mut self,
        session_id: u32,
        base_tick: u32,
        chunks: &mut Vec<Vec<u8>>,
    ) {
        if self.should_apply_fog_filter() {
            if let Some(filter) = self.fog_filter.as_deref_mut() {
                filter.filter_snapshot(session_id, base_tick, chunks);
            }
        }
    }

    fn ingest_snapshot_data(
        &mut self,
        progress: u32,
        data: SnapshotData,
    ) -> Result<(), TransportError> {
        let snapshot_id = self.next_snapshot_id;
        self.next_snapshot_id = self.next_snapshot_id.wrapping_add(1);
        let record = SnapshotRecord {
            snapshot_id,
            base_tick: data.base_tick,
            chunks: data.chunks,
        };

        let session_ids: Vec<u32> = self.sessions.keys().copied().collect();
        for session_id in session_ids {
            self.send_snapshot_with_record(session_id, &record)?;
        }

        self.latest_snapshot = Some(record);
        self.last_snapshot_tick = progress;
        Ok(())
    }

    fn compute_state_hash(&mut self, tick: u32) -> Result<Option<u64>, TransportError> {
        if let Some(&hash) = self.state_hash_history.get(&tick) {
            return Ok(Some(hash));
        }

        let data = if let Some(cached) = self
            .pending_snapshot_data
            .as_ref()
            .filter(|cached| cached.base_tick == tick)
            .cloned()
        {
            cached
        } else if let Some(data) = self.capture_snapshot_data(tick)? {
            data
        } else {
            return Ok(None);
        };

        let total_len: usize = data.chunks.iter().map(|chunk| chunk.len()).sum();
        let mut buffer = Vec::with_capacity(total_len);
        for chunk in &data.chunks {
            buffer.extend_from_slice(chunk);
        }
        let hash = xxh3_64(&buffer);

        if self.snapshot_interval > 0 && tick % u32::from(self.snapshot_interval) == 0 {
            self.pending_snapshot_data = Some(data.clone());
        }

        self.record_state_hash(tick, hash);
        Ok(Some(hash))
    }

    fn record_state_hash(&mut self, tick: u32, hash: u64) {
        self.state_hash_history.insert(tick, hash);
        while self.state_hash_history.len() > STATE_HASH_HISTORY_LIMIT {
            if let Some(oldest) = self.state_hash_history.keys().next().copied() {
                self.state_hash_history.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn verify_state_hash(
        &mut self,
        session_id: u32,
        player_id: PlayerId,
        tick: u32,
        reported_hash: u64,
    ) -> Result<(), TransportError> {
        if self.state_hash_interval == 0 || tick == 0 {
            return Ok(());
        }
        if tick % self.state_hash_interval != 0 {
            return Ok(());
        }

        let expected = if let Some(hash) = self.state_hash_history.get(&tick).copied() {
            hash
        } else if let Some(hash) = self.frame_queue.state_hash(tick) {
            self.record_state_hash(tick, hash);
            hash
        } else if let Some(hash) = self.compute_state_hash(tick)? {
            self.frame_queue.set_state_hash(tick, Some(hash));
            hash
        } else {
            return Ok(());
        };

        if expected != reported_hash {
            warn!(
                session = session_id,
                player = player_id,
                tick,
                expected = format_args!("{expected:016x}"),
                reported = format_args!("{reported_hash:016x}"),
                "state hash mismatch"
            );
            let previously_reported = self
                .reported_desyncs
                .get(&session_id)
                .copied()
                .filter(|prev| *prev == tick);
            if previously_reported.is_none() {
                self.reported_desyncs.insert(session_id, tick);
                let packet = DesyncPacket {
                    session_id,
                    tick,
                    expected_hash: expected,
                    reported_hash,
                    offenders: vec![player_id],
                };
                self.channel.send(session_id, Packet::Desync(packet))?;
            }
        } else if let Some(prev_tick) = self.reported_desyncs.get(&session_id).copied() {
            if prev_tick == tick {
                self.reported_desyncs.remove(&session_id);
            }
        }
        Ok(())
    }

    fn broadcast_frame(&mut self, frame: SealedFrame) -> Result<(), TransportError> {
        let (window_min, window_max) = self.frame_queue.window_bounds();
        let ready_sessions: Vec<u32> = self
            .sessions
            .iter()
            .filter_map(|(&session_id, session)| {
                if session.handshake_complete {
                    Some(session_id)
                } else {
                    None
                }
            })
            .collect();
        for session_id in ready_sessions {
            let mut filtered = frame.clone();
            self.maybe_filter_frame(session_id, &mut filtered);
            let packet =
                filtered.into_packet(session_id, window_min, window_max, 0, AckSet::default());
            self.channel
                .send(session_id, Packet::AuthoritativeFrame(packet))?;
        }
        Ok(())
    }

    fn flush_resends(&mut self) -> Result<(), TransportError> {
        let (window_min, window_max) = self.frame_queue.window_bounds();
        for resend in self.resend_queue.poll_resends() {
            let session_ready = self
                .sessions
                .get(&resend.session_id)
                .map(|session| session.handshake_complete)
                .unwrap_or(false);
            if !session_ready {
                continue;
            }
            for frame in resend.frames {
                let mut filtered = frame;
                self.maybe_filter_frame(resend.session_id, &mut filtered);
                let packet = filtered.into_packet(
                    resend.session_id,
                    window_min,
                    window_max,
                    0,
                    AckSet::default(),
                );
                self.channel
                    .send(resend.session_id, Packet::AuthoritativeFrame(packet))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::{HashMap, VecDeque};
    use std::rc::Rc;

    use frontide_net_runtime::{
        transport::{ClientChannel, ClientEndpoint, TransportError as ClientTransportError},
        ConnectCfg, HandshakeCfg, SessionId,
    };
    use frontide_sim_bridge::snapshot::{SnapshotCaptureError, SnapshotData, SnapshotProducer};

    fn hello_packet() -> HelloPacket {
        HelloPacket {
            protocol_version: PROTOCOL_VERSION,
            sim_tick_rate: 20,
            command_schema_crc: 0,
            checksum_kind: ChecksumKind::Xxh3,
            fog_policy: FogPolicy::FullVisibility,
            capabilities: CapabilityFlags::NONE,
            client_nonce: 0,
            client_tag: "test-client".to_string(),
            signature: None,
        }
    }

    fn default_cfg() -> ConnectCfg {
        let mut handshake = HandshakeCfg::default();
        handshake.max_window = 32;
        handshake.grace_ticks = 0;
        handshake.input_lead = 1;
        handshake.client_tag = "loopback-client".to_string();
        ConnectCfg {
            session_id: SessionId(7),
            start_tick: 0,
            input_lead: 0,
            max_window: 16,
            max_credit: 4,
            handshake,
        }
    }

    #[derive(Default)]
    struct LoopbackState {
        to_server: VecDeque<(u32, Packet)>,
        to_client: HashMap<u32, VecDeque<Packet>>,
    }

    #[derive(Clone, Default)]
    struct LoopbackClientChannel {
        state: Rc<RefCell<LoopbackState>>,
        session_id: u32,
    }

    impl ClientChannel for LoopbackClientChannel {
        fn recv(&mut self) -> Result<Option<Packet>, ClientTransportError> {
            let mut state = self.state.borrow_mut();
            let queue = state.to_client.entry(self.session_id).or_default();
            Ok(queue.pop_front())
        }

        fn send(&mut self, packet: Packet) -> Result<(), ClientTransportError> {
            self.state
                .borrow_mut()
                .to_server
                .push_back((self.session_id, packet));
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct LoopbackAuthorityChannel {
        state: Rc<RefCell<LoopbackState>>,
    }

    impl AuthorityChannel for LoopbackAuthorityChannel {
        fn recv(&mut self) -> Result<Option<(u32, Packet)>, TransportError> {
            Ok(self.state.borrow_mut().to_server.pop_front())
        }

        fn send(&mut self, session_id: u32, packet: Packet) -> Result<(), TransportError> {
            let mut state = self.state.borrow_mut();
            state
                .to_client
                .entry(session_id)
                .or_default()
                .push_back(packet);
            Ok(())
        }
    }

    #[derive(Default, Debug)]
    struct MockChannelState {
        inbound: VecDeque<(u32, Packet)>,
        outbound: Vec<(u32, Packet)>,
    }

    #[derive(Clone, Default, Debug)]
    struct MockChannel {
        state: Rc<RefCell<MockChannelState>>,
    }

    impl MockChannel {
        fn state(&self) -> Rc<RefCell<MockChannelState>> {
            self.state.clone()
        }
    }

    impl AuthorityChannel for MockChannel {
        fn recv(&mut self) -> Result<Option<(u32, Packet)>, TransportError> {
            Ok(self.state.borrow_mut().inbound.pop_front())
        }

        fn send(&mut self, session_id: u32, packet: Packet) -> Result<(), TransportError> {
            self.state.borrow_mut().outbound.push((session_id, packet));
            Ok(())
        }
    }

    fn base_config() -> AuthorityConfig {
        AuthorityConfig {
            start_tick: 0,
            grace_ticks: 0,
            max_window: 32,
            max_credit: 8,
            sessions: vec![AuthoritySessionConfig {
                session_id: 7,
                player_id: 0,
            }],
            handshake: AuthorityHandshakeConfig {
                protocol_version: PROTOCOL_VERSION,
                sim_tick_rate: 20,
                command_schema_crc: 0,
                checksum_kind: ChecksumKind::Xxh3,
                fog_policy: FogPolicy::FullVisibility,
                capabilities: CapabilityFlags::NONE,
                input_lead: 1,
                snapshot_interval: 0,
                state_hash_interval: 0,
                authority_nonce: 99,
            },
            state_hash_interval: 0,
        }
    }

    fn command_bundle(session: u32, tick: u32) -> CommandBundlePacket {
        CommandBundlePacket {
            session_id: session,
            ack_set: AckSet::default(),
            state_hash: None,
            frames: vec![CommandFrame {
                tick,
                payload: vec![1, 2, 3],
            }],
        }
    }

    #[test]
    fn broadcasts_authoritative_frame() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut runtime = AuthorityRuntime::new(base_config(), channel).expect("runtime");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::Hello(hello_packet())));
        runtime.poll_incoming().expect("hello");
        state.borrow_mut().outbound.clear();

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 1))));

        runtime.poll_incoming().expect("poll");
        runtime.broadcast(1).expect("broadcast");

        let outbound = state.borrow().outbound.clone();
        assert_eq!(outbound.len(), 1);
        match &outbound[0] {
            (session, Packet::AuthoritativeFrame(frame)) => {
                assert_eq!(*session, 7);
                assert_eq!(frame.frame_tick, 1);
            }
            other => panic!("unexpected outbound packet: {other:?}"),
        }
    }

    #[test]
    fn handshake_rejects_protocol_mismatch() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut runtime = AuthorityRuntime::new(base_config(), channel).expect("runtime");

        let mut hello = hello_packet();
        hello.protocol_version = PROTOCOL_VERSION + 1;
        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::Hello(hello)));

        let err = runtime.poll_incoming().expect_err("handshake should fail");
        match err {
            TransportError::Handshake { session_id, reason } => {
                assert_eq!(session_id, 7);
                assert!(reason.contains("protocol"));
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn command_before_handshake_is_rejected() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut runtime = AuthorityRuntime::new(base_config(), channel).expect("runtime");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 1))));

        let err = runtime.poll_incoming().expect_err("command should fail");
        assert!(matches!(
            err,
            TransportError::HandshakeIncomplete { session_id: 7 }
        ));
    }

    #[test]
    fn unknown_session_packet_is_rejected() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut runtime = AuthorityRuntime::new(base_config(), channel).expect("runtime");

        state
            .borrow_mut()
            .inbound
            .push_back((999, Packet::Hello(hello_packet())));

        let err = runtime
            .poll_incoming()
            .expect_err("unknown session should fail");
        assert!(matches!(
            err,
            TransportError::UnknownSession { session_id: 999 }
        ));
    }

    #[derive(Default, Debug)]
    struct TestSnapshotProducer;

    impl SnapshotProducer for TestSnapshotProducer {
        fn capture_snapshot(
            &mut self,
            base_tick: u32,
        ) -> Result<SnapshotData, SnapshotCaptureError> {
            Ok(SnapshotData {
                base_tick,
                chunks: vec![vec![base_tick as u8]],
            })
        }
    }

    #[derive(Default, Debug)]
    struct SessionMarkerFogFilter;

    impl FogFilter for SessionMarkerFogFilter {
        fn filter_frame(&mut self, session_id: u32, frame: &mut SealedFrame) {
            let marker = u8::try_from(session_id).unwrap_or(u8::MAX);
            for command in &mut frame.commands {
                command.payload.push(marker);
            }
        }

        fn filter_snapshot(&mut self, session_id: u32, _base_tick: u32, chunks: &mut Vec<Vec<u8>>) {
            let marker = u8::try_from(session_id).unwrap_or(u8::MAX);
            for chunk in chunks {
                chunk.push(marker);
            }
        }
    }

    #[test]
    fn fog_secure_requires_filter() {
        let channel = MockChannel::default();
        let mut config = base_config();
        config.handshake.fog_policy = FogPolicy::FogSecure;
        config.handshake.capabilities = CapabilityFlags::FOG_SECURE;
        let err = AuthorityRuntime::with_snapshot_and_fog(config, channel, None, None)
            .expect_err("fog-secure w/out filter must fail");
        match err {
            TransportError::InvalidConfig(reason) => {
                assert!(reason.contains("fog-secure"));
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn fog_filter_applies_to_frames_per_session() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut config = base_config();
        config.handshake.fog_policy = FogPolicy::FogSecure;
        config.handshake.capabilities = CapabilityFlags::FOG_SECURE;
        let mut runtime = AuthorityRuntime::with_snapshot_and_fog(
            config,
            channel,
            None,
            Some(Box::new(SessionMarkerFogFilter::default())),
        )
        .expect("runtime");

        let mut hello = hello_packet();
        hello.fog_policy = FogPolicy::FogSecure;
        hello.capabilities = CapabilityFlags::FOG_SECURE;
        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::Hello(hello)));
        runtime.poll_incoming().expect("hello");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 1))));
        runtime.poll_incoming().expect("command tick 1");
        runtime.broadcast(1).expect("broadcast");

        let outbound = state.borrow().outbound.clone();
        let mut frames: Vec<_> = outbound
            .iter()
            .filter_map(|(_, packet)| match packet {
                Packet::AuthoritativeFrame(frame) => Some(frame.clone()),
                _ => None,
            })
            .collect();
        assert!(
            !frames.is_empty(),
            "expected at least one authoritative frame"
        );
        let frame = frames.pop().expect("frame");
        assert_eq!(frame.commands.len(), 1);
        assert_eq!(frame.commands[0].payload.last().copied(), Some(7));
    }

    #[test]
    fn fog_filter_applies_to_snapshots() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut config = base_config();
        config.handshake.snapshot_interval = 1;
        config.handshake.fog_policy = FogPolicy::FogSecure;
        config.handshake.capabilities = CapabilityFlags::FOG_SECURE;
        let mut runtime = AuthorityRuntime::with_snapshot_and_fog(
            config,
            channel,
            Some(Box::new(TestSnapshotProducer::default())),
            Some(Box::new(SessionMarkerFogFilter::default())),
        )
        .expect("runtime");

        let mut hello = hello_packet();
        hello.fog_policy = FogPolicy::FogSecure;
        hello.capabilities = CapabilityFlags::FOG_SECURE;
        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::Hello(hello)));
        runtime.poll_incoming().expect("hello");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 1))));
        runtime.poll_incoming().expect("command");
        runtime.broadcast(1).expect("broadcast");

        let outbound = state.borrow().outbound.clone();
        assert!(
            outbound
                .iter()
                .any(|(_, packet)| matches!(packet, Packet::Snapshot(_))),
            "expected snapshot packet"
        );
        let snapshot_payloads: Vec<Vec<u8>> = outbound
            .iter()
            .filter_map(|(_, packet)| match packet {
                Packet::Snapshot(sn) => Some(sn.payload.clone()),
                _ => None,
            })
            .collect();
        assert!(
            snapshot_payloads
                .iter()
                .all(|payload| payload.last().copied() == Some(7)),
            "payloads must carry session marker"
        );
    }

    #[test]
    fn snapshot_emitted_on_interval() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut config = base_config();
        config.handshake.snapshot_interval = 2;
        let mut runtime = AuthorityRuntime::with_snapshot_producer(
            config,
            channel,
            Some(Box::new(TestSnapshotProducer::default())),
        )
        .expect("runtime");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::Hello(hello_packet())));
        runtime.poll_incoming().expect("hello");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 1))));
        runtime.poll_incoming().expect("command tick 1");
        runtime.broadcast(1).expect("broadcast 1");
        state.borrow_mut().outbound.clear();

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 2))));
        runtime.poll_incoming().expect("command tick 2");
        runtime.broadcast(2).expect("broadcast 2");

        let outbound = state.borrow().outbound.clone();
        assert!(
            outbound
                .iter()
                .any(|(_, packet)| matches!(packet, Packet::Snapshot(_))),
            "expected snapshot packet after interval"
        );
    }

    #[test]
    fn nack_triggers_resend() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut runtime = AuthorityRuntime::new(base_config(), channel).expect("runtime");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::Hello(hello_packet())));
        runtime.poll_incoming().expect("hello");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 1))));
        runtime.poll_incoming().expect("poll");
        runtime.broadcast(1).expect("broadcast");
        state.borrow_mut().outbound.clear();

        let nack = NackRequestPacket {
            session_id: 7,
            missing: AckSet::new(vec![frontide_net_proto::AckRange::new(1, 1).unwrap()]).unwrap(),
        };
        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::NackRequest(nack)));
        runtime.poll_incoming().expect("poll nack");
        runtime.broadcast(1).expect("broadcast resend");

        let outbound = state.borrow().outbound.clone();
        assert_eq!(outbound.len(), 1);
        match &outbound[0] {
            (session, Packet::AuthoritativeFrame(frame)) => {
                assert_eq!(*session, 7);
                assert_eq!(frame.frame_tick, 1);
            }
            other => panic!("unexpected outbound packet: {other:?}"),
        }
    }

    #[test]
    fn ignores_ack_ranges_beyond_progress() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut runtime = AuthorityRuntime::new(base_config(), channel).expect("runtime");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::Hello(hello_packet())));
        runtime.poll_incoming().expect("hello");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 1))));
        runtime.poll_incoming().expect("tick 1 bundle");
        runtime.broadcast(1).expect("broadcast tick 1");

        assert_eq!(runtime.frame_queue.progress_tick(), 1);
        state.borrow_mut().outbound.clear();

        let ack = AckSet::new(vec![AckRange::new(1, 3).unwrap()]).unwrap();
        let bundle = CommandBundlePacket {
            session_id: 7,
            ack_set: ack.clone(),
            state_hash: None,
            frames: vec![CommandFrame {
                tick: 2,
                payload: vec![0xAA],
            }],
        };
        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(bundle)));
        runtime.poll_incoming().expect("future ack bundle");

        assert_eq!(
            runtime.frame_queue.progress_tick(),
            1,
            "authority progress should remain unchanged"
        );
        assert!(
            runtime
                .frame_queue
                .handle_nack(&AckSet::new(vec![AckRange::new(1, 1).unwrap()]).unwrap())
                .is_empty(),
            "acknowledged tick should be pruned from resend cache"
        );
    }

    #[test]
    fn resend_queue_targets_only_lagging_sessions() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut config = base_config();
        config.sessions = vec![
            AuthoritySessionConfig {
                session_id: 7,
                player_id: 0,
            },
            AuthoritySessionConfig {
                session_id: 8,
                player_id: 1,
            },
        ];
        let mut runtime = AuthorityRuntime::new(config, channel).expect("runtime");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::Hello(hello_packet())));
        runtime.poll_incoming().expect("hello 7");
        state
            .borrow_mut()
            .inbound
            .push_back((8, Packet::Hello(hello_packet())));
        runtime.poll_incoming().expect("hello 8");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 1))));
        runtime.poll_incoming().expect("session 7 tick 1");
        state
            .borrow_mut()
            .inbound
            .push_back((8, Packet::CommandBundle(command_bundle(8, 1))));
        runtime.poll_incoming().expect("session 8 tick 1");
        runtime.broadcast(1).expect("broadcast tick 1");
        state.borrow_mut().outbound.clear();

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 2))));
        runtime.poll_incoming().expect("session 7 tick 2");
        state
            .borrow_mut()
            .inbound
            .push_back((8, Packet::CommandBundle(command_bundle(8, 2))));
        runtime.poll_incoming().expect("session 8 tick 2");
        runtime.broadcast(2).expect("broadcast tick 2");
        state.borrow_mut().outbound.clear();

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 3))));
        runtime.poll_incoming().expect("session 7 tick 3");
        state
            .borrow_mut()
            .inbound
            .push_back((8, Packet::CommandBundle(command_bundle(8, 3))));
        runtime.poll_incoming().expect("session 8 tick 3");
        runtime.broadcast(3).expect("broadcast tick 3");
        state.borrow_mut().outbound.clear();

        let ack_fast = AckSet::new(vec![AckRange::new(1, 3).unwrap()]).unwrap();
        let bundle_fast = CommandBundlePacket {
            session_id: 8,
            ack_set: ack_fast,
            state_hash: None,
            frames: Vec::new(),
        };
        state
            .borrow_mut()
            .inbound
            .push_back((8, Packet::CommandBundle(bundle_fast)));
        runtime.poll_incoming().expect("fast ack bundle");

        let ack_slow = AckSet::new(vec![AckRange::new(1, 1).unwrap()]).unwrap();
        let bundle_slow = CommandBundlePacket {
            session_id: 7,
            ack_set: ack_slow,
            state_hash: None,
            frames: Vec::new(),
        };
        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(bundle_slow)));
        runtime.poll_incoming().expect("slow ack bundle");

        let nack = NackRequestPacket {
            session_id: 7,
            missing: AckSet::new(vec![AckRange::new(2, 3).unwrap()]).unwrap(),
        };
        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::NackRequest(nack)));
        runtime.poll_incoming().expect("nack from session 7");

        runtime.finalize_broadcast().expect("flush resends");

        let outbound = state.borrow().outbound.clone();
        assert!(
            outbound.iter().any(|(session, packet)| {
                matches!(packet, Packet::AuthoritativeFrame(frame) if *session == 7 && frame.frame_tick == 2)
            }),
            "session 7 should receive a resend for tick 2"
        );
        assert!(
            outbound.iter().all(|(session, packet)| {
                !(*session == 8 && matches!(packet, Packet::AuthoritativeFrame(_)))
            }),
            "session 8 should not receive resends after acknowledging tick 2"
        );
        assert!(
            outbound.iter().any(|(session, packet)| {
                matches!(packet, Packet::AuthoritativeFrame(frame) if *session == 7 && frame.frame_tick == 3)
            }),
            "session 7 should receive a resend for tick 3"
        );
        assert_eq!(
            outbound
                .iter()
                .filter(|(session, packet)| {
                    *session == 7 && matches!(packet, Packet::AuthoritativeFrame(_))
                })
                .map(|(_, packet)| match packet {
                    Packet::AuthoritativeFrame(frame) => frame.frame_tick,
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>(),
            vec![2, 3],
            "only resends for ticks 2 and 3 expected for session 7"
        );
    }

    #[test]
    fn coalesces_overlapping_nacks_before_flush() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut runtime = AuthorityRuntime::new(base_config(), channel).expect("runtime");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::Hello(hello_packet())));
        runtime.poll_incoming().expect("hello");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 1))));
        runtime.poll_incoming().expect("tick 1");
        runtime.broadcast(1).expect("broadcast tick 1");
        state.borrow_mut().outbound.clear();

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 2))));
        runtime.poll_incoming().expect("tick 2");
        runtime.broadcast(2).expect("broadcast tick 2");
        state.borrow_mut().outbound.clear();

        let nack_once = NackRequestPacket {
            session_id: 7,
            missing: AckSet::new(vec![AckRange::new(1, 2).unwrap()]).unwrap(),
        };
        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::NackRequest(nack_once.clone())));
        runtime.poll_incoming().expect("first nack");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::NackRequest(nack_once)));
        runtime.poll_incoming().expect("second nack");

        runtime.finalize_broadcast().expect("flush resends");

        let outbound = state.borrow().outbound.clone();
        let resends: Vec<_> = outbound
            .into_iter()
            .filter_map(|(session, packet)| match packet {
                Packet::AuthoritativeFrame(frame) if session == 7 => Some(frame.frame_tick),
                _ => None,
            })
            .collect();
        assert_eq!(resends, vec![1, 2], "should resend each tick exactly once");
    }

    #[test]
    fn duplicate_command_bundle_after_seal_ignored() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut runtime = AuthorityRuntime::new(base_config(), channel).expect("runtime");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::Hello(hello_packet())));
        runtime.poll_incoming().expect("hello");

        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 1))));
        runtime.poll_incoming().expect("first bundle");
        runtime.broadcast(1).expect("broadcast tick 1");
        state.borrow_mut().outbound.clear();

        // Replay the same bundle; should be treated as a stale submission.
        state
            .borrow_mut()
            .inbound
            .push_back((7, Packet::CommandBundle(command_bundle(7, 1))));
        runtime
            .poll_incoming()
            .expect("duplicate bundle should be ignored");

        runtime.broadcast(1).expect("broadcast after duplicate");
        assert!(
            state.borrow().outbound.is_empty(),
            "duplicate bundle must not emit a second authoritative frame"
        );
    }

    #[test]
    fn rejects_duplicate_session_ids() {
        let channel = MockChannel::default();
        let mut config = base_config();
        config.sessions = vec![
            AuthoritySessionConfig {
                session_id: 1,
                player_id: 0,
            },
            AuthoritySessionConfig {
                session_id: 1,
                player_id: 1,
            },
        ];
        let err = AuthorityRuntime::new(config, channel).unwrap_err();
        assert!(matches!(err, TransportError::InvalidConfig(_)));
    }

    #[test]
    fn end_to_end_loopback_flow() {
        const TOTAL_TICKS: u32 = 5;

        let shared_state = Rc::new(RefCell::new(LoopbackState::default()));
        let client_channel = LoopbackClientChannel {
            state: Rc::clone(&shared_state),
            session_id: 7,
        };
        let authority_channel = LoopbackAuthorityChannel {
            state: Rc::clone(&shared_state),
        };

        let mut client_handshake = HandshakeCfg::default();
        client_handshake.max_window = 16;
        client_handshake.grace_ticks = 0;
        client_handshake.input_lead = 0;
        client_handshake.client_tag = "loopback-client".to_string();
        let cfg = ConnectCfg {
            session_id: SessionId(7),
            start_tick: 0,
            input_lead: 0,
            max_window: 16,
            max_credit: 4,
            handshake: client_handshake.clone(),
        };
        let mut client = ClientEndpoint::new(cfg, client_channel);

        let config = AuthorityConfig {
            start_tick: 0,
            grace_ticks: 0,
            max_window: 16,
            max_credit: 4,
            sessions: vec![AuthoritySessionConfig {
                session_id: 7,
                player_id: 0,
            }],
            handshake: AuthorityHandshakeConfig {
                protocol_version: PROTOCOL_VERSION,
                sim_tick_rate: 20,
                command_schema_crc: 0,
                checksum_kind: ChecksumKind::Xxh3,
                fog_policy: FogPolicy::FullVisibility,
                capabilities: CapabilityFlags::NONE,
                input_lead: 0,
                snapshot_interval: 0,
                state_hash_interval: 0,
                authority_nonce: 123,
            },
            state_hash_interval: 0,
        };
        let mut authority = AuthorityRuntime::new(config, authority_channel).unwrap();

        assert_eq!(authority.ready_sessions(), 0);

        client.tick().unwrap();
        authority.poll_incoming().unwrap();
        assert_eq!(authority.ready_sessions(), 1);
        client.tick().unwrap();

        client.submit_local_cmds(1, vec![b"seed".to_vec()]).unwrap();
        client.tick().unwrap();
        authority.poll_incoming().unwrap();
        assert_eq!(authority.ready_sessions(), 1);

        for tick in 1..=TOTAL_TICKS {
            authority.poll_incoming().unwrap();
            authority.broadcast(tick).unwrap();
            client.tick().unwrap();
            let frames = client.poll_authoritative_frames();
            assert_eq!(frames.len(), 1, "expected single frame per tick");
            assert_eq!(frames[0].frame_tick, tick);
            client.advance_window(tick);

            if tick < TOTAL_TICKS {
                let next_tick = tick + 1;
                let payload = format!("cmd{}", next_tick).into_bytes();
                client.submit_local_cmds(next_tick, vec![payload]).unwrap();
                client.tick().unwrap();
                authority.poll_incoming().unwrap();
            }
        }
    }

    #[test]
    fn loopback_recovers_from_lost_frame() {
        let shared_state = Rc::new(RefCell::new(LoopbackState::default()));
        let client_channel = LoopbackClientChannel {
            state: Rc::clone(&shared_state),
            session_id: 7,
        };
        let authority_channel = LoopbackAuthorityChannel {
            state: Rc::clone(&shared_state),
        };

        let mut client_cfg = default_cfg();
        client_cfg.max_credit = 4;
        let mut client = ClientEndpoint::new(client_cfg.clone(), client_channel);

        let mut authority_cfg = base_config();
        authority_cfg.max_credit = 4;
        let mut authority = AuthorityRuntime::new(authority_cfg, authority_channel).unwrap();

        // Handshake
        client.tick().unwrap();
        authority.poll_incoming().unwrap();
        client.tick().unwrap();
        assert_eq!(authority.ready_sessions(), 1);

        // Submit tick 1
        client.submit_local_cmds(1, vec![b"seed".to_vec()]).unwrap();
        client.tick().unwrap();
        authority.poll_incoming().unwrap();
        authority.broadcast(1).unwrap();

        // Drop the authoritative frame to simulate loss
        shared_state
            .borrow_mut()
            .to_client
            .entry(7)
            .or_default()
            .clear();

        client.tick().unwrap();

        // Submit tick 2; authority seals and broadcasts tick 2
        client.submit_local_cmds(2, vec![b"next".to_vec()]).unwrap();
        client.tick().unwrap();
        authority.poll_incoming().unwrap();
        authority.broadcast(2).unwrap();

        // Client receives tick 2 first -> should issue a NACK for tick 1
        client.tick().unwrap();
        let state = shared_state.borrow();
        assert!(state
            .to_server
            .iter()
            .any(|(_, packet)| matches!(packet, Packet::NackRequest(_))));
        drop(state);

        // Authority processes NACK and resends
        authority.poll_incoming().unwrap();
        authority.broadcast(2).unwrap();

        client.tick().unwrap();
        let frames = client.poll_authoritative_frames();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].frame_tick, 1);
        assert_eq!(frames[1].frame_tick, 2);
    }
}
