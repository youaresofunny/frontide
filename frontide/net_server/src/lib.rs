#![deny(missing_docs)]

//! Authoritative frame builder and command queueing for NSNM v1.
//!
//! The server assembles per-tick command streams from connected peers, sealing
//! frames once all required commands arrive or a grace period expires. This
//! module exposes a deterministic queue that produces canonical
//! `AuthFramePacket` structures ready for broadcast.

pub mod runtime;

use std::collections::{btree_map::Entry, BTreeMap, HashSet};

use frontide_net_core::WindowTracker;
use frontide_net_proto::{AckSet, AuthFramePacket, FrameCommand, NackRequestPacket};
use thiserror::Error;
use tracing::debug;

/// Identifier for a player slot.
pub type PlayerId = u8;

/// Maximum number of players supported by the frame builder.
pub const MAX_PLAYERS: usize = 8;

/// Configuration for the authoritative frame queue.
#[derive(Debug, Clone)]
pub struct FrameQueueConfig {
    /// Number of players expected to submit commands each tick.
    pub player_count: usize,
    /// Grace ticks before sealing a tick even if some players are missing.
    pub grace_ticks: u32,
    /// Maximum number of ticks that may remain in-flight.
    pub max_window: u32,
    /// Maximum credits (authoritative frames) allowed concurrently.
    pub max_credit: u32,
}

impl FrameQueueConfig {
    /// Creates a new configuration, clamping values to sane limits.
    pub fn new(player_count: usize, grace_ticks: u32, max_window: u32, max_credit: u32) -> Self {
        Self {
            player_count: player_count.min(MAX_PLAYERS).max(1),
            grace_ticks,
            max_window: max_window.max(4),
            max_credit: max_credit.max(1),
        }
    }
}

/// Builder that merges per-player command bundles into authoritative frames.
#[derive(Debug)]
pub struct FrameQueue {
    config: FrameQueueConfig,
    tracker: WindowTracker,
    progress_tick: u32,
    pending: BTreeMap<u32, TickSlot>,
    resend_cache: BTreeMap<u32, SealedFrame>,
}

impl FrameQueue {
    /// Constructs a new queue anchored at `start_tick`.
    pub fn new(start_tick: u32, config: FrameQueueConfig) -> Self {
        Self {
            tracker: WindowTracker::new(start_tick, config.max_window, config.max_credit),
            progress_tick: start_tick,
            config,
            pending: BTreeMap::new(),
            resend_cache: BTreeMap::new(),
        }
    }

    /// Inserts a client command for the given tick and player.
    pub fn ingest_command(
        &mut self,
        player: PlayerId,
        tick: u32,
        payload: Vec<u8>,
    ) -> Result<(), IngestError> {
        if player as usize >= self.config.player_count {
            return Err(IngestError::UnknownPlayer { player });
        }
        match self.pending.entry(tick) {
            Entry::Occupied(mut occ) => {
                occ.get_mut().insert(player, payload)?;
                Ok(())
            }
            Entry::Vacant(vac) => {
                if tick <= self.progress_tick {
                    // Tick already sealed; redundant submissions are ignored.
                    debug!(
                        player,
                        tick,
                        progress = self.progress_tick,
                        "discarding stale command payload"
                    );
                    return Ok(());
                }
                self.tracker.admit(tick).map_err(IngestError::Window)?;
                let mut slot = TickSlot::new(self.config.player_count as u8);
                slot.insert(player, payload)?;
                vac.insert(slot);
                Ok(())
            }
        }
    }

    /// Advances authoritative progress and returns any frames sealed as a result.
    pub fn seal_ready_frames(&mut self, authority_tick: u32) -> Vec<SealedFrame> {
        if authority_tick <= self.progress_tick {
            return Vec::new();
        }

        self.tracker.advance_progress(authority_tick);
        let mut sealed = Vec::new();
        let grace_threshold = authority_tick.saturating_sub(self.config.grace_ticks);
        let player_count = self.config.player_count as u8;

        let start_tick = self.progress_tick.saturating_add(1);
        for tick in start_tick..=authority_tick {
            let frame = match self.pending.remove(&tick) {
                Some(slot) => {
                    if slot.ready(player_count) || tick <= grace_threshold {
                        slot.into_sealed(tick, player_count, self.progress_tick)
                    } else {
                        self.pending.insert(tick, slot);
                        continue;
                    }
                }
                None => {
                    let missing: Vec<PlayerId> = (0..player_count).collect();
                    SealedFrame {
                        tick,
                        progress_tick: tick,
                        commands: Vec::new(),
                        missing_players: missing,
                        state_hash: None,
                    }
                }
            };
            self.progress_tick = self.progress_tick.max(tick);
            self.resend_cache.insert(frame.tick, frame.clone());
            sealed.push(frame);
        }

        while self.resend_cache.len() > self.config.max_window as usize {
            if let Some((&tick, _)) = self.resend_cache.iter().next() {
                self.resend_cache.remove(&tick);
            } else {
                break;
            }
        }
        sealed
    }

