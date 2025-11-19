#![deny(missing_docs)]

//! Client-side runtime helpers for NSNM v1.
//!
//! The runtime manages local command submission, outgoing bundling, and
//! buffering of authoritative frames until they can be applied in deterministic
//! order.

pub mod transport;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use frontide_core::SimTick;
use frontide_net_core::{CreditError, WindowTracker};
use frontide_net_proto::{
    encode_command_payload, AckRange, AckSet, AuthFramePacket, CapabilityFlags, ChecksumKind,
    CommandBundlePacket, CommandFrame, DesyncPacket, FogPolicy, HelloPacket, NackRequestPacket,
    Packet, SnapshotPacket, WelcomePacket, WindowConfig, PROTOCOL_VERSION,
};
use frontide_replay::{WorldHash, WorldHashEntry};
use thiserror::Error;

/// Number of previously sent frames to rebundle for redundancy.
const REDUNDANT_FRAME_REPLAY: usize = 1;

/// Identifier assigned by the authority when connecting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionId(pub u32);

/// Configuration for the NSNM handshake.
#[derive(Debug, Clone)]
pub struct HandshakeCfg {
    /// Protocol version the client expects to negotiate.
    pub protocol_version: u16,
    /// Simulation tick rate requested by the client.
    pub sim_tick_rate: u16,
    /// CRC across the command schema loaded by the client.
    pub command_schema_crc: u32,
    /// Preferred checksum algorithm.
    pub checksum_kind: ChecksumKind,
    /// Requested fog-of-war policy.
    pub fog_policy: FogPolicy,
    /// Optional capability flags.
    pub capabilities: CapabilityFlags,
    /// Human-readable client identifier (build tag).
    pub client_tag: String,
    /// Random nonce used to seed handshake hashes.
    pub client_nonce: u64,
    /// Maximum admissible window slots.
    pub max_window: u16,
    /// Grace ticks before the authority seals frames.
    pub grace_ticks: u16,
    /// Minimum lead (ticks ahead of authority) allowed for submissions.
    pub input_lead: u8,
    /// Snapshot interval requested by the client (0 disables).
    pub snapshot_interval: u16,
}

impl Default for HandshakeCfg {
    fn default() -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            sim_tick_rate: 20,
            command_schema_crc: 0,
            checksum_kind: ChecksumKind::Xxh3,
            fog_policy: FogPolicy::FullVisibility,
            capabilities: CapabilityFlags::NONE,
            client_tag: "frontide-client".to_string(),
            client_nonce: 0,
            max_window: 32,
            grace_ticks: 0,
            input_lead: 1,
            snapshot_interval: 0,
        }
    }
}

/// Connection configuration for a client runtime.
#[derive(Debug, Clone)]
pub struct ConnectCfg {
    /// Session identifier provided by the authority.
    pub session_id: SessionId,
    /// First authoritative tick expected from the server.
    pub start_tick: u32,
    /// Minimum lead (ticks ahead of the latest authoritative tick) required for submissions.
    pub input_lead: u32,
    /// Maximum sliding window span.
    pub max_window: u32,
    /// Maximum number of outstanding command ticks awaiting acknowledgement.
    pub max_credit: u32,
    /// Handshake negotiation parameters.
    pub handshake: HandshakeCfg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HandshakeState {
    AwaitingWelcome,
    Ready,
}

impl HandshakeState {
    fn is_ready(self) -> bool {
        matches!(self, Self::Ready)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StateHashReport {
    tick: u32,
    hash: u64,
}

/// Aggregated statistics about runtime state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeStats {
    /// Highest authoritative tick acknowledged by the client.
    pub ack_high: u32,
    /// Highest tick submitted to the authority.
    pub send_high: u32,
    /// Highest incoming tick accepted from the authority.
    pub recv_high: u32,
    /// Number of outstanding command ticks.
    pub credit_in_flight: u32,
    /// Most recent rolling world hash known to the client, if any.
    pub latest_world_hash: Option<WorldHashEntry>,
}

/// Client-side networking runtime.
#[derive(Debug)]
pub struct ClientRuntime {
    cfg: ConnectCfg,
    tracker: WindowTracker,
    session_id: SessionId,
    handshake_cfg: HandshakeCfg,
    handshake_state: HandshakeState,
    assigned_player: Option<u8>,
    window_config: WindowConfig,
    authority_nonce: u64,
    snapshot_interval: u16,
    state_hash_interval: u16,
    pending_state_hash: Option<StateHashReport>,
    pending_local: BTreeMap<u32, Vec<Vec<u8>>>,
    submitted_ticks: HashSet<u32>,
    outgoing: Vec<CommandBundlePacket>,
    incoming: BTreeMap<u32, AuthFramePacket>,
    last_applied: u32,
    progress_tick: u32,
    missing_ticks: BTreeSet<u32>,
    nack_dirty: bool,
    recent_payloads: BTreeMap<u32, Vec<u8>>,
    pending_snapshots: Vec<SnapshotPacket>,
    pending_desyncs: Vec<DesyncPacket>,
    world_hash_history: WorldHash,
}

impl ClientRuntime {
    /// Creates a new runtime using the provided configuration.
    pub fn connect(mut cfg: ConnectCfg) -> Self {
        cfg.max_window = u32::from(cfg.handshake.max_window);
        cfg.input_lead = u32::from(cfg.handshake.input_lead);

        let tracker = WindowTracker::new(cfg.start_tick, cfg.max_window, cfg.max_credit);
        let window_config = WindowConfig::new(
            cfg.handshake.max_window,
            cfg.handshake.grace_ticks,
            cfg.handshake.input_lead,
        );

        Self {
            tracker,
            session_id: cfg.session_id,
            progress_tick: cfg.start_tick,
            cfg: cfg.clone(),
            handshake_cfg: cfg.handshake.clone(),
            handshake_state: HandshakeState::AwaitingWelcome,
            assigned_player: None,
            window_config,
            authority_nonce: 0,
            snapshot_interval: cfg.handshake.snapshot_interval,
            state_hash_interval: 0,
            pending_state_hash: None,
            pending_local: BTreeMap::new(),
            submitted_ticks: HashSet::new(),
            outgoing: Vec::new(),
            incoming: BTreeMap::new(),
            last_applied: cfg.start_tick,
            missing_ticks: BTreeSet::new(),
            nack_dirty: false,
            recent_payloads: BTreeMap::new(),
            pending_snapshots: Vec::new(),
            pending_desyncs: Vec::new(),
            world_hash_history: WorldHash::new(256),
        }
    }

