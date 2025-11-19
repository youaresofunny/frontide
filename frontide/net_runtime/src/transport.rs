//! Transport integration helpers for the NSNM client runtime.
//!
//! The transport layer exposes a simple, packet-oriented interface so callers
//! can plug in UDP, QUIC, or in-process loopback channels without coupling the
//! deterministic runtime logic to any specific socket API. Each endpoint owns a
//! [`ClientRuntime`] and drains inbound packets into it while forwarding the
//! runtime's outgoing queue back through the provided channel.

use std::io::{self, ErrorKind};
use std::net::{SocketAddr, UdpSocket};

use frontide_net_proto::{
    AuthFramePacket, DesyncPacket, Packet, PacketDecodeError, PacketEncodeError, SnapshotPacket,
};
use thiserror::Error;

use crate::{ClientRuntime, ConnectCfg, HandshakeError, RuntimeError, RuntimeStats};

/// Maximum UDP datagram size supported by the runtime.
const UDP_MAX_DATAGRAM: usize = 64 * 1024;

/// Errors surfaced while interacting with the transport channel.
#[derive(Debug, Error)]
pub enum TransportError {
    /// Underlying I/O error emitted by the channel implementation.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Packet serialisation failed.
    #[error("packet encode error: {0}")]
    Encode(#[from] PacketEncodeError),
    /// Packet deserialisation failed.
    #[error("packet decode error: {0}")]
    Decode(#[from] PacketDecodeError),
    /// Generic channel failure.
    #[error("transport error: {0}")]
    Other(String),
}

impl TransportError {
    /// Creates an ad-hoc transport error.
    pub fn other(msg: impl Into<String>) -> Self {
        Self::Other(msg.into())
    }
}

/// Abstraction over a packet-capable channel between the client and authority.
pub trait ClientChannel {
    /// Receives the next packet if available.
    fn recv(&mut self) -> Result<Option<Packet>, TransportError>;
    /// Sends a packet to the authority.
    fn send(&mut self, packet: Packet) -> Result<(), TransportError>;
}

/// UDP-based implementation of [`ClientChannel`].
#[derive(Debug)]
pub struct UdpClientChannel {
    socket: UdpSocket,
    remote: SocketAddr,
    recv_buf: Vec<u8>,
}

impl UdpClientChannel {
    /// Binds to `bind_addr` and configures the remote authority endpoint.
    pub fn new(bind_addr: SocketAddr, remote: SocketAddr) -> Result<Self, TransportError> {
        let socket = UdpSocket::bind(bind_addr)?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            remote,
            recv_buf: vec![0; UDP_MAX_DATAGRAM],
        })
    }

    /// Returns the local socket address assigned to the channel.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// Returns the remote authority address configured for the channel.
    pub fn remote_addr(&self) -> SocketAddr {
        self.remote
    }
}

impl ClientChannel for UdpClientChannel {
    fn recv(&mut self) -> Result<Option<Packet>, TransportError> {
        loop {
            match self.socket.recv_from(&mut self.recv_buf) {
                Ok((len, addr)) => {
                    if addr != self.remote {
                        continue;
                    }
                    let packet = Packet::decode(&self.recv_buf[..len])?;
                    return Ok(Some(packet));
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => return Ok(None),
                Err(err) => return Err(TransportError::Io(err)),
            }
        }
    }

    fn send(&mut self, packet: Packet) -> Result<(), TransportError> {
        let bytes = packet.encode()?;
        self.socket.send_to(&bytes, self.remote)?;
        Ok(())
    }
}

/// Convenience wrapper that binds a [`ClientRuntime`] to a transport channel.
#[derive(Debug)]
pub struct ClientEndpoint<C: ClientChannel> {
    runtime: ClientRuntime,
    channel: C,
}

impl<C: ClientChannel> ClientEndpoint<C> {
    /// Creates a new endpoint using the supplied runtime configuration and channel.
    pub fn new(cfg: ConnectCfg, channel: C) -> Self {
        Self {
            runtime: ClientRuntime::connect(cfg),
            channel,
        }
    }

    /// Returns an immutable view of the underlying runtime.
    pub fn runtime(&self) -> &ClientRuntime {
        &self.runtime
    }

    /// Returns a mutable view of the underlying runtime.
    pub fn runtime_mut(&mut self) -> &mut ClientRuntime {
        &mut self.runtime
    }