    /// Returns the current authoritative progress tick.
    pub fn progress_tick(&self) -> u32 {
        self.progress_tick
    }

    /// Returns the current admissible window bounds.
    pub fn window_bounds(&self) -> (u32, u32) {
        self.tracker.window()
    }

    /// Retrieves frames requested via NACK ranges.
    pub fn handle_nack(&self, missing: &AckSet) -> Vec<SealedFrame> {
        let mut frames = Vec::new();
        for range in missing.ranges() {
            for tick in range.start..=range.end {
                if let Some(frame) = self.resend_cache.get(&tick) {
                    frames.push(frame.clone());
                }
            }
        }
        frames
    }

    /// Clones sealed frames with ticks strictly greater than `from_tick`.
    pub fn frames_since(&self, from_tick: u32) -> Vec<SealedFrame> {
        let start = from_tick.saturating_add(1);
        let end = self.progress_tick;
        if start > end {
            return Vec::new();
        }
        self.resend_cache
            .range(start..=end)
            .map(|(_, frame)| frame.clone())
            .collect()
    }

    /// Removes acknowledged ticks from the resend cache.
    pub fn prune_resend_cache(&mut self, ack: &AckSet) {
        for range in ack.ranges() {
            for tick in range.start..=range.end {
                self.resend_cache.remove(&tick);
            }
        }
    }

    /// Updates the cached state hash for a previously sealed frame.
    pub fn set_state_hash(&mut self, tick: u32, state_hash: Option<u64>) {
        if let Some(frame) = self.resend_cache.get_mut(&tick) {
            frame.state_hash = state_hash;
        }
    }

    /// Retrieves the cached state hash for a tick if available.
    pub fn state_hash(&self, tick: u32) -> Option<u64> {
        self.resend_cache
            .get(&tick)
            .and_then(|frame| frame.state_hash)
    }
}

#[derive(Debug)]
struct TickSlot {
    commands: Vec<Option<Vec<u8>>>,
    received: Vec<bool>,
}

impl TickSlot {
    fn new(player_capacity: u8) -> Self {
        Self {
            commands: vec![None; player_capacity as usize],
            received: vec![false; player_capacity as usize],
        }
    }

    fn insert(&mut self, player: PlayerId, payload: Vec<u8>) -> Result<(), IngestError> {
        let index = player as usize;
        if self.received.get(index).copied().unwrap_or(false) {
            let existing = self.commands[index].as_ref();
            if existing.map(|bytes| bytes == &payload).unwrap_or(false) {
                return Ok(());
            }
            return Err(IngestError::DuplicateCommand { player });
        }
        self.received[index] = true;
        self.commands[index] = Some(payload);
        Ok(())
    }

    fn ready(&self, player_count: u8) -> bool {
        self.received[..player_count as usize]
            .iter()
            .all(|ready| *ready)
    }

    fn into_sealed(self, tick: u32, player_count: u8, progress_tick: u32) -> SealedFrame {
        let mut commands = Vec::new();
        let mut missing = Vec::new();
        for player in 0..player_count as usize {
            match self.commands[player].clone() {
                Some(payload) => commands.push(FrameCommand {
                    player_id: player as u8,
                    payload,
                }),
                None => missing.push(player as u8),
            }
        }
        SealedFrame {
            tick,
            progress_tick: progress_tick.max(tick),
            commands,
            missing_players: missing,
            state_hash: None,
        }
    }
}

/// Sealed authoritative frame ready for conversion into an outbound packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedFrame {
    /// Simulation tick represented by this frame.
    pub tick: u32,
    /// The server's progress tick after sealing.
    pub progress_tick: u32,
    /// Canonical command list.
    pub commands: Vec<FrameCommand>,
    /// Players that failed to submit commands before the grace period expired.
    pub missing_players: Vec<PlayerId>,
    /// Optional rolling state hash captured for this tick.
    pub state_hash: Option<u64>,
}

impl SealedFrame {
    /// Converts the sealed frame into an `AuthFramePacket`.
    pub fn into_packet(
        self,
        session_id: u32,
        window_min: u32,
        window_max: u32,
        frame_crc: u64,
        ack_set: AckSet,
    ) -> AuthFramePacket {
        AuthFramePacket {
            session_id,
            frame_tick: self.tick,
            progress_tick: self.progress_tick,
            window_min,
            window_max,
            frame_crc,
            state_hash: self.state_hash,
            ack_set,
            commands: self.commands,
        }
    }
}