    /// Returns snapshot statistics for diagnostics.
    pub fn stats(&self) -> RuntimeStats {
        RuntimeStats {
            ack_high: self.tracker.ack_high(),
            send_high: self.tracker.send_high(),
            recv_high: self.tracker.recv_high(),
            credit_in_flight: self.tracker.credit_in_flight(),
            latest_world_hash: self.world_hash_history.latest(),
        }
    }

    /// Records the deterministic world hash for the specified tick.
    pub fn record_world_hash(&mut self, tick: SimTick, hash: u64) {
        self.world_hash_history.record(tick, hash);
    }

    /// Returns the most recently recorded world-hash entry, if any.
    pub fn latest_world_hash(&self) -> Option<WorldHashEntry> {
        self.world_hash_history.latest()
    }

    /// Returns the rolling tick hash for the provided tick, if retained.
    pub fn tick_hash(&self, tick: SimTick) -> Option<u64> {
        self.world_hash_history.tick_hash(tick)
    }

    /// Returns whether the handshake has completed and the runtime is ready.
    pub fn is_ready(&self) -> bool {
        self.handshake_state.is_ready()
    }

    /// Returns the player slot assigned by the authority, if any.
    pub fn assigned_player(&self) -> Option<u8> {
        self.assigned_player
    }

    /// Returns the negotiated snapshot interval (ticks); zero disables snapshots.
    pub fn negotiated_snapshot_interval(&self) -> u16 {
        self.snapshot_interval
    }

    /// Returns the negotiated state-hash interval (ticks); zero disables hashes.
    pub fn negotiated_state_hash_interval(&self) -> u16 {
        self.state_hash_interval
    }

    /// Reports the local state hash for the specified tick; queued for piggybacking.
    pub fn report_state_hash(&mut self, tick: u32, hash: u64) {
        if self.state_hash_interval == 0 {
            return;
        }
        if tick == 0 {
            return;
        }
        let interval = u32::from(self.state_hash_interval);
        if interval == 0 || tick % interval != 0 {
            return;
        }
        match self.pending_state_hash {
            Some(report) if report.tick >= tick => {
                // Keep the newer or equal report; ignore stale ones.
            }
            _ => {
                self.pending_state_hash = Some(StateHashReport { tick, hash });
            }
        }
    }

    /// Submits local commands for the specified tick.
    pub fn submit_local_cmds(
        &mut self,
        tick: u32,
        commands: Vec<Vec<u8>>,
    ) -> Result<(), RuntimeError> {
        if !self.handshake_state.is_ready() {
            return Err(RuntimeError::HandshakeNotReady);
        }
        let is_padding = commands.is_empty();
        if tick < self.progress_tick + self.cfg.input_lead {
            let min_allowed = self.progress_tick.saturating_add(1);
            let padding_allowed = is_padding && tick >= min_allowed;
            if !padding_allowed {
                return Err(RuntimeError::TickBeforeLead { tick });
            }
        }
        if self.pending_local.contains_key(&tick) || self.submitted_ticks.contains(&tick) {
            return Err(RuntimeError::DuplicateLocalTick { tick });
        }
        self.pending_local.insert(tick, commands);
        self.submitted_ticks.insert(tick);
        self.bundle_ready_ticks()?;
        Ok(())
    }

    /// Polls packets ready for transmission to the authority.
    pub fn poll_outgoing_packets(&mut self) -> Vec<Packet> {
        if !self.handshake_state.is_ready() {
            return vec![Packet::Hello(self.make_hello_packet())];
        }
        self.maybe_enqueue_state_hash_bundle();

        let mut packets: Vec<Packet> = self.outgoing.drain(..).map(Packet::CommandBundle).collect();
        let nacks = self.drain_nack_requests();
        packets.extend(nacks.into_iter().map(Packet::NackRequest));
        packets
    }

    /// Drains snapshot packets received from the authority.
    pub fn poll_snapshots(&mut self) -> Vec<SnapshotPacket> {
        std::mem::take(&mut self.pending_snapshots)
    }