    /// Returns a snapshot of runtime statistics.
    pub fn stats(&self) -> RuntimeStats {
        self.runtime.stats()
    }

    /// Returns the assigned player index if provided by the authority.
    pub fn assigned_player(&self) -> Option<u8> {
        self.runtime.assigned_player()
    }

    /// Returns the negotiated snapshot interval (ticks).
    pub fn snapshot_interval(&self) -> u16 {
        self.runtime.negotiated_snapshot_interval()
    }

    /// Queues the local state hash to piggyback on the next bundle.
    pub fn report_state_hash(&mut self, tick: u32, hash: u64) {
        self.runtime.report_state_hash(tick, hash);
    }

    /// Submits local commands for the specified tick.
    pub fn submit_local_cmds(
        &mut self,
        tick: u32,
        commands: Vec<Vec<u8>>,
    ) -> Result<(), RuntimeError> {
        self.runtime.submit_local_cmds(tick, commands)
    }

    /// Advances the admissible window after the simulation progresses.
    pub fn advance_window(&mut self, progress_tick: u32) {
        self.runtime.advance_window(progress_tick);
    }

    /// Drains authoritative frames that became contiguous.
    pub fn poll_authoritative_frames(&mut self) -> Vec<AuthFramePacket> {
        self.runtime.poll_authoritative_frames()
    }

    /// Drains pending snapshot chunks received from the authority.
    pub fn poll_snapshots(&mut self) -> Vec<SnapshotPacket> {
        self.runtime.poll_snapshots()
    }

    /// Drains desync diagnostics emitted by the authority.
    pub fn poll_desyncs(&mut self) -> Vec<DesyncPacket> {
        self.runtime.poll_desync_events()
    }