/// Queues authoritative frames that need to be resent to specific sessions.
#[derive(Debug, Default)]
pub struct ResendQueue {
    pending: Vec<QueuedResend>,
}

impl ResendQueue {
    /// Creates an empty resend queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ingests a client NACK request and enqueues any cached frames required to fill the gaps.
    pub fn ingest_nack(&mut self, queue: &FrameQueue, packet: &NackRequestPacket) {
        let frames = queue.handle_nack(&packet.missing);
        if frames.is_empty() {
            return;
        }
        self.merge_or_push(packet.session_id, frames);
    }

    /// Enqueues a batch of frames for resend without a NACK packet.
    pub fn enqueue_frames(&mut self, session_id: u32, frames: Vec<SealedFrame>) {
        if frames.is_empty() {
            return;
        }
        self.merge_or_push(session_id, frames);
    }

    /// Drains the queued resend batches.
    pub fn poll_resends(&mut self) -> Vec<QueuedResend> {
        std::mem::take(&mut self.pending)
    }

    /// Returns the number of resend batches queued for delivery.
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    fn merge_or_push(&mut self, session_id: u32, frames: Vec<SealedFrame>) {
        if let Some(existing) = self
            .pending
            .iter_mut()
            .find(|entry| entry.session_id == session_id)
        {
            merge_frames(&mut existing.frames, frames);
        } else {
            let mut frames = frames;
            frames.sort_by_key(|frame| frame.tick);
            self.pending.push(QueuedResend { session_id, frames });
        }
    }
}

fn merge_frames(dest: &mut Vec<SealedFrame>, frames: Vec<SealedFrame>) {
    let mut seen: HashSet<u32> = dest.iter().map(|frame| frame.tick).collect();
    let mut frames = frames;
    frames.sort_by_key(|frame| frame.tick);
    for frame in frames {
        if seen.insert(frame.tick) {
            dest.push(frame);
        }
    }
    dest.sort_by_key(|frame| frame.tick);
}

/// Batch of frames to resend to a single session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedResend {
    /// Session identifier of the client that requested the resend.
    pub session_id: u32,
    /// Frames to retransmit in canonical order.
    pub frames: Vec<SealedFrame>,
}