    /// Accepts the authoritative handshake response.
    pub fn handle_welcome(&mut self, welcome: WelcomePacket) -> Result<(), HandshakeError> {
        if self.handshake_state.is_ready() {
            return Err(HandshakeError::AlreadyCompleted);
        }
        if welcome.session_id != self.session_id.0 {
            return Err(HandshakeError::SessionMismatch {
                expected: self.session_id.0,
                got: welcome.session_id,
            });
        }
        if welcome.protocol_version != self.handshake_cfg.protocol_version {
            return Err(HandshakeError::ProtocolMismatch {
                expected: self.handshake_cfg.protocol_version,
                got: welcome.protocol_version,
            });
        }
        if welcome.sim_tick_rate != self.handshake_cfg.sim_tick_rate {
            return Err(HandshakeError::TickRateMismatch {
                expected: self.handshake_cfg.sim_tick_rate,
                got: welcome.sim_tick_rate,
            });
        }
        if welcome.command_schema_crc != self.handshake_cfg.command_schema_crc {
            return Err(HandshakeError::CommandSchemaMismatch {
                expected: self.handshake_cfg.command_schema_crc,
                got: welcome.command_schema_crc,
            });
        }
        if welcome.checksum_kind != self.handshake_cfg.checksum_kind {
            return Err(HandshakeError::ChecksumMismatch {
                expected: self.handshake_cfg.checksum_kind,
                got: welcome.checksum_kind,
            });
        }
        if welcome.fog_policy != self.handshake_cfg.fog_policy {
            return Err(HandshakeError::FogPolicyMismatch {
                expected: self.handshake_cfg.fog_policy,
                got: welcome.fog_policy,
            });
        }
        if !welcome
            .capabilities
            .contains(self.handshake_cfg.capabilities)
        {
            return Err(HandshakeError::CapabilityMismatch {
                expected: self.handshake_cfg.capabilities,
                got: welcome.capabilities,
            });
        }
        if welcome.window.max_window != self.handshake_cfg.max_window {
            return Err(HandshakeError::WindowMismatch {
                expected_max: self.handshake_cfg.max_window,
                got_max: welcome.window.max_window,
            });
        }
        if welcome.window.grace_ticks != self.handshake_cfg.grace_ticks {
            return Err(HandshakeError::GraceMismatch {
                expected: self.handshake_cfg.grace_ticks,
                got: welcome.window.grace_ticks,
            });
        }
        if welcome.window.input_lead != self.handshake_cfg.input_lead {
            return Err(HandshakeError::InputLeadMismatch {
                expected: self.handshake_cfg.input_lead,
                got: welcome.window.input_lead,
            });
        }

        self.handshake_state = HandshakeState::Ready;
        self.window_config = welcome.window;
        self.authority_nonce = welcome.authority_nonce;
        self.snapshot_interval = welcome.snapshot_interval;
        self.state_hash_interval = welcome.state_hash_interval;
        self.assigned_player = Some(welcome.assigned_player);
        self.nack_dirty = false;
        self.missing_ticks.clear();
        Ok(())
    }

    /// Inserts an authoritative frame received from the server.
    pub fn push_authoritative_frame(&mut self, frame: AuthFramePacket) {
        if !self.handshake_state.is_ready() {
            return;
        }
        let tick = frame.frame_tick;
        let prev_ack = self.tracker.ack_high();
        self.tracker.acknowledge(tick);
        let new_ack = self.tracker.ack_high();
        if new_ack > prev_ack {
            self.prune_sent_cache(new_ack);
        }
        let expected = self.last_applied + 1;
        if tick > expected {
            let mut dirty = false;
            for gap in expected..tick {
                if !self.incoming.contains_key(&gap) && self.missing_ticks.insert(gap) {
                    dirty = true;
                }
            }
            if dirty {
                self.nack_dirty = true;
            }
        }
        if self.missing_ticks.remove(&tick) {
            self.nack_dirty = true;
        }
        self.incoming.insert(tick, frame);
    }

    /// Enqueues a snapshot provided by the authority.
    pub fn push_snapshot(&mut self, packet: SnapshotPacket) {
        self.pending_snapshots.push(packet);
    }

    /// Records a desync packet received from the authority.
    pub fn push_desync(&mut self, packet: DesyncPacket) {
        self.pending_desyncs.push(packet);
    }

    /// Drains pending desync reports received from the authority.
    pub fn poll_desync_events(&mut self) -> Vec<DesyncPacket> {
        std::mem::take(&mut self.pending_desyncs)
    }

    /// Attempts to pull contiguous authoritative frames ready for simulation.
    pub fn poll_authoritative_frames(&mut self) -> Vec<AuthFramePacket> {
        let mut frames = Vec::new();
        loop {
            let next_tick = self.last_applied + 1;
            match self.incoming.remove(&next_tick) {
                Some(frame) => {
                    self.last_applied = frame.frame_tick;
                    self.missing_ticks.remove(&self.last_applied);
                    frames.push(frame);
                }
                None => break,
            }
        }
        frames
    }

    /// Advances the window after the simulation progresses.
    pub fn advance_window(&mut self, progress_tick: u32) {
        self.progress_tick = progress_tick;
        self.tracker.advance_progress(progress_tick);
    }

    /// Produces NACK requests for newly detected gaps.
    pub fn poll_nack_requests(&mut self) -> Vec<NackRequestPacket> {
        if !self.handshake_state.is_ready() {
            return Vec::new();
        }
        self.drain_nack_requests()
    }

    fn drain_nack_requests(&mut self) -> Vec<NackRequestPacket> {
        if !self.nack_dirty || self.missing_ticks.is_empty() {
            return Vec::new();
        }
        let mut ranges = Vec::new();
        let mut iter = self.missing_ticks.iter().copied();
        if let Some(mut start) = iter.next() {
            let mut end = start;
            for tick in iter {
                if tick == end + 1 {
                    end = tick;
                } else {
                    ranges.push(AckRange::new(start, end).expect("valid range"));
                    start = tick;
                    end = tick;
                }
            }
            ranges.push(AckRange::new(start, end).expect("valid range"));
        }
        if ranges.is_empty() {
            self.nack_dirty = false;
            return Vec::new();
        }
        let ack_set = AckSet::new(ranges).unwrap_or_default();
        self.nack_dirty = false;
        vec![NackRequestPacket {
            session_id: self.session_id.0,
            missing: ack_set,
        }]
    }