    /// Pumps the transport, ingesting inbound packets and flushing the runtime's outbox.
    pub fn tick(&mut self) -> Result<(), TransportError> {
        while let Some(packet) = self.channel.recv()? {
            match packet {
                Packet::AuthoritativeFrame(frame) => self.runtime.push_authoritative_frame(frame),
                Packet::Welcome(welcome) => match self.runtime.handle_welcome(welcome) {
                    Ok(()) => {}
                    Err(HandshakeError::AlreadyCompleted) => {
                        // Authorities may retransmit welcome packets; ignore benign duplicates.
                    }
                    Err(err) => return Err(TransportError::other(err.to_string())),
                },
                Packet::Snapshot(snapshot) => {
                    self.runtime.push_snapshot(snapshot);
                }
                Packet::Desync(report) => {
                    self.runtime.push_desync(report);
                }
                Packet::Hello(_) | Packet::CommandBundle(_) | Packet::NackRequest(_) => {
                    // Authority should not emit these towards the client. Swallow quietly for now.
                }
            }
        }

        let outgoing = self.runtime.poll_outgoing_packets();
        for packet in outgoing {
            self.channel.send(packet)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HandshakeCfg;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use frontide_net_proto::{
        AckRange, AckSet, AuthFramePacket, FrameCommand, WelcomePacket, WindowConfig,
    };

    #[derive(Default)]
    struct MockChannelState {
        inbound: VecDeque<Packet>,
        outbound: Vec<Packet>,
    }

    #[derive(Clone, Default)]
    struct MockChannel {
        state: Rc<RefCell<MockChannelState>>,
    }

    impl MockChannel {
        fn state(&self) -> Rc<RefCell<MockChannelState>> {
            self.state.clone()
        }
    }

    impl ClientChannel for MockChannel {
        fn recv(&mut self) -> Result<Option<Packet>, TransportError> {
            let mut state = self.state.borrow_mut();
            Ok(state.inbound.pop_front())
        }

        fn send(&mut self, packet: Packet) -> Result<(), TransportError> {
            self.state.borrow_mut().outbound.push(packet);
            Ok(())
        }
    }

    fn default_cfg() -> ConnectCfg {
        let mut handshake = HandshakeCfg::default();
        handshake.max_window = 32;
        handshake.grace_ticks = 0;
        handshake.input_lead = 1;
        handshake.client_tag = "transport-test".to_string();
        ConnectCfg {
            session_id: crate::SessionId(1),
            start_tick: 0,
            input_lead: 1,
            max_window: 32,
            max_credit: 4,
            handshake,
        }
    }

    fn make_welcome(handshake: &HandshakeCfg, session_id: u32, player: u8) -> WelcomePacket {
        WelcomePacket {
            protocol_version: handshake.protocol_version,
            session_id,
            assigned_player: player,
            sim_tick_rate: handshake.sim_tick_rate,
            command_schema_crc: handshake.command_schema_crc,
            checksum_kind: handshake.checksum_kind,
            fog_policy: handshake.fog_policy,
            capabilities: handshake.capabilities,
            window: WindowConfig::new(
                handshake.max_window,
                handshake.grace_ticks,
                handshake.input_lead,
            ),
            authority_nonce: 99,
            snapshot_interval: handshake.snapshot_interval,
            state_hash_interval: 0,
            signature: None,
        }
    }

    #[test]
    fn tick_sends_pending_packets() {
        let channel = MockChannel::default();
        let state = channel.state();
        let cfg = default_cfg();
        let mut endpoint = ClientEndpoint::new(cfg.clone(), channel);
        endpoint
            .runtime_mut()
            .handle_welcome(make_welcome(&cfg.handshake, 1, 0))
            .unwrap();

        endpoint
            .submit_local_cmds(1, vec![vec![0xAA]])
            .expect("submit");
        endpoint.tick().expect("tick");

        let outbound = &state.borrow().outbound;
        assert_eq!(outbound.len(), 1);
        match &outbound[0] {
            Packet::CommandBundle(bundle) => {
                assert_eq!(bundle.frames.len(), 1);
                assert_eq!(bundle.frames[0].tick, 1);
            }
            other => panic!("unexpected outbound packet: {other:?}"),
        }
    }

    #[test]
    fn tick_ingests_authoritative_frames() {
        let channel = MockChannel::default();
        let state = channel.state();
        let cfg = default_cfg();
        let mut endpoint = ClientEndpoint::new(cfg.clone(), channel);
        endpoint
            .runtime_mut()
            .handle_welcome(make_welcome(&cfg.handshake, 1, 0))
            .unwrap();

        state
            .borrow_mut()
            .inbound
            .push_back(Packet::AuthoritativeFrame(AuthFramePacket {
                session_id: 1,
                frame_tick: 1,
                progress_tick: 1,
                window_min: 0,
                window_max: 5,
                frame_crc: 0,
                state_hash: None,
                ack_set: AckSet::default(),
                commands: vec![FrameCommand {
                    player_id: 0,
                    payload: vec![1, 2, 3],
                }],
            }));

        endpoint.tick().expect("tick");
        let frames = endpoint.poll_authoritative_frames();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].frame_tick, 1);
        assert_eq!(frames[0].commands.len(), 1);
    }

    #[test]
    fn outgoing_includes_nack_packets() {
        let channel = MockChannel::default();
        let state = channel.state();
        let cfg = default_cfg();
        let mut endpoint = ClientEndpoint::new(cfg.clone(), channel);
        endpoint
            .runtime_mut()
            .handle_welcome(make_welcome(&cfg.handshake, 1, 0))
            .unwrap();

        // Inject an out-of-order authoritative frame to trigger a NACK.
        state
            .borrow_mut()
            .inbound
            .push_back(Packet::AuthoritativeFrame(AuthFramePacket {
                session_id: 1,
                frame_tick: 2,
                progress_tick: 2,
                window_min: 0,
                window_max: 5,
                frame_crc: 0,
                state_hash: None,
                ack_set: AckSet::default(),
                commands: Vec::new(),
            }));

        endpoint.tick().expect("tick");
        let outbound = state.borrow().outbound.clone();
        assert_eq!(outbound.len(), 1);
        assert!(matches!(outbound[0], Packet::NackRequest(_)));
    }

    #[test]
    fn submissions_blocked_before_handshake() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut endpoint = ClientEndpoint::new(default_cfg(), channel);

        let err = endpoint
            .submit_local_cmds(1, vec![vec![1]])
            .expect_err("handshake should gate submissions");
        assert!(matches!(err, RuntimeError::HandshakeNotReady));

        endpoint.tick().expect("tick without panic");
        let outbound = state.borrow().outbound.clone();
        assert_eq!(outbound.len(), 1);
        assert!(matches!(outbound[0], Packet::Hello(_)));
    }