/// Errors that can occur while ingesting client commands.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum IngestError {
    /// Player identifier is unknown to the frame builder.
    #[error("unknown player {player}")]
    UnknownPlayer {
        /// Player identifier that was not recognised.
        player: PlayerId,
    },
    /// Duplicate command received for the same player/tick.
    #[error("duplicate command from player {player}")]
    DuplicateCommand {
        /// Player that attempted to submit multiple commands for a tick.
        player: PlayerId,
    },
    /// Admission to the window failed.
    #[error(transparent)]
    Window(#[from] frontide_net_core::AdmissionError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontide_net_proto::{AckRange, NackRequestPacket};

    fn queue(player_count: usize) -> FrameQueue {
        FrameQueue::new(0, FrameQueueConfig::new(player_count, 2, 32, 8))
    }

    #[test]
    fn ingest_and_seal_all_players() {
        let mut queue = queue(2);
        queue.ingest_command(0, 1, vec![1]).unwrap();
        queue.ingest_command(1, 1, vec![2]).unwrap();
        let frames = queue.seal_ready_frames(1);
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(frame.tick, 1);
        assert_eq!(frame.commands.len(), 2);
        assert!(frame.missing_players.is_empty());
    }

    #[test]
    fn grace_seals_missing_player() {
        let mut queue = queue(2);
        queue.ingest_command(0, 5, vec![42]).unwrap();
        let frames = queue.seal_ready_frames(7);
        assert_eq!(frames.len(), 7);
        let frame = frames
            .iter()
            .find(|frame| frame.tick == 5)
            .expect("expected frame at tick 5");
        assert_eq!(frame.commands.len(), 1);
        assert_eq!(frame.missing_players, vec![1]);
    }

    #[test]
    fn nack_resends_cached_frames() {
        let mut queue = queue(2);
        queue.ingest_command(0, 1, vec![1]).unwrap();
        queue.ingest_command(1, 1, vec![2]).unwrap();
        let _ = queue.seal_ready_frames(1);
        let ack_set = AckSet::new(vec![AckRange::new(1, 1).unwrap()]).unwrap();
        let resend = queue.handle_nack(&ack_set);
        assert_eq!(resend.len(), 1);
        assert_eq!(resend[0].tick, 1);
    }

    #[test]
    fn duplicate_commands_rejected() {
        let mut queue = queue(2);
        queue.ingest_command(0, 2, vec![1]).unwrap();
        let err = queue.ingest_command(0, 2, vec![2]).unwrap_err();
        assert_eq!(err, IngestError::DuplicateCommand { player: 0 });
    }

    #[test]
    fn ack_prunes_resend_cache() {
        let mut queue = queue(1);
        queue.ingest_command(0, 1, vec![1]).unwrap();
        queue.ingest_command(0, 2, vec![2]).unwrap();

        let sealed = queue.seal_ready_frames(2);
        assert_eq!(sealed.len(), 2);

        let ack = AckSet::new(vec![AckRange::new(1, 2).unwrap()]).unwrap();
        queue.prune_resend_cache(&ack);

        let resend = queue.handle_nack(&ack);
        assert!(
            resend.is_empty(),
            "acknowledged ticks must be pruned from resend cache"
        );
    }

    #[test]
    fn far_future_ack_prunes_intermediate_ticks() {
        let mut queue = queue(1);
        queue.ingest_command(0, 1, vec![1]).unwrap();
        queue.ingest_command(0, 2, vec![2]).unwrap();
        queue.ingest_command(0, 3, vec![3]).unwrap();

        let sealed = queue.seal_ready_frames(3);
        assert_eq!(sealed.len(), 3);

        let ack = AckSet::new(vec![AckRange::new(1, 3).unwrap()]).unwrap();
        queue.prune_resend_cache(&ack);

        let resend = queue.handle_nack(&ack);
        assert!(
            resend.is_empty(),
            "overlapping ack should remove cached ticks 1..=3"
        );
    }

    #[test]
    fn ack_with_gap_preserves_missing_tick() {
        let mut queue = queue(1);
        queue.ingest_command(0, 1, vec![1]).unwrap();
        queue.ingest_command(0, 2, vec![2]).unwrap();
        queue.ingest_command(0, 3, vec![3]).unwrap();

        let sealed = queue.seal_ready_frames(3);
        assert_eq!(sealed.len(), 3);

        let ack = AckSet::new(vec![
            AckRange::new(1, 1).unwrap(),
            AckRange::new(3, 3).unwrap(),
        ])
        .unwrap();
        queue.prune_resend_cache(&ack);

        let resend = queue.handle_nack(
            &AckSet::new(vec![AckRange::new(2, 2).unwrap()]).expect("valid nack range"),
        );
        assert!(
            resend.len() == 1 && resend[0].tick == 2,
            "tick 2 should remain available for resend when gap persists"
        );
    }

    #[test]
    fn unknown_player_rejected() {
        let mut queue = queue(1);
        let err = queue.ingest_command(1, 0, vec![]).unwrap_err();
        assert!(matches!(err, IngestError::UnknownPlayer { .. }));
    }

    #[test]
    fn nack_request_enqueues_resend() {
        let mut queue = queue(2);
        queue.ingest_command(0, 1, vec![1]).unwrap();
        queue.ingest_command(1, 1, vec![2]).unwrap();
        let _ = queue.seal_ready_frames(1);
        let ack_set = AckSet::new(vec![AckRange::new(1, 1).unwrap()]).unwrap();
        let packet = NackRequestPacket {
            session_id: 42,
            missing: ack_set,
        };

        let mut resend = ResendQueue::new();
        resend.ingest_nack(&queue, &packet);
        let batches = resend.poll_resends();
        assert_eq!(batches.len(), 1);
        let batch = &batches[0];
        assert_eq!(batch.session_id, 42);
        assert_eq!(batch.frames.len(), 1);
        assert_eq!(batch.frames[0].tick, 1);
    }

    #[test]
    fn redundant_submission_after_seal_ignored() {
        let mut queue = queue(1);
        queue.ingest_command(0, 1, vec![1]).unwrap();
        let frames = queue.seal_ready_frames(1);
        assert_eq!(frames.len(), 1);

        queue.ingest_command(0, 1, vec![1]).unwrap();
        let frames = queue.seal_ready_frames(2);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].tick, 2);
        assert!(frames[0].commands.is_empty());
        assert_eq!(frames[0].missing_players, vec![0]);
    }

    #[test]
    fn window_rejects_far_future_tick() {
        let mut queue = queue(1);
        let err = queue
            .ingest_command(0, 128, vec![1])
            .expect_err("tick beyond window should be rejected");
        assert!(matches!(
            err,
            IngestError::Window(frontide_net_core::AdmissionError::OutOfWindowHigh { .. })
        ));
    }
}
