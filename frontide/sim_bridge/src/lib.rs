#![deny(missing_docs)]

//! Utilities that apply authoritative NSNM frames to deterministic simulation layers and
//! bridge snapshot data between the engine and networking stack.

use frontide_net_proto::{AuthFramePacket, FrameCommand};
use thiserror::Error;

pub mod snapshot;

/// Trait implemented by deterministic simulation hosts.
pub trait FrameHandler {
    /// Applies the commands contained in the authoritative frame for `tick`.
    fn apply_frame(&mut self, tick: u32, commands: &[FrameCommand]) -> Result<(), BridgeError>;
}

/// Applies authoritative frames in order, ensuring no gaps or regressions.
#[derive(Debug)]
pub struct FrameReplayer {
    last_applied: u32,
}

impl FrameReplayer {
    /// Creates a new replayer starting at a given tick.
    pub fn new(start_tick: u32) -> Self {
        Self {
            last_applied: start_tick,
        }
    }

    /// Returns the last applied tick.
    pub fn last_applied(&self) -> u32 {
        self.last_applied
    }

    /// Applies frames in order using the provided handler.
    pub fn apply_frames<H: FrameHandler>(
        &mut self,
        handler: &mut H,
        frames: impl IntoIterator<Item = AuthFramePacket>,
    ) -> Result<(), BridgeError> {
        for frame in frames {
            let expected = self.last_applied + 1;
            if frame.frame_tick != expected {
                return Err(BridgeError::OutOfOrderFrame {
                    expected,
                    received: frame.frame_tick,
                });
            }
            handler.apply_frame(frame.frame_tick, &frame.commands)?;
            self.last_applied = frame.frame_tick;
        }
        Ok(())
    }
}

/// Errors emitted during bridging.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BridgeError {
    /// Frame arrived out of order.
    #[error("out-of-order frame: expected tick {expected}, received {received}")]
    OutOfOrderFrame {
        /// Tick that was expected.
        expected: u32,
        /// Tick received from the stream.
        received: u32,
    },
    /// Simulation handler rejected the frame.
    #[error("simulation error: {0}")]
    Simulation(String),
}

impl From<String> for BridgeError {
    fn from(value: String) -> Self {
        BridgeError::Simulation(value)
    }
}

impl From<&str> for BridgeError {
    fn from(value: &str) -> Self {
        BridgeError::Simulation(value.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontide_net_proto::AckSet;

    struct RecordingHandler {
        applied: Vec<(u32, Vec<u8>)>,
    }

    impl FrameHandler for RecordingHandler {
        fn apply_frame(&mut self, tick: u32, commands: &[FrameCommand]) -> Result<(), BridgeError> {
            let payload = commands
                .iter()
                .flat_map(|cmd| cmd.payload.clone())
                .collect::<Vec<u8>>();
            self.applied.push((tick, payload));
            Ok(())
        }
    }

    #[test]
    fn replayer_enforces_order() {
        let mut replayer = FrameReplayer::new(0);
        let mut handler = RecordingHandler {
            applied: Vec::new(),
        };
        let frames = vec![
            AuthFramePacket {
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
                    payload: vec![1],
                }],
            },
            AuthFramePacket {
                session_id: 1,
                frame_tick: 2,
                progress_tick: 2,
                window_min: 0,
                window_max: 5,
                frame_crc: 0,
                state_hash: None,
                ack_set: AckSet::default(),
                commands: vec![FrameCommand {
                    player_id: 1,
                    payload: vec![2],
                }],
            },
        ];
        replayer.apply_frames(&mut handler, frames).unwrap();
        assert_eq!(replayer.last_applied(), 2);
        assert_eq!(handler.applied.len(), 2);
    }

    #[test]
    fn replayer_detects_gap() {
        let mut replayer = FrameReplayer::new(0);
        let mut handler = RecordingHandler {
            applied: Vec::new(),
        };
        let frames = vec![AuthFramePacket {
            session_id: 1,
            frame_tick: 2,
            progress_tick: 2,
            window_min: 0,
            window_max: 5,
            frame_crc: 0,
            state_hash: None,
            ack_set: AckSet::default(),
            commands: Vec::new(),
        }];
        let err = replayer.apply_frames(&mut handler, frames).unwrap_err();
        assert!(matches!(err, BridgeError::OutOfOrderFrame { .. }));
    }
}