    fn bundle_ready_ticks(&mut self) -> Result<(), RuntimeError> {
        loop {
            let next_tick = self.tracker.send_high() + 1;
            let Some(commands) = self.pending_local.remove(&next_tick) else {
                break;
            };
            match self.tracker.consume_credit(next_tick) {
                Ok(()) => {
                    let payload = encode_command_payload(&commands);
                    self.recent_payloads.insert(next_tick, payload.clone());
                    let ack_set = self.make_ack_set();
                    let mut frames = Vec::new();
                    let mut redundant: Vec<_> = self
                        .recent_payloads
                        .range(..next_tick)
                        .rev()
                        .take(REDUNDANT_FRAME_REPLAY)
                        .map(|(&tick, cached)| CommandFrame {
                            tick,
                            payload: cached.clone(),
                        })
                        .collect();
                    redundant.reverse();
                    frames.extend(redundant);
                    frames.push(CommandFrame {
                        tick: next_tick,
                        payload,
                    });
                    let state_hash = self.take_state_hash_for_ack(&ack_set);
                    let bundle = CommandBundlePacket {
                        session_id: self.session_id.0,
                        ack_set,
                        state_hash,
                        frames,
                    };
                    self.outgoing.push(bundle);
                }
                Err(CreditError::CreditExhausted) => {
                    self.submitted_ticks.remove(&next_tick);
                    return Err(RuntimeError::Credit(CreditError::CreditExhausted));
                }
                Err(err) => {
                    self.pending_local.insert(next_tick, commands);
                    self.submitted_ticks.remove(&next_tick);
                    return Err(RuntimeError::Credit(err));
                }
            }
        }
        Ok(())
    }

    fn take_state_hash_for_ack(&mut self, ack_set: &AckSet) -> Option<u64> {
        let report = self.pending_state_hash?;
        let highest = ack_set.highest_tick()?;
        if report.tick == highest {
            self.pending_state_hash = None;
            Some(report.hash)
        } else {
            None
        }
    }

    fn maybe_enqueue_state_hash_bundle(&mut self) {
        let report = match self.pending_state_hash {
            Some(report) => report,
            None => return,
        };
        if !self.handshake_state.is_ready() {
            return;
        }
        if report.tick != self.last_applied {
            return;
        }
        if let Some(last_bundle) = self.outgoing.last_mut() {
            if last_bundle.state_hash.is_none() {
                if let Some(highest) = last_bundle.ack_set.highest_tick() {
                    if highest == report.tick {
                        last_bundle.state_hash = Some(report.hash);
                        self.pending_state_hash = None;
                        return;
                    }
                }
            }
        }
        let ack_set = self.make_ack_set();
        if let Some(highest) = ack_set.highest_tick() {
            if highest == report.tick {
                let bundle = CommandBundlePacket {
                    session_id: self.session_id.0,
                    ack_set,
                    state_hash: Some(report.hash),
                    frames: Vec::new(),
                };
                self.pending_state_hash = None;
                self.outgoing.push(bundle);
            }
        }
    }

    fn make_ack_set(&self) -> AckSet {
        if self.last_applied <= self.cfg.start_tick {
            return AckSet::default();
        }
        let range = AckRange::new(self.cfg.start_tick + 1, self.last_applied)
            .expect("range should be valid");
        AckSet::new(vec![range]).unwrap_or_default()
    }

    fn prune_sent_cache(&mut self, ack_tick: u32) {
        self.recent_payloads.retain(|&tick, _| tick > ack_tick);
        self.submitted_ticks.retain(|&tick| tick > ack_tick);
    }

