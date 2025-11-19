#![deny(missing_docs)]

//! Binary packet specifications for the NSNM v1 networking stack.
//!
//! The data structures defined here intentionally avoid any transport-specific
//! dependencies so they can be shared between the authority (server), clients,
//! tooling, and offline verification pipelines.

use std::fmt;
use std::str;

use thiserror::Error;

/// Current protocol version supported by this build.
pub const PROTOCOL_VERSION: u16 = 1;

/// Maximum length (in bytes) for optional Ed25519 signatures bundled with
/// handshake messages.
pub const MAX_SIGNATURE_LEN: usize = 64;

/// Maximum number of acknowledgement ranges carried in a single packet.
pub const MAX_ACK_RANGES: usize = 128;

/// Maximum number of command frames the client is allowed to batch per bundle.
pub const MAX_FRAMES_PER_PACKET: usize = 16;

/// Maximum number of authoritative commands per frame packet.
pub const MAX_FRAME_COMMANDS: usize = 64;

/// Upper bound for any blob payload (commands, frame deltas, etc.).
pub const MAX_BLOB_BYTES: usize = 16 * 1024;

/// Maximum snapshot chunk size.
pub const MAX_SNAPSHOT_CHUNK: usize = 64 * 1024;

/// Maximum number of bytes permitted for client handshake tags.
pub const MAX_CLIENT_TAG_BYTES: usize = 64;

/// Packet type discriminant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PacketKind {
    /// Client → server handshake initiation.
    Hello = 0x01,
    /// Server → client handshake acknowledgement.
    Welcome = 0x02,
    /// Client → server command submission bundle.
    CommandBundle = 0x03,
    /// Server → client authoritative frame broadcast.
    AuthoritativeFrame = 0x04,
    /// Client → server NACK request for missing frames.
    NackRequest = 0x05,
    /// Server → client snapshot chunk for (re)join.
    Snapshot = 0x06,
    /// Server → client desync report (diagnostic path).
    Desync = 0x07,
}

impl PacketKind {
    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x01 => Some(Self::Hello),
            0x02 => Some(Self::Welcome),
            0x03 => Some(Self::CommandBundle),
            0x04 => Some(Self::AuthoritativeFrame),
            0x05 => Some(Self::NackRequest),
            0x06 => Some(Self::Snapshot),
            0x07 => Some(Self::Desync),
            _ => None,
        }
    }
}

/// Checksum algorithms supported by the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ChecksumKind {
    /// XXH3 64-bit checksum (fast, deterministic).
    Xxh3 = 0x00,
    /// Blake3 64-bit truncated hash.
    Blake3 = 0x01,
}

impl ChecksumKind {
    fn as_byte(self) -> u8 {
        self as u8
    }

    fn from_byte(value: u8) -> Result<Self, PacketDecodeError> {
        match value {
            0x00 => Ok(Self::Xxh3),
            0x01 => Ok(Self::Blake3),
            other => Err(PacketDecodeError::InvalidEnum {
                field: "checksum_kind",
                value: other,
            }),
        }
    }
}

/// Fog-of-war distribution policy advertised for the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FogPolicy {
    /// Full visibility (debug/testing).
    FullVisibility = 0,
    /// Fog-secure mode (authoritative filtering).
    FogSecure = 1,
}

impl FogPolicy {
    fn as_byte(self) -> u8 {
        self as u8
    }

    fn from_byte(value: u8) -> Result<Self, PacketDecodeError> {
        match value {
            0 => Ok(Self::FullVisibility),
            1 => Ok(Self::FogSecure),
            other => Err(PacketDecodeError::InvalidEnum {
                field: "fog_policy",
                value: other,
            }),
        }
    }
}

/// Capability flags negotiated during the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CapabilityFlags(pub u32);

impl CapabilityFlags {
    /// No optional capabilities enabled.
    pub const NONE: Self = Self(0);
    /// Signature support (Ed25519) requested/offered.
    pub const SIGNING: Self = Self(1 << 0);
    /// Snapshot streaming supported.
    pub const SNAPSHOT_STREAM: Self = Self(1 << 1);
    /// Fog-secure mode supported.
    pub const FOG_SECURE: Self = Self(1 << 2);

    /// Returns the underlying bitfield.
    pub fn bits(self) -> u32 {
        self.0
    }

    /// Checks whether all bits in `other` are present.
    pub fn contains(self, other: CapabilityFlags) -> bool {
        (self.0 & other.0) == other.0
    }
}

impl fmt::Display for CapabilityFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:08x}", self.0)
    }
}

/// Sliding-window configuration communicated by the authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowConfig {
    /// Maximum in-flight window slots per peer.
    pub max_window: u16,
    /// Grace ticks used to seal authoritative frames.
    pub grace_ticks: u16,
    /// Expected client input lead (ticks ahead of authority tick).
    pub input_lead: u8,
}

impl WindowConfig {
    /// Creates a new window configuration.
    pub const fn new(max_window: u16, grace_ticks: u16, input_lead: u8) -> Self {
        Self {
            max_window,
            grace_ticks,
            input_lead,
        }
    }
}