    #[test]
    fn snapshots_flow_through_endpoint() {
        let channel = MockChannel::default();
        let state = channel.state();
        let mut cfg = default_cfg();
        cfg.handshake.snapshot_interval = 120;
        let mut endpoint = ClientEndpoint::new(cfg.clone(), channel);

        endpoint.tick().expect("hello tick");
        assert_eq!(state.borrow().outbound.len(), 1);

        let welcome = make_welcome(&cfg.handshake, 1, 2);
        state
            .borrow_mut()
            .inbound
            .push_back(Packet::Welcome(welcome));
        endpoint.tick().expect("process welcome");
        assert!(endpoint.runtime().is_ready());
        assert_eq!(endpoint.assigned_player(), Some(2));
        assert_eq!(endpoint.snapshot_interval(), 120);

        let snapshot = SnapshotPacket {
            session_id: 1,
            snapshot_id: 42,
            base_tick: 100,
            chunk_index: 0,
            chunk_count: 1,
            payload: vec![1, 2, 3, 4],
        };
        state
            .borrow_mut()
            .inbound
            .push_back(Packet::Snapshot(snapshot.clone()));
        endpoint.tick().expect("ingest snapshot");

        let snapshots = endpoint.poll_snapshots();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].snapshot_id, 42);
        assert_eq!(snapshots[0].payload, snapshot.payload);
    }

    #[test]
    fn duplicate_frames_after_ack_gap_do_not_resend_old_payloads() {
        let channel = MockChannel::default();
        let state = channel.state();
        let cfg = default_cfg();
        let mut endpoint = ClientEndpoint::new(cfg.clone(), channel);
        endpoint
            .runtime_mut()
            .handle_welcome(make_welcome(&cfg.handshake, 1, 0))
            .unwrap();

        for tick in 1..=3 {
            endpoint
                .submit_local_cmds(tick, vec![vec![tick as u8]])
                .expect("submit local command");
        }
        endpoint.tick().expect("flush submissions");
        {
            state.borrow_mut().outbound.clear();
        }

        let ack_1 = AckSet::new(vec![AckRange::new(1, 1).unwrap()]).unwrap();
        let frame_1 = AuthFramePacket {
            session_id: 1,
            frame_tick: 1,
            progress_tick: 1,
            window_min: 0,
            window_max: 16,
            frame_crc: 0,
            state_hash: None,
            ack_set: ack_1,
            commands: Vec::new(),
        };

        let ack_3 = AckSet::new(vec![AckRange::new(1, 3).unwrap()]).unwrap();
        let frame_3 = AuthFramePacket {
            session_id: 1,
            frame_tick: 3,
            progress_tick: 3,
            window_min: 0,
            window_max: 16,
            frame_crc: 0,
            state_hash: None,
            ack_set: ack_3,
            commands: Vec::new(),
        };

        {
            let mut inbound = state.borrow_mut();
            inbound
                .inbound
                .push_back(Packet::AuthoritativeFrame(frame_1));
            inbound
                .inbound
                .push_back(Packet::AuthoritativeFrame(frame_3.clone()));
            inbound
                .inbound
                .push_back(Packet::AuthoritativeFrame(frame_3));
        }

        endpoint.tick().expect("process out-of-order frames");
        {
            let outbound = state.borrow();
            assert!(
                outbound
                    .outbound
                    .iter()
                    .any(|packet| matches!(packet, Packet::NackRequest(_))),
                "missing tick should trigger a NACK request"
            );
        }
        {
            state.borrow_mut().outbound.clear();
        }
        assert_eq!(endpoint.stats().ack_high, 3);

        endpoint
            .submit_local_cmds(4, vec![vec![0x40]])
            .expect("submit next tick");
        endpoint.tick().expect("flush post-gap submission");

        let outbound = state.borrow();
        let bundles: Vec<_> = outbound
            .outbound
            .iter()
            .filter_map(|packet| match packet {
                Packet::CommandBundle(bundle) => Some(bundle),
                _ => None,
            })
            .collect();
        assert_eq!(
            bundles.len(),
            1,
            "expected a single command bundle after gap recovery"
        );
        let bundle = bundles[0];
        assert_eq!(bundle.frames.len(), 1);
        assert_eq!(bundle.frames[0].tick, 4);
    }
}