    fn make_hello_packet(&self) -> HelloPacket {
        HelloPacket {
            protocol_version: self.handshake_cfg.protocol_version,
            sim_tick_rate: self.handshake_cfg.sim_tick_rate,
            command_schema_crc: self.handshake_cfg.command_schema_crc,
            checksum_kind: self.handshake_cfg.checksum_kind,
            fog_policy: self.handshake_cfg.fog_policy,
            capabilities: self.handshake_cfg.capabilities,
            client_nonce: self.handshake_cfg.client_nonce,
            client_tag: self.handshake_cfg.client_tag.clone(),
            signature: None,
        }
    }
}

/// Errors that can occur while submitting local commands.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RuntimeError {
    /// Handshake has not completed, submissions are not yet permitted.
    #[error("handshake not completed")]
    HandshakeNotReady,
    /// Tick violates the configured input lead.
    #[error("tick {tick} submitted before required input lead")]
    TickBeforeLead {
        /// Tick supplied by the caller.
        tick: u32,
    },
    /// Tick already has a pending submission.
    #[error("duplicate local submission for tick {tick}")]
    DuplicateLocalTick {
        /// Tick that already has local commands queued.
        tick: u32,
    },
    /// Underlying credit error when attempting to enqueue a tick.
    #[error(transparent)]
    Credit(#[from] CreditError),
}

/// Errors surfaced while processing the authoritative welcome packet.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum HandshakeError {
    /// Welcome packet was received more than once.
    #[error("handshake already completed")]
    AlreadyCompleted,
    /// Session identifier did not match the expected value.
    #[error("session mismatch: expected {expected}, got {got}")]
    SessionMismatch {
        /// Session identifier expected by the client runtime.
        expected: u32,
        /// Session identifier advertised by the authority.
        got: u32,
    },
    /// Protocol versions differ.
    #[error("protocol mismatch: expected {expected}, got {got}")]
    ProtocolMismatch {
        /// Protocol version requested by the client.
        expected: u16,
        /// Protocol version returned by the authority.
        got: u16,
    },
    /// Simulation tick rate differs.
    #[error("tick-rate mismatch: expected {expected}, got {got}")]
    TickRateMismatch {
        /// Tick rate requested by the client (Hz).
        expected: u16,
        /// Tick rate returned by the authority (Hz).
        got: u16,
    },
    /// Command schema CRC did not match.
    #[error("command schema mismatch: expected {expected:#010x}, got {got:#010x}")]
    CommandSchemaMismatch {
        /// CRC of the client's command schema definition.
        expected: u32,
        /// CRC reported by the authority.
        got: u32,
    },
    /// Checksum algorithm mismatch.
    #[error("checksum mismatch: expected {expected:?}, got {got:?}")]
    ChecksumMismatch {
        /// Checksum algorithm requested by the client.
        expected: ChecksumKind,
        /// Checksum algorithm announced by the authority.
        got: ChecksumKind,
    },
    /// Fog policy mismatch.
    #[error("fog policy mismatch: expected {expected:?}, got {got:?}")]
    FogPolicyMismatch {
        /// Fog policy requested by the client.
        expected: FogPolicy,
        /// Fog policy returned by the authority.
        got: FogPolicy,
    },
    /// Authority does not support required capabilities.
    #[error("capabilities mismatch: required {expected}, authority provided {got}")]
    CapabilityMismatch {
        /// Capability bits requested by the client.
        expected: CapabilityFlags,
        /// Capability bits provided by the authority.
        got: CapabilityFlags,
    },
    /// Sliding window size mismatch.
    #[error("window mismatch: expected max {expected_max}, got {got_max}")]
    WindowMismatch {
        /// Window size advertised by the client.
        expected_max: u16,
        /// Window size announced by the authority.
        got_max: u16,
    },
    /// Grace ticks differ from handshake expectation.
    #[error("grace ticks mismatch: expected {expected}, got {got}")]
    GraceMismatch {
        /// Grace ticks requested by the client.
        expected: u16,
        /// Grace ticks announced by the authority.
        got: u16,
    },
    /// Input lead differs from handshake expectation.
    #[error("input lead mismatch: expected {expected}, got {got}")]
    InputLeadMismatch {
        /// Input lead requested by the client (ticks).
        expected: u8,
        /// Input lead announced by the authority (ticks).
        got: u8,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> ConnectCfg {
        let mut handshake = HandshakeCfg::default();
        handshake.max_window = 32;
        handshake.grace_ticks = 0;
        handshake.input_lead = 1;
        handshake.client_tag = "test-client".to_string();
        ConnectCfg {
            session_id: SessionId(7),
            start_tick: 0,
            input_lead: 1,
            max_window: 32,
            max_credit: 8,
            handshake,
        }
    }

    fn welcome_from_cfg(cfg: &ConnectCfg, player: u8) -> WelcomePacket {
        WelcomePacket {
            protocol_version: cfg.handshake.protocol_version,
            session_id: cfg.session_id.0,
            assigned_player: player,
            sim_tick_rate: cfg.handshake.sim_tick_rate,
            command_schema_crc: cfg.handshake.command_schema_crc,
            checksum_kind: cfg.handshake.checksum_kind,
            fog_policy: cfg.handshake.fog_policy,
            capabilities: cfg.handshake.capabilities,
            window: WindowConfig::new(
                cfg.handshake.max_window,
                cfg.handshake.grace_ticks,
                cfg.handshake.input_lead,
            ),
            authority_nonce: 0xABCD_EF01,
            snapshot_interval: cfg.handshake.snapshot_interval,
            state_hash_interval: 0,
            signature: None,
        }
    }

    fn runtime_unready() -> ClientRuntime {
        ClientRuntime::connect(test_config())
    }

    fn runtime_ready_with_cfg(cfg: ConnectCfg) -> ClientRuntime {
        let welcome = welcome_from_cfg(&cfg, 0);
        let mut rt = ClientRuntime::connect(cfg);
        rt.handle_welcome(welcome).unwrap();
        rt
    }

    fn runtime_ready() -> ClientRuntime {
        runtime_ready_with_cfg(test_config())
    }

    #[test]
    fn handshake_required_before_submission() {
        let mut rt = runtime_unready();
        let err = rt
            .submit_local_cmds(1, vec![vec![1]])
            .expect_err("handshake should gate submissions");
        assert!(matches!(err, RuntimeError::HandshakeNotReady));
    }

    #[test]
    fn sends_handshake_hello_when_not_ready() {
        let mut rt = runtime_unready();
        let packets = rt.poll_outgoing_packets();
        assert_eq!(packets.len(), 1);
        match &packets[0] {
            Packet::Hello(packet) => {
                assert_eq!(packet.protocol_version, PROTOCOL_VERSION);
            }
            other => panic!("expected hello packet, got {other:?}"),
        }
    }

    #[test]
    fn reject_tick_before_lead() {
        let mut rt = runtime_ready();
        let err = rt.submit_local_cmds(0, vec![vec![1]]).unwrap_err();
        assert!(matches!(err, RuntimeError::TickBeforeLead { .. }));
    }

    #[test]
    fn duplicate_submission_rejected() {
        let mut rt = runtime_ready();
        rt.submit_local_cmds(1, vec![vec![1]]).unwrap();
        let err = rt.submit_local_cmds(1, vec![vec![2]]).unwrap_err();
        assert!(matches!(err, RuntimeError::DuplicateLocalTick { .. }));
    }

    #[test]
    fn bundling_consumes_credit() {
        let mut rt = runtime_ready();
        rt.submit_local_cmds(1, vec![vec![0x10]]).unwrap();
        rt.submit_local_cmds(2, vec![vec![0x20]]).unwrap();
        let packets = rt.poll_outgoing_packets();
        assert_eq!(packets.len(), 2);
        let bundles: Vec<_> = packets
            .into_iter()
            .map(|packet| match packet {
                Packet::CommandBundle(bundle) => bundle,
                other => panic!("expected command bundle, got {other:?}"),
            })
            .collect();
        assert_eq!(bundles[0].frames.len(), 1);
        assert_eq!(bundles[0].frames[0].tick, 1);
        assert_eq!(bundles[1].frames.len(), 2);
        assert_eq!(bundles[1].frames[0].tick, 1);
        assert_eq!(bundles[1].frames[1].tick, 2);
        assert_eq!(rt.stats().send_high, 2);
    }

    #[test]
    fn zero_payload_padding_advances_before_lead() {
        let mut cfg = test_config();
        cfg.handshake.input_lead = 2;
        cfg.input_lead = 2;
        let mut rt = runtime_ready_with_cfg(cfg.clone());

        for tick in 1..=4 {
            rt.push_authoritative_frame(AuthFramePacket {
                session_id: cfg.session_id.0,
                frame_tick: tick,
                progress_tick: tick,
                window_min: 0,
                window_max: cfg.max_window,
                frame_crc: 0,
                state_hash: None,
                ack_set: AckSet::default(),
                commands: Vec::new(),
            });
            let frames = rt.poll_authoritative_frames();
            assert_eq!(frames.len(), 1);
            rt.advance_window(tick);
        }

        assert_eq!(rt.stats().send_high, 4);
        rt.submit_local_cmds(5, Vec::new()).unwrap();
        rt.submit_local_cmds(6, vec![vec![0xAB]]).unwrap();

        let bundles: Vec<_> = rt
            .poll_outgoing_packets()
            .into_iter()
            .map(|packet| match packet {
                Packet::CommandBundle(bundle) => bundle,
                other => panic!("expected command bundle, got {other:?}"),
            })
            .collect();

        assert_eq!(bundles.len(), 2);
        assert_eq!(bundles[0].frames.len(), 1);
        assert_eq!(bundles[0].frames[0].tick, 5);
        let padding_0 =
            frontide_net_proto::decode_command_payload(&bundles[0].frames[0].payload).unwrap();
        assert!(padding_0.is_empty());

        assert_eq!(bundles[1].frames.len(), 2);
        assert_eq!(bundles[1].frames[0].tick, 5);
        let padding_1 =
            frontide_net_proto::decode_command_payload(&bundles[1].frames[0].payload).unwrap();
        assert!(padding_1.is_empty());
        assert_eq!(bundles[1].frames[1].tick, 6);
        let commands =
            frontide_net_proto::decode_command_payload(&bundles[1].frames[1].payload).unwrap();
        assert_eq!(commands, vec![vec![0xAB]]);
    }

    #[test]
    fn authoritative_frames_polled_in_order() {
        let mut rt = runtime_ready();
        rt.push_authoritative_frame(AuthFramePacket {
            session_id: 7,
            frame_tick: 1,
            progress_tick: 1,
            window_min: 0,
            window_max: 5,
            frame_crc: 0,
            state_hash: None,
            ack_set: AckSet::default(),
            commands: Vec::new(),
        });
        rt.push_authoritative_frame(AuthFramePacket {
            session_id: 7,
            frame_tick: 2,
            progress_tick: 2,
            window_min: 0,
            window_max: 5,
            frame_crc: 0,
            state_hash: None,
            ack_set: AckSet::default(),
            commands: Vec::new(),
        });
        let frames = rt.poll_authoritative_frames();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].frame_tick, 1);
        assert_eq!(frames[1].frame_tick, 2);
        assert_eq!(rt.stats().ack_high, 2);
    }