/// Client → server handshake payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelloPacket {
    /// Protocol version requested by the client.
    pub protocol_version: u16,
    /// Requested simulation tick rate (Hz).
    pub sim_tick_rate: u16,
    /// CRC of the command schema currently loaded by the client.
    pub command_schema_crc: u32,
    /// Preferred checksum algorithm.
    pub checksum_kind: ChecksumKind,
    /// Desired fog-of-war mode.
    pub fog_policy: FogPolicy,
    /// Capability bits advertised by the client.
    pub capabilities: CapabilityFlags,
    /// Random nonce to avoid reflection attacks.
    pub client_nonce: u64,
    /// Human-readable client tag (build identifier, optional).
    pub client_tag: String,
    /// Optional signature payload (present when SIGNING capability is set).
    pub signature: Option<Vec<u8>>,
}

/// Server → client handshake payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WelcomePacket {
    /// Protocol version accepted by the server.
    pub protocol_version: u16,
    /// Assigned session identifier (unique per connection).
    pub session_id: u32,
    /// Player slot assigned to the client.
    pub assigned_player: u8,
    /// Simulation tick rate the server will enforce.
    pub sim_tick_rate: u16,
    /// CRC of the command schema expected by the server.
    pub command_schema_crc: u32,
    /// Checksum algorithm the authority will use.
    pub checksum_kind: ChecksumKind,
    /// Fog policy enforced for this session.
    pub fog_policy: FogPolicy,
    /// Capability set granted by the authority.
    pub capabilities: CapabilityFlags,
    /// Sliding window configuration.
    pub window: WindowConfig,
    /// Authority-provided nonce (used for hashing seed).
    pub authority_nonce: u64,
    /// Snapshot interval in ticks (0 disables snapshots).
    pub snapshot_interval: u16,
    /// Rolling state hash interval (0 disables comparison).
    pub state_hash_interval: u16,
    /// Optional authority signature.
    pub signature: Option<Vec<u8>>,
}

/// Command frame bundled by the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandFrame {
    /// Simulation tick the commands target.
    pub tick: u32,
    /// Binary command payload (engine-level encoding).
    pub payload: Vec<u8>,
}

/// Client → server command bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandBundlePacket {
    /// Session identifier (for demux on shared sockets).
    pub session_id: u32,
    /// Acknowledgement set for frames the client has processed.
    pub ack_set: AckSet,
    /// Optional rolling state hash (piggybacked every K ticks).
    pub state_hash: Option<u64>,
    /// Batched command frames ordered by tick.
    pub frames: Vec<CommandFrame>,
}

/// Authoritative command entry contained in server frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameCommand {
    /// Player that issued the command.
    pub player_id: u8,
    /// Binary payload of the command.
    pub payload: Vec<u8>,
}

/// Server → client authoritative frame payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthFramePacket {
    /// Session identifier.
    pub session_id: u32,
    /// Tick represented by this authoritative frame.
    pub frame_tick: u32,
    /// Highest tick the authority has completed.
    pub progress_tick: u32,
    /// Lower bound of the admissible client window (inclusive).
    pub window_min: u32,
    /// Upper bound of the admissible client window (inclusive).
    pub window_max: u32,
    /// CRC across the canonical command stream for this frame.
    pub frame_crc: u64,
    /// Optional rolling state hash for validation.
    pub state_hash: Option<u64>,
    /// Acknowledgement set for commands received from the client.
    pub ack_set: AckSet,
    /// Commands executed during this frame (in canonical order).
    pub commands: Vec<FrameCommand>,
}

/// Client → server request for missing frame ticks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NackRequestPacket {
    /// Session identifier.
    pub session_id: u32,
    /// Ranges of ticks the client is missing.
    pub missing: AckSet,
}

/// Server → client snapshot chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotPacket {
    /// Session identifier.
    pub session_id: u32,
    /// Snapshot identifier (monotonic per session).
    pub snapshot_id: u32,
    /// Base tick captured by the snapshot.
    pub base_tick: u32,
    /// Zero-based chunk index.
    pub chunk_index: u16,
    /// Total number of chunks for this snapshot.
    pub chunk_count: u16,
    /// Binary chunk payload.
    pub payload: Vec<u8>,
}

/// Server → client desync diagnostic message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesyncPacket {
    /// Session identifier.
    pub session_id: u32,
    /// Tick at which the desync was detected.
    pub tick: u32,
    /// Hash recorded by the authority.
    pub expected_hash: u64,
    /// Hash reported by the client.
    pub reported_hash: u64,
    /// List of player identifiers believed to be desynchronised.
    pub offenders: Vec<u8>,
}

/// A packet emitted or received by the NSNM protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packet {
    /// Client → server handshake.
    Hello(HelloPacket),
    /// Server → client handshake.
    Welcome(WelcomePacket),
    /// Client → server command bundle.
    CommandBundle(CommandBundlePacket),
    /// Server → client authoritative frame.
    AuthoritativeFrame(AuthFramePacket),
    /// Client → server NACK request.
    NackRequest(NackRequestPacket),
    /// Server → client snapshot chunk.
    Snapshot(SnapshotPacket),
    /// Server → client desync report.
    Desync(DesyncPacket),
}

impl Packet {
    /// Returns the packet kind.
    pub fn kind(&self) -> PacketKind {
        match self {
            Packet::Hello(_) => PacketKind::Hello,
            Packet::Welcome(_) => PacketKind::Welcome,
            Packet::CommandBundle(_) => PacketKind::CommandBundle,
            Packet::AuthoritativeFrame(_) => PacketKind::AuthoritativeFrame,
            Packet::NackRequest(_) => PacketKind::NackRequest,
            Packet::Snapshot(_) => PacketKind::Snapshot,
            Packet::Desync(_) => PacketKind::Desync,
        }
    }