    #[test]
    fn gap_triggers_nack_request() {
        let mut rt = runtime_ready();
        // Receive tick 2 before tick 1.
        rt.push_authoritative_frame(AuthFramePacket {
            session_id: 7,
            frame_tick: 2,
            progress_tick: 2,
            window_min: 0,
            window_max: 5,
            frame_crc: 0,
            state_hash: None,
            ack_set: AckSet::default(),
            commands: Vec::new(),
        });
        let nacks = rt.poll_nack_requests();
        assert_eq!(nacks.len(), 1);
        let missing = nacks[0].missing.ranges();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].start, 1);
        assert_eq!(missing[0].end, 1);

        // Supply the missing frame, expect no further NACKs once applied.
        rt.push_authoritative_frame(AuthFramePacket {
            session_id: 7,
            frame_tick: 1,
            progress_tick: 1,
            window_min: 0,
            window_max: 5,
            frame_crc: 0,
            state_hash: None,
            ack_set: AckSet::default(),
            commands: Vec::new(),
        });
        let frames = rt.poll_authoritative_frames();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].frame_tick, 1);
        assert_eq!(frames[1].frame_tick, 2);
        assert!(rt.poll_nack_requests().is_empty());
    }

    #[test]
    fn nack_requests_emitted_with_outgoing_packets() {
        let mut rt = runtime_ready();
        rt.push_authoritative_frame(AuthFramePacket {
            session_id: 7,
            frame_tick: 2,
            progress_tick: 2,
            window_min: 0,
            window_max: 5,
            frame_crc: 0,
            state_hash: None,
            ack_set: AckSet::default(),
            commands: Vec::new(),
        });
        let packets = rt.poll_outgoing_packets();
        assert_eq!(packets.len(), 1);
        match &packets[0] {
            Packet::NackRequest(nack) => {
                let ranges = nack.missing.ranges();
                assert_eq!(ranges.len(), 1);
                assert_eq!(ranges[0].start, 1);
                assert_eq!(ranges[0].end, 1);
            }
            other => panic!("expected nack request, got {other:?}"),
        }
    }

    #[test]
    fn multiple_missing_ticks_coalesce_into_ranges() {
        let mut rt = runtime_ready();

        let make_frame = |tick: u32| AuthFramePacket {
            session_id: 7,
            frame_tick: tick,
            progress_tick: tick,
            window_min: 0,
            window_max: 10,
            frame_crc: 0,
            state_hash: None,
            ack_set: AckSet::default(),
            commands: Vec::new(),
        };

        rt.push_authoritative_frame(make_frame(3));
        rt.push_authoritative_frame(make_frame(5));

        let nacks = rt.poll_nack_requests();
        assert_eq!(nacks.len(), 1);
        let ranges: Vec<_> = nacks[0].missing.ranges().to_vec();
        assert_eq!(ranges.len(), 2);
        assert_eq!(ranges[0].start, 1);
        assert_eq!(ranges[0].end, 2);
        assert_eq!(ranges[1].start, 4);
        assert_eq!(ranges[1].end, 4);

        rt.push_authoritative_frame(make_frame(1));
        rt.push_authoritative_frame(make_frame(2));
        rt.push_authoritative_frame(make_frame(4));

        let frames = rt.poll_authoritative_frames();
        assert_eq!(frames.len(), 5);
        for (idx, frame) in frames.iter().enumerate() {
            assert_eq!(frame.frame_tick, (idx as u32) + 1);
        }
        assert!(rt.poll_nack_requests().is_empty());
    }

    #[test]
    fn out_of_order_frames_resend_applies_in_sequence() {
        let mut rt = runtime_ready();

        let make_frame = |tick: u32| AuthFramePacket {
            session_id: 7,
            frame_tick: tick,
            progress_tick: tick,
            window_min: 0,
            window_max: 10,
            frame_crc: 0,
            state_hash: None,
            ack_set: AckSet::default(),
            commands: Vec::new(),
        };

        // Receive ticks 4 and 2 before 1—should mark 1 and 3 as missing.
        rt.push_authoritative_frame(make_frame(4));
        rt.push_authoritative_frame(make_frame(2));

        let nacks = rt.poll_nack_requests();
        assert_eq!(nacks.len(), 1);
        let ranges: Vec<_> = nacks[0].missing.ranges().to_vec();
        assert_eq!(ranges.len(), 2);
        assert_eq!((ranges[0].start, ranges[0].end), (1, 1));
        assert_eq!((ranges[1].start, ranges[1].end), (3, 3));

        // Resend tick 1; only it should become available so far.
        rt.push_authoritative_frame(make_frame(1));
        let frames = rt.poll_authoritative_frames();
        let ticks: Vec<_> = frames.iter().map(|f| f.frame_tick).collect();
        assert_eq!(ticks, vec![1, 2]);

        // Resend tick 3; all buffered frames should flush contiguously.
        rt.push_authoritative_frame(make_frame(3));
        let frames = rt.poll_authoritative_frames();
        let ticks: Vec<_> = frames.iter().map(|f| f.frame_tick).collect();
        assert_eq!(ticks, vec![3, 4]);

        // All gaps should now be cleared and acknowledgements advanced.
        assert!(rt.poll_nack_requests().is_empty());
        assert!(rt.poll_authoritative_frames().is_empty());
    }

    #[test]
    fn redundant_frames_dropped_after_ack() {
        let mut rt = runtime_ready();
        rt.submit_local_cmds(1, vec![vec![0x10]]).unwrap();
        rt.poll_outgoing_packets();

        rt.push_authoritative_frame(AuthFramePacket {
            session_id: 7,
            frame_tick: 1,
            progress_tick: 1,
            window_min: 0,
            window_max: 5,
            frame_crc: 0,
            state_hash: None,
            ack_set: AckSet::default(),
            commands: Vec::new(),
        });
        let _ = rt.poll_authoritative_frames();

        rt.submit_local_cmds(2, vec![vec![0x20]]).unwrap();
        let packets = rt.poll_outgoing_packets();
        assert_eq!(packets.len(), 1);
        match &packets[0] {
            Packet::CommandBundle(bundle) => {
                assert_eq!(bundle.frames.len(), 1);
                assert_eq!(bundle.frames[0].tick, 2);
            }
            other => panic!("expected command bundle, got {other:?}"),
        }
    }

    #[test]
    fn snapshot_packets_buffered_until_polled() {
        let mut rt = runtime_ready();
        let snapshot = SnapshotPacket {
            session_id: 7,
            snapshot_id: 1,
            base_tick: 42,
            chunk_index: 0,
            chunk_count: 1,
            payload: vec![1, 2, 3],
        };
        rt.push_snapshot(snapshot.clone());
        let snapshots = rt.poll_snapshots();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].snapshot_id, 1);
        assert!(rt.poll_snapshots().is_empty());
    }

    #[test]
    fn snapshot_before_handshake_still_buffers() {
        let mut rt = runtime_unready();
        let snapshot = SnapshotPacket {
            session_id: 7,
            snapshot_id: 99,
            base_tick: 100,
            chunk_index: 0,
            chunk_count: 2,
            payload: vec![4, 5, 6],
        };
        rt.push_snapshot(snapshot.clone());
        let stored = rt.poll_snapshots();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].snapshot_id, 99);
    }

    #[test]
    fn state_hash_report_enqueues_bundle() {
        let cfg = test_config();
        let mut rt = ClientRuntime::connect(cfg.clone());
        let mut welcome = welcome_from_cfg(&cfg, 0);
        welcome.state_hash_interval = 30;
        rt.handle_welcome(welcome).expect("welcome succeeds");

        let make_frame = |tick: u32| AuthFramePacket {
            session_id: cfg.session_id.0,
            frame_tick: tick,
            progress_tick: tick,
            window_min: 0,
            window_max: cfg.max_window as u32,
            frame_crc: 0,
            state_hash: None,
            ack_set: AckSet::default(),
            commands: Vec::new(),
        };
        for tick in 1..=30 {
            rt.push_authoritative_frame(make_frame(tick));
        }
        rt.poll_authoritative_frames();

        let hash = 0xAA55_AA55_AA55_AA55;
        rt.report_state_hash(30, hash);
        let packets = rt.poll_outgoing_packets();
        assert_eq!(packets.len(), 1);
        match &packets[0] {
            Packet::CommandBundle(bundle) => {
                assert!(bundle.frames.is_empty());
                assert_eq!(bundle.state_hash, Some(hash));
                assert_eq!(bundle.ack_set.highest_tick(), Some(30));
            }
            other => panic!("expected command bundle, got {other:?}"),
        }
    }

    #[test]
    fn desync_packets_buffered() {
        let mut rt = runtime_ready();
        let packet = DesyncPacket {
            session_id: 7,
            tick: 120,
            expected_hash: 0x1,
            reported_hash: 0x2,
            offenders: vec![0],
        };
        rt.push_desync(packet.clone());
        let events = rt.poll_desync_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0], packet);
        assert!(rt.poll_desync_events().is_empty());
    }

    #[test]
    fn welcome_with_mismatched_protocol_fails() {
        let mut rt = runtime_unready();
        let cfg = test_config();
        let mut welcome = welcome_from_cfg(&cfg, 0);
        welcome.protocol_version += 1;
        let err = rt
            .handle_welcome(welcome)
            .expect_err("protocol mismatch should fail");
        assert!(matches!(err, HandshakeError::ProtocolMismatch { .. }));
        assert!(!rt.is_ready());

        let correct = welcome_from_cfg(&cfg, 0);
        rt.handle_welcome(correct)
            .expect("correct welcome succeeds");
        assert!(rt.is_ready());
    }

    #[test]
    fn assigned_player_and_snapshot_interval_exposed() {
        let cfg = test_config();
        let mut rt = ClientRuntime::connect(cfg.clone());
        assert!(rt.assigned_player().is_none());
        assert_eq!(
            rt.negotiated_snapshot_interval(),
            cfg.handshake.snapshot_interval
        );
        assert_eq!(rt.negotiated_state_hash_interval(), 0);

        let mut welcome = welcome_from_cfg(&cfg, 0);
        welcome.assigned_player = 3;
        welcome.snapshot_interval = 90;
        welcome.state_hash_interval = 60;
        rt.handle_welcome(welcome).expect("welcome succeeds");
        assert_eq!(rt.assigned_player(), Some(3));
        assert_eq!(rt.negotiated_snapshot_interval(), 90);
        assert_eq!(rt.negotiated_state_hash_interval(), 60);
    }

    #[test]
    fn duplicate_welcome_is_rejected() {
        let mut rt = runtime_ready();
        let cfg = test_config();
        let duplicate = welcome_from_cfg(&cfg, 0);
        let err = rt
            .handle_welcome(duplicate)
            .expect_err("duplicate welcome should fail");
        assert!(matches!(err, HandshakeError::AlreadyCompleted));
    }

    #[test]
    fn credit_exhaustion_requeues_tick() {
        let mut cfg = test_config();
        cfg.max_credit = 1;
        let mut rt = runtime_ready_with_cfg(cfg.clone());
        rt.submit_local_cmds(1, vec![vec![0x01]]).unwrap();
        let err = rt
            .submit_local_cmds(2, vec![vec![0x02]])
            .expect_err("second tick should fail while credit is exhausted");
        assert!(matches!(
            err,
            RuntimeError::Credit(CreditError::CreditExhausted)
        ));

        let packets = rt.poll_outgoing_packets();
        assert_eq!(packets.len(), 1, "only the first tick should be bundled");

        rt.push_authoritative_frame(AuthFramePacket {
            session_id: cfg.session_id.0,
            frame_tick: 1,
            progress_tick: 1,
            window_min: 0,
            window_max: cfg.max_window,
            frame_crc: 0,
            state_hash: None,
            ack_set: AckSet::default(),
            commands: Vec::new(),
        });
        assert_eq!(rt.stats().credit_in_flight, 0);

        rt.submit_local_cmds(2, vec![vec![0x02]]).unwrap();
        assert_eq!(rt.stats().send_high, 2);
        assert_eq!(rt.stats().credit_in_flight, 1);

        let packets = rt.poll_outgoing_packets();
        assert_eq!(packets.len(), 1, "requeued tick should flush after ack");
        match &packets[0] {
            Packet::CommandBundle(bundle) => {
                assert_eq!(bundle.frames.last().map(|frame| frame.tick), Some(2));
            }
            other => panic!("expected command bundle, got {other:?}"),
        }
    }

    #[test]
    fn overlapping_ack_range_clears_pending_local_entries() {
        let mut cfg = test_config();
        cfg.max_credit = 3;
        let mut rt = runtime_ready_with_cfg(cfg.clone());

        for tick in 1..=3 {
            rt.submit_local_cmds(tick, vec![vec![tick as u8]])
                .expect("submit");
        }
        assert_eq!(rt.stats().send_high, 3);
        assert_eq!(rt.stats().credit_in_flight, 3);

        rt.push_authoritative_frame(AuthFramePacket {
            session_id: cfg.session_id.0,
            frame_tick: 1,
            progress_tick: 1,
            window_min: 0,
            window_max: cfg.max_window,
            frame_crc: 0,
            state_hash: None,
            ack_set: AckSet::default(),
            commands: Vec::new(),
        });
        assert_eq!(rt.stats().credit_in_flight, 2);

        let ack_2 = AckSet::new(vec![AckRange::new(1, 2).unwrap()]).unwrap();
        rt.push_authoritative_frame(AuthFramePacket {
            session_id: cfg.session_id.0,
            frame_tick: 2,
            progress_tick: 2,
            window_min: 0,
            window_max: cfg.max_window,
            frame_crc: 0,
            state_hash: None,
            ack_set: ack_2.clone(),
            commands: Vec::new(),
        });
        assert_eq!(rt.stats().credit_in_flight, 1);

        let ack_set = AckSet::new(vec![AckRange::new(1, 3).unwrap()]).unwrap();
        rt.push_authoritative_frame(AuthFramePacket {
            session_id: cfg.session_id.0,
            frame_tick: 3,
            progress_tick: 3,
            window_min: 0,
            window_max: cfg.max_window,
            frame_crc: 0,
            state_hash: None,
            ack_set: ack_set.clone(),
            commands: Vec::new(),
        });
        assert_eq!(rt.stats().ack_high, 3);
        assert_eq!(rt.stats().credit_in_flight, 0);

        let pending_before = rt.pending_local.len();
        let submitted_before = rt.submitted_ticks.len();
        assert!(
            pending_before == 0 && submitted_before == 0,
            "pending_local={pending_before} submitted_ticks={submitted_before}"
        );

        for packet in rt.poll_outgoing_packets() {
            match packet {
                Packet::CommandBundle(bundle) => {
                    assert!(
                        bundle.frames.iter().all(|frame| frame.tick <= 3),
                        "unexpected frame tick beyond acknowledged range"
                    );
                }
                Packet::NackRequest(_) => {
                    panic!("unexpected nack request after overlapping ack set");
                }
                _ => {}
            }
        }
    }
}