    /// Serialises the packet into an owned byte vector.
    pub fn encode(&self) -> Result<Vec<u8>, PacketEncodeError> {
        let mut buf = Vec::with_capacity(64);
        buf.push(self.kind() as u8);
        match self {
            Packet::Hello(payload) => encode_hello(payload, &mut buf)?,
            Packet::Welcome(payload) => encode_welcome(payload, &mut buf)?,
            Packet::CommandBundle(payload) => encode_command_bundle(payload, &mut buf)?,
            Packet::AuthoritativeFrame(payload) => encode_auth_frame(payload, &mut buf)?,
            Packet::NackRequest(payload) => encode_nack(payload, &mut buf)?,
            Packet::Snapshot(payload) => encode_snapshot(payload, &mut buf)?,
            Packet::Desync(payload) => encode_desync(payload, &mut buf)?,
        }
        Ok(buf)
    }

    /// Deserialises a packet from a byte slice.
    pub fn decode(bytes: &[u8]) -> Result<Self, PacketDecodeError> {
        if bytes.is_empty() {
            return Err(PacketDecodeError::UnexpectedEof);
        }
        let kind_byte = bytes[0];
        let kind = PacketKind::from_byte(kind_byte)
            .ok_or(PacketDecodeError::UnknownPacket { kind: kind_byte })?;
        let mut cursor = 1usize;
        let packet = match kind {
            PacketKind::Hello => Packet::Hello(decode_hello(bytes, &mut cursor)?),
            PacketKind::Welcome => Packet::Welcome(decode_welcome(bytes, &mut cursor)?),
            PacketKind::CommandBundle => {
                Packet::CommandBundle(decode_command_bundle(bytes, &mut cursor)?)
            }
            PacketKind::AuthoritativeFrame => {
                Packet::AuthoritativeFrame(decode_auth_frame(bytes, &mut cursor)?)
            }
            PacketKind::NackRequest => Packet::NackRequest(decode_nack(bytes, &mut cursor)?),
            PacketKind::Snapshot => Packet::Snapshot(decode_snapshot(bytes, &mut cursor)?),
            PacketKind::Desync => Packet::Desync(decode_desync(bytes, &mut cursor)?),
        };
        if cursor != bytes.len() {
            return Err(PacketDecodeError::TrailingData(bytes.len() - cursor));
        }
        Ok(packet)
    }
}

/// An inclusive acknowledgement range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AckRange {
    /// First acknowledged tick.
    pub start: u32,
    /// Last acknowledged tick (inclusive).
    pub end: u32,
}

impl AckRange {
    /// Constructs a new inclusive range.
    pub fn new(start: u32, end: u32) -> Result<Self, PacketDecodeError> {
        if start > end {
            return Err(PacketDecodeError::InvalidRange { start, end });
        }
        Ok(Self { start, end })
    }

    /// Number of ticks represented by the range.
    pub fn len(&self) -> u32 {
        (self.end - self.start) + 1
    }
}

/// Set of acknowledgement ranges.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AckSet {
    ranges: Vec<AckRange>,
}

impl AckSet {
    /// Creates a new acknowledgement set ensuring ordering and bounds.
    pub fn new(mut ranges: Vec<AckRange>) -> Result<Self, PacketDecodeError> {
        if ranges.len() > MAX_ACK_RANGES {
            return Err(PacketDecodeError::TooManyRanges {
                count: ranges.len(),
                max: MAX_ACK_RANGES,
            });
        }
        ranges.sort_by_key(|r| r.start);
        let mut prev_start: Option<u32> = None;
        let mut prev_end: Option<u32> = None;
        for range in &ranges {
            if let Some(prev) = prev_start {
                if range.start == prev {
                    return Err(PacketDecodeError::DuplicateAckRangeStart { start: range.start });
                }
            }
            if let Some(prev) = prev_end {
                if range.start <= prev {
                    return Err(PacketDecodeError::OverlappingAckRanges {
                        prev_end: prev,
                        next_start: range.start,
                    });
                }
            }
            prev_start = Some(range.start);
            prev_end = Some(range.end);
        }
        Ok(Self { ranges })
    }

    /// Returns the ranges contained in the set.
    pub fn ranges(&self) -> &[AckRange] {
        &self.ranges
    }

    /// Number of ranges.
    pub fn len(&self) -> usize {
        self.ranges.len()
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Returns the highest tick acknowledged within the set.
    pub fn highest_tick(&self) -> Option<u32> {
        self.ranges.last().map(|range| range.end)
    }
}

impl From<Vec<AckRange>> for AckSet {
    fn from(ranges: Vec<AckRange>) -> Self {
        Self { ranges }
    }
}

/// Errors produced while encoding packets.
#[derive(Debug, Error)]
pub enum PacketEncodeError {
    /// Provided blob exceeded the protocol limits.
    #[error("blob too large: {size} bytes (limit {max})")]
    BlobTooLarge {
        /// Size of the offending blob.
        size: usize,
        /// Maximum blob size permitted by the protocol.
        max: usize,
    },
    /// Attempted to encode more items than the protocol allows.
    #[error("too many {what}: {count} (limit {max})")]
    TooManyItems {
        /// Short label describing the offending collection.
        what: &'static str,
        /// Actual number of items.
        count: usize,
        /// Maximum permitted items.
        max: usize,
    },
    /// Provided signature exceeds the configured limit.
    #[error("signature too long: {len} bytes (limit {max})")]
    SignatureTooLong {
        /// Signature length provided by the caller.
        len: usize,
        /// Maximum allowed signature bytes.
        max: usize,
    },
}

/// Errors encountered while decoding packets.
#[derive(Debug, Error)]
pub enum PacketDecodeError {
    /// Packet was truncated unexpectedly.
    #[error("unexpected end of packet")]
    UnexpectedEof,
    /// Packet type not understood.
    #[error("unknown packet kind 0x{kind:02x}")]
    UnknownPacket {
        /// Raw discriminator byte.
        kind: u8,
    },
    /// Varint failed to decode (too many continuation bytes).
    #[error("invalid varint encoding")]
    InvalidVarint,
    /// Enum discriminant was invalid.
    #[error("invalid enum for {field}: 0x{value:02x}")]
    InvalidEnum {
        /// Name of the enum for diagnostics.
        field: &'static str,
        /// Raw value encountered.
        value: u8,
    },
    /// Start > end when decoding ranges.
    #[error("invalid range: start {start} > end {end}")]
    InvalidRange {
        /// Range start as decoded.
        start: u32,
        /// Range end as decoded.
        end: u32,
    },
    /// Too many acknowledgement ranges supplied in packet.
    #[error("too many ranges: {count} (limit {max})")]
    TooManyRanges {
        /// Number of ranges encountered.
        count: usize,
        /// Configured maximum number of ranges.
        max: usize,
    },
    /// Duplicate range start encountered.
    #[error("duplicate acknowledgement range start {start}")]
    DuplicateAckRangeStart {
        /// Duplicate tick value.
        start: u32,
    },
    /// Overlapping acknowledgement ranges detected.
    #[error("overlapping ack ranges: prev end {prev_end}, next start {next_start}")]
    OverlappingAckRanges {
        /// End of the previous range.
        prev_end: u32,
        /// Start of the subsequent range.
        next_start: u32,
    },
    /// Blob exceeded protocol limit.
    #[error("blob too large: {size} bytes (limit {max})")]
    BlobTooLarge {
        /// Blob size read from the packet.
        size: usize,
        /// Maximum permitted blob size.
        max: usize,
    },
    /// Provided signature exceeds maximum length.
    #[error("signature too long: {len} bytes (limit {max})")]
    SignatureTooLong {
        /// Length of the signature encountered.
        len: usize,
        /// Signature byte limit.
        max: usize,
    },
    /// UTF-8 decoding failure.
    #[error("utf8 error: {0}")]
    Utf8(#[from] str::Utf8Error),
    /// Extra bytes remained after decoding.
    #[error("trailing data in packet ({0} bytes)")]
    TrailingData(usize),
}

/// Errors encountered while decoding bundled command payloads.
#[derive(Debug, Error)]
pub enum CommandPayloadDecodeError {
    /// Wrapper for lower-level packet decode errors.
    #[error(transparent)]
    Packet(#[from] PacketDecodeError),
    /// Command count exceeded protocol limits.
    #[error("command count {count} exceeds maximum {max}")]
    TooManyCommands {
        /// Number of commands encoded in the payload.
        count: usize,
        /// Maximum permitted per payload.
        max: usize,
    },
    /// Payload truncated before the declared command bytes were available.
    #[error("command payload truncated: remaining {remaining} bytes, needed {needed}")]
    Truncated {
        /// Bytes still available.
        remaining: usize,
        /// Bytes required to finish decoding the command.
        needed: usize,
    },
    /// Extra bytes remained after decoding the command list.
    #[error("command payload contains trailing bytes: {remaining}")]
    TrailingBytes {
        /// Surplus byte count after decoding.
        remaining: usize,
    },
}

// === Encoding helpers ===

fn encode_hello(packet: &HelloPacket, out: &mut Vec<u8>) -> Result<(), PacketEncodeError> {
    write_u16(out, packet.protocol_version);
    write_u16(out, packet.sim_tick_rate);
    write_u32(out, packet.command_schema_crc);
    out.push(packet.checksum_kind.as_byte());
    out.push(packet.fog_policy.as_byte());
    write_u32(out, packet.capabilities.bits());
    write_u64(out, packet.client_nonce);
    encode_string(&packet.client_tag, MAX_CLIENT_TAG_BYTES, out)?;
    encode_signature(packet.signature.as_deref(), out)?;
    Ok(())
}

fn decode_hello(bytes: &[u8], cursor: &mut usize) -> Result<HelloPacket, PacketDecodeError> {
    let protocol_version = read_u16(bytes, cursor)?;
    let sim_tick_rate = read_u16(bytes, cursor)?;
    let command_schema_crc = read_u32(bytes, cursor)?;
    let checksum_kind = ChecksumKind::from_byte(read_u8(bytes, cursor)?)?;
    let fog_policy = FogPolicy::from_byte(read_u8(bytes, cursor)?)?;
    let capabilities = CapabilityFlags(read_u32(bytes, cursor)?);
    let client_nonce = read_u64(bytes, cursor)?;
    let client_tag = decode_string(bytes, cursor, MAX_CLIENT_TAG_BYTES)?;
    let signature = decode_signature(bytes, cursor)?;
    Ok(HelloPacket {
        protocol_version,
        sim_tick_rate,
        command_schema_crc,
        checksum_kind,
        fog_policy,
        capabilities,
        client_nonce,
        client_tag,
        signature,
    })
}

fn encode_welcome(packet: &WelcomePacket, out: &mut Vec<u8>) -> Result<(), PacketEncodeError> {
    write_u16(out, packet.protocol_version);
    write_u32(out, packet.session_id);
    out.push(packet.assigned_player);
    write_u16(out, packet.sim_tick_rate);
    write_u32(out, packet.command_schema_crc);
    out.push(packet.checksum_kind.as_byte());
    out.push(packet.fog_policy.as_byte());
    write_u32(out, packet.capabilities.bits());
    write_u16(out, packet.window.max_window);
    write_u16(out, packet.window.grace_ticks);
    out.push(packet.window.input_lead);
    write_u64(out, packet.authority_nonce);
    write_u16(out, packet.snapshot_interval);
    write_u16(out, packet.state_hash_interval);
    encode_signature(packet.signature.as_deref(), out)?;
    Ok(())
}

fn decode_welcome(bytes: &[u8], cursor: &mut usize) -> Result<WelcomePacket, PacketDecodeError> {
    let protocol_version = read_u16(bytes, cursor)?;
    let session_id = read_u32(bytes, cursor)?;
    let assigned_player = read_u8(bytes, cursor)?;
    let sim_tick_rate = read_u16(bytes, cursor)?;
    let command_schema_crc = read_u32(bytes, cursor)?;
    let checksum_kind = ChecksumKind::from_byte(read_u8(bytes, cursor)?)?;
    let fog_policy = FogPolicy::from_byte(read_u8(bytes, cursor)?)?;
    let capabilities = CapabilityFlags(read_u32(bytes, cursor)?);
    let max_window = read_u16(bytes, cursor)?;
    let grace_ticks = read_u16(bytes, cursor)?;
    let input_lead = read_u8(bytes, cursor)?;
    let window = WindowConfig::new(max_window, grace_ticks, input_lead);
    let authority_nonce = read_u64(bytes, cursor)?;
    let snapshot_interval = read_u16(bytes, cursor)?;
    let state_hash_interval = read_u16(bytes, cursor)?;
    let signature = decode_signature(bytes, cursor)?;
    Ok(WelcomePacket {
        protocol_version,
        session_id,
        assigned_player,
        sim_tick_rate,
        command_schema_crc,
        checksum_kind,
        fog_policy,
        capabilities,
        window,
        authority_nonce,
        snapshot_interval,
        state_hash_interval,
        signature,
    })
}

fn encode_command_bundle(
    packet: &CommandBundlePacket,
    out: &mut Vec<u8>,
) -> Result<(), PacketEncodeError> {
    if packet.frames.len() > MAX_FRAMES_PER_PACKET {
        return Err(PacketEncodeError::TooManyItems {
            what: "frames",
            count: packet.frames.len(),
            max: MAX_FRAMES_PER_PACKET,
        });
    }
    write_u32(out, packet.session_id);
    encode_ack_set(&packet.ack_set, out);
    encode_option_u64(packet.state_hash, out);
    encode_varu32(packet.frames.len() as u32, out);
    for frame in &packet.frames {
        encode_varu32(frame.tick, out);
        encode_blob(&frame.payload, MAX_BLOB_BYTES, out)?;
    }
    Ok(())
}

fn decode_command_bundle(
    bytes: &[u8],
    cursor: &mut usize,
) -> Result<CommandBundlePacket, PacketDecodeError> {
    let session_id = read_u32(bytes, cursor)?;
    let ack_set = decode_ack_set(bytes, cursor)?;
    let state_hash = decode_option_u64(bytes, cursor)?;
    let frame_count = decode_varu32(bytes, cursor)? as usize;
    if frame_count > MAX_FRAMES_PER_PACKET {
        return Err(PacketDecodeError::TooManyRanges {
            count: frame_count,
            max: MAX_FRAMES_PER_PACKET,
        });
    }
    let mut frames = Vec::with_capacity(frame_count);
    for _ in 0..frame_count {
        let tick = decode_varu32(bytes, cursor)?;
        let payload = decode_blob(bytes, cursor, MAX_BLOB_BYTES)?;
        frames.push(CommandFrame { tick, payload });
    }
    Ok(CommandBundlePacket {
        session_id,
        ack_set,
        state_hash,
        frames,
    })
}

/// Encodes a list of command payloads into the on-wire bundle representation.
pub fn encode_command_payload(commands: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    encode_varu32(commands.len() as u32, &mut out);
    for command in commands {
        encode_varu32(command.len() as u32, &mut out);
        out.extend_from_slice(command);
    }
    out
}

/// Decodes a bundled command payload into the individual command byte buffers.
pub fn decode_command_payload(payload: &[u8]) -> Result<Vec<Vec<u8>>, CommandPayloadDecodeError> {
    let mut cursor = 0usize;
    let command_count =
        decode_varu32(payload, &mut cursor).map_err(CommandPayloadDecodeError::from)? as usize;
    if command_count > MAX_FRAME_COMMANDS {
        return Err(CommandPayloadDecodeError::TooManyCommands {
            count: command_count,
            max: MAX_FRAME_COMMANDS,
        });
    }
    let mut commands = Vec::with_capacity(command_count);
    for _ in 0..command_count {
        let len =
            decode_varu32(payload, &mut cursor).map_err(CommandPayloadDecodeError::from)? as usize;
        let remaining = payload.len().saturating_sub(cursor);
        if remaining < len {
            return Err(CommandPayloadDecodeError::Truncated {
                remaining,
                needed: len,
            });
        }
        let slice = payload[cursor..cursor + len].to_vec();
        cursor += len;
        commands.push(slice);
    }
    if cursor != payload.len() {
        return Err(CommandPayloadDecodeError::TrailingBytes {
            remaining: payload.len() - cursor,
        });
    }
    Ok(commands)
}

fn encode_auth_frame(packet: &AuthFramePacket, out: &mut Vec<u8>) -> Result<(), PacketEncodeError> {
    if packet.commands.len() > MAX_FRAME_COMMANDS {
        return Err(PacketEncodeError::TooManyItems {
            what: "commands",
            count: packet.commands.len(),
            max: MAX_FRAME_COMMANDS,
        });
    }
    write_u32(out, packet.session_id);
    encode_varu32(packet.frame_tick, out);
    encode_varu32(packet.progress_tick, out);
    encode_varu32(packet.window_min, out);
    encode_varu32(packet.window_max, out);
    write_u64(out, packet.frame_crc);
    encode_option_u64(packet.state_hash, out);
    encode_ack_set(&packet.ack_set, out);
    encode_varu32(packet.commands.len() as u32, out);
    for command in &packet.commands {
        out.push(command.player_id);
        encode_blob(&command.payload, MAX_BLOB_BYTES, out)?;
    }
    Ok(())
}

fn decode_auth_frame(
    bytes: &[u8],
    cursor: &mut usize,
) -> Result<AuthFramePacket, PacketDecodeError> {
    let session_id = read_u32(bytes, cursor)?;
    let frame_tick = decode_varu32(bytes, cursor)?;
    let progress_tick = decode_varu32(bytes, cursor)?;
    let window_min = decode_varu32(bytes, cursor)?;
    let window_max = decode_varu32(bytes, cursor)?;
    let frame_crc = read_u64(bytes, cursor)?;
    let state_hash = decode_option_u64(bytes, cursor)?;
    let ack_set = decode_ack_set(bytes, cursor)?;
    let command_count = decode_varu32(bytes, cursor)? as usize;
    if command_count > MAX_FRAME_COMMANDS {
        return Err(PacketDecodeError::TooManyRanges {
            count: command_count,
            max: MAX_FRAME_COMMANDS,
        });
    }
    let mut commands = Vec::with_capacity(command_count);
    for _ in 0..command_count {
        let player_id = read_u8(bytes, cursor)?;
        let payload = decode_blob(bytes, cursor, MAX_BLOB_BYTES)?;
        commands.push(FrameCommand { player_id, payload });
    }
    Ok(AuthFramePacket {
        session_id,
        frame_tick,
        progress_tick,
        window_min,
        window_max,
        frame_crc,
        state_hash,
        ack_set,
        commands,
    })
}

fn encode_nack(packet: &NackRequestPacket, out: &mut Vec<u8>) -> Result<(), PacketEncodeError> {
    write_u32(out, packet.session_id);
    encode_ack_set(&packet.missing, out);
    Ok(())
}

fn decode_nack(bytes: &[u8], cursor: &mut usize) -> Result<NackRequestPacket, PacketDecodeError> {
    let session_id = read_u32(bytes, cursor)?;
    let missing = decode_ack_set(bytes, cursor)?;
    Ok(NackRequestPacket {
        session_id,
        missing,
    })
}

fn encode_snapshot(packet: &SnapshotPacket, out: &mut Vec<u8>) -> Result<(), PacketEncodeError> {
    if packet.payload.len() > MAX_SNAPSHOT_CHUNK {
        return Err(PacketEncodeError::BlobTooLarge {
            size: packet.payload.len(),
            max: MAX_SNAPSHOT_CHUNK,
        });
    }
    write_u32(out, packet.session_id);
    write_u32(out, packet.snapshot_id);
    encode_varu32(packet.base_tick, out);
    write_u16(out, packet.chunk_index);
    write_u16(out, packet.chunk_count);
    encode_blob(&packet.payload, MAX_SNAPSHOT_CHUNK, out)?;
    Ok(())
}

fn decode_snapshot(bytes: &[u8], cursor: &mut usize) -> Result<SnapshotPacket, PacketDecodeError> {
    let session_id = read_u32(bytes, cursor)?;
    let snapshot_id = read_u32(bytes, cursor)?;
    let base_tick = decode_varu32(bytes, cursor)?;
    let chunk_index = read_u16(bytes, cursor)?;
    let chunk_count = read_u16(bytes, cursor)?;
    let payload = decode_blob(bytes, cursor, MAX_SNAPSHOT_CHUNK)?;
    Ok(SnapshotPacket {
        session_id,
        snapshot_id,
        base_tick,
        chunk_index,
        chunk_count,
        payload,
    })
}

fn encode_desync(packet: &DesyncPacket, out: &mut Vec<u8>) -> Result<(), PacketEncodeError> {
    if packet.offenders.len() > u8::MAX as usize {
        return Err(PacketEncodeError::TooManyItems {
            what: "offenders",
            count: packet.offenders.len(),
            max: u8::MAX as usize,
        });
    }
    write_u32(out, packet.session_id);
    encode_varu32(packet.tick, out);
    write_u64(out, packet.expected_hash);
    write_u64(out, packet.reported_hash);
    encode_varu32(packet.offenders.len() as u32, out);
    out.extend_from_slice(&packet.offenders);
    Ok(())
}

fn decode_desync(bytes: &[u8], cursor: &mut usize) -> Result<DesyncPacket, PacketDecodeError> {
    let session_id = read_u32(bytes, cursor)?;
    let tick = decode_varu32(bytes, cursor)?;
    let expected_hash = read_u64(bytes, cursor)?;
    let reported_hash = read_u64(bytes, cursor)?;
    let offender_len = decode_varu32(bytes, cursor)? as usize;
    let offenders = read_slice(bytes, cursor, offender_len)?.to_vec();
    Ok(DesyncPacket {
        session_id,
        tick,
        expected_hash,
        reported_hash,
        offenders,
    })
}

fn encode_signature(signature: Option<&[u8]>, out: &mut Vec<u8>) -> Result<(), PacketEncodeError> {
    match signature {
        Some(sig) => {
            if sig.len() > MAX_SIGNATURE_LEN {
                return Err(PacketEncodeError::SignatureTooLong {
                    len: sig.len(),
                    max: MAX_SIGNATURE_LEN,
                });
            }
            encode_varu32(sig.len() as u32, out);
            out.extend_from_slice(sig);
        }
        None => encode_varu32(0, out),
    }
    Ok(())
}

fn decode_signature(
    bytes: &[u8],
    cursor: &mut usize,
) -> Result<Option<Vec<u8>>, PacketDecodeError> {
    let len = decode_varu32(bytes, cursor)? as usize;
    if len == 0 {
        return Ok(None);
    }
    if len > MAX_SIGNATURE_LEN {
        return Err(PacketDecodeError::SignatureTooLong {
            len,
            max: MAX_SIGNATURE_LEN,
        });
    }
    Ok(Some(read_slice(bytes, cursor, len)?.to_vec()))
}

fn encode_ack_set(set: &AckSet, out: &mut Vec<u8>) {
    encode_varu32(set.len() as u32, out);
    for range in set.ranges() {
        encode_varu32(range.start, out);
        encode_varu32(range.end, out);
    }
}

fn decode_ack_set(bytes: &[u8], cursor: &mut usize) -> Result<AckSet, PacketDecodeError> {
    let count = decode_varu32(bytes, cursor)? as usize;
    if count > MAX_ACK_RANGES {
        return Err(PacketDecodeError::TooManyRanges {
            count,
            max: MAX_ACK_RANGES,
        });
    }
    let mut ranges = Vec::with_capacity(count);
    for _ in 0..count {
        let start = decode_varu32(bytes, cursor)?;
        let end = decode_varu32(bytes, cursor)?;
        ranges.push(AckRange::new(start, end)?);
    }
    AckSet::new(ranges)
}

fn encode_option_u64(value: Option<u64>, out: &mut Vec<u8>) {
    match value {
        Some(v) => {
            out.push(1);
            write_u64(out, v);
        }
        None => out.push(0),
    }
}

fn decode_option_u64(bytes: &[u8], cursor: &mut usize) -> Result<Option<u64>, PacketDecodeError> {
    let flag = read_u8(bytes, cursor)?;
    match flag {
        0 => Ok(None),
        1 => Ok(Some(read_u64(bytes, cursor)?)),
        other => Err(PacketDecodeError::InvalidEnum {
            field: "option_flag",
            value: other,
        }),
    }
}

fn encode_string(value: &str, max: usize, out: &mut Vec<u8>) -> Result<(), PacketEncodeError> {
    let bytes = value.as_bytes();
    encode_blob(bytes, max, out)
}

fn decode_string(
    bytes: &[u8],
    cursor: &mut usize,
    max: usize,
) -> Result<String, PacketDecodeError> {
    let raw = decode_blob(bytes, cursor, max)?;
    Ok(str::from_utf8(&raw)?.to_owned())
}

fn encode_blob(data: &[u8], max: usize, out: &mut Vec<u8>) -> Result<(), PacketEncodeError> {
    if data.len() > max {
        return Err(PacketEncodeError::BlobTooLarge {
            size: data.len(),
            max,
        });
    }
    encode_varu32(data.len() as u32, out);
    out.extend_from_slice(data);
    Ok(())
}

fn decode_blob(bytes: &[u8], cursor: &mut usize, max: usize) -> Result<Vec<u8>, PacketDecodeError> {
    let len = decode_varu32(bytes, cursor)? as usize;
    if len > max {
        return Err(PacketDecodeError::BlobTooLarge { size: len, max });
    }
    Ok(read_slice(bytes, cursor, len)?.to_vec())
}

fn read_slice<'a>(
    bytes: &'a [u8],
    cursor: &mut usize,
    len: usize,
) -> Result<&'a [u8], PacketDecodeError> {
    if bytes.len().saturating_sub(*cursor) < len {
        return Err(PacketDecodeError::UnexpectedEof);
    }
    let start = *cursor;
    let end = start + len;
    *cursor = end;
    Ok(&bytes[start..end])
}

fn read_u8(bytes: &[u8], cursor: &mut usize) -> Result<u8, PacketDecodeError> {
    if *cursor >= bytes.len() {
        return Err(PacketDecodeError::UnexpectedEof);
    }
    let value = bytes[*cursor];
    *cursor += 1;
    Ok(value)
}

fn read_u16(bytes: &[u8], cursor: &mut usize) -> Result<u16, PacketDecodeError> {
    let slice = read_slice(bytes, cursor, 2)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, PacketDecodeError> {
    let slice = read_slice(bytes, cursor, 4)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(bytes: &[u8], cursor: &mut usize) -> Result<u64, PacketDecodeError> {
    let slice = read_slice(bytes, cursor, 8)?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn write_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn write_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn write_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn encode_varu32(mut value: u32, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn decode_varu32(bytes: &[u8], cursor: &mut usize) -> Result<u32, PacketDecodeError> {
    let mut value: u32 = 0;
    let mut shift: u32 = 0;
    for _ in 0..5 {
        let byte = read_u8(bytes, cursor)?;
        value |= ((byte & 0x7f) as u32) << shift;
        if (byte & 0x80) == 0 {
            return Ok(value);
        }
        shift += 7;
    }
    Err(PacketDecodeError::InvalidVarint)
}

// === Tests ===

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(packet: Packet) {
        let encoded = packet.encode().expect("encode");
        let decoded = Packet::decode(&encoded).expect("decode");
        assert_eq!(decoded, packet);
    }

    #[test]
    fn hello_roundtrip() {
        roundtrip(Packet::Hello(HelloPacket {
            protocol_version: PROTOCOL_VERSION,
            sim_tick_rate: 20,
            command_schema_crc: 0xDEADBEEF,
            checksum_kind: ChecksumKind::Xxh3,
            fog_policy: FogPolicy::FogSecure,
            capabilities: CapabilityFlags(
                CapabilityFlags::SIGNING.bits() | CapabilityFlags::SNAPSHOT_STREAM.bits(),
            ),
            client_nonce: 0x1234_5678_ABCD_EF99,
            client_tag: "frontide-client".to_string(),
            signature: Some(vec![0xAB; 64]),
        }));
    }

    #[test]
    fn welcome_roundtrip() {
        roundtrip(Packet::Welcome(WelcomePacket {
            protocol_version: PROTOCOL_VERSION,
            session_id: 0x1020_3040,
            assigned_player: 2,
            sim_tick_rate: 20,
            command_schema_crc: 0xCAFEBABE,
            checksum_kind: ChecksumKind::Blake3,
            fog_policy: FogPolicy::FogSecure,
            capabilities: CapabilityFlags(CapabilityFlags::FOG_SECURE.bits()),
            window: WindowConfig::new(32, 3, 2),
            authority_nonce: 0xF0E1_D2C3_B4A5_9687,
            snapshot_interval: 120,
            state_hash_interval: 240,
            signature: None,
        }));
    }

    #[test]
    fn command_bundle_roundtrip() {
        let ack = AckSet::new(vec![
            AckRange::new(90, 92).unwrap(),
            AckRange::new(100, 105).unwrap(),
        ])
        .unwrap();
        roundtrip(Packet::CommandBundle(CommandBundlePacket {
            session_id: 7,
            ack_set: ack,
            state_hash: Some(0xA1A2_A3A4_A5A6_A7A8),
            frames: vec![
                CommandFrame {
                    tick: 110,
                    payload: vec![1, 2, 3],
                },
                CommandFrame {
                    tick: 111,
                    payload: vec![4, 5, 6, 7],
                },
            ],
        }));
    }

    #[test]
    fn auth_frame_roundtrip() {
        let ack = AckSet::new(vec![AckRange::new(200, 205).unwrap()]).unwrap();
        roundtrip(Packet::AuthoritativeFrame(AuthFramePacket {
            session_id: 9,
            frame_tick: 210,
            progress_tick: 212,
            window_min: 205,
            window_max: 220,
            frame_crc: 0x9911_2233_4455_6677,
            state_hash: Some(0x1111_2222_3333_4444),
            ack_set: ack,
            commands: vec![
                FrameCommand {
                    player_id: 0,
                    payload: vec![0x10, 0x20],
                },
                FrameCommand {
                    player_id: 1,
                    payload: vec![0x30],
                },
            ],
        }));
    }

    #[test]
    fn nack_roundtrip() {
        let missing = AckSet::new(vec![AckRange::new(50, 52).unwrap()]).unwrap();
        roundtrip(Packet::NackRequest(NackRequestPacket {
            session_id: 3,
            missing,
        }));
    }

    #[test]
    fn snapshot_roundtrip() {
        roundtrip(Packet::Snapshot(SnapshotPacket {
            session_id: 11,
            snapshot_id: 4,
            base_tick: 600,
            chunk_index: 1,
            chunk_count: 3,
            payload: vec![0x55; 32],
        }));
    }

    #[test]
    fn desync_roundtrip() {
        roundtrip(Packet::Desync(DesyncPacket {
            session_id: 17,
            tick: 900,
            expected_hash: 0x0102_0304_0506_0708,
            reported_hash: 0x1112_1314_1516_1718,
            offenders: vec![0, 2, 5],
        }));
    }

    #[test]
    fn ack_set_validation_catches_overlap() {
        let err = AckSet::new(vec![
            AckRange::new(10, 12).unwrap(),
            AckRange::new(11, 15).unwrap(),
        ])
        .unwrap_err();
        matches!(err, PacketDecodeError::OverlappingAckRanges { .. });
    }

    #[test]
    fn varint_roundtrip() {
        let mut buf = Vec::new();
        encode_varu32(0x1FFF, &mut buf);
        let mut cursor = 0usize;
        let value = decode_varu32(&buf, &mut cursor).unwrap();
        assert_eq!(value, 0x1FFF);
        assert_eq!(cursor, buf.len());
    }
}
