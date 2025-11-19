use frontide_core::SimTick;

use crate::format::Replay;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayDiffKind {
    HeaderMismatch,
    CommandMismatch,
    LengthMismatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayDiff {
    pub kind: ReplayDiffKind,
    pub tick: Option<SimTick>,
    pub details: DiffDetails,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffDetails {
    None,
    Header {
        left: ReplaySummary,
        right: ReplaySummary,
    },
    Command {
        index: usize,
        left: CommandSummary,
        right: CommandSummary,
    },
    Length {
        left: usize,
        right: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplaySummary {
    pub version: u32,
    pub ticks_per_second: u32,
    pub command_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSummary {
    pub tick: SimTick,
    pub player_slot: u16,
    pub action_kind: u16,
    pub payload_len: usize,
}

pub fn diff_replays(left: &Replay, right: &Replay) -> Option<ReplayDiff> {
    if left.header != right.header {
        let summary_left = ReplaySummary::from(&left.header, left.commands.len());
        let summary_right = ReplaySummary::from(&right.header, right.commands.len());
        return Some(ReplayDiff {
            kind: ReplayDiffKind::HeaderMismatch,
            tick: None,
            details: DiffDetails::Header {
                left: summary_left,
                right: summary_right,
            },
        });
    }

    let min_len = left.commands.len().min(right.commands.len());
    for index in 0..min_len {
        let a = &left.commands[index];
        let b = &right.commands[index];
        if a != b {
            return Some(ReplayDiff {
                kind: ReplayDiffKind::CommandMismatch,
                tick: Some(a.tick),
                details: DiffDetails::Command {
                    index,
                    left: CommandSummary::from(a),
                    right: CommandSummary::from(b),
                },
            });
        }
    }

    if left.commands.len() != right.commands.len() {
        let next_tick = left
            .commands
            .get(min_len)
            .map(|cmd| cmd.tick)
            .or_else(|| right.commands.get(min_len).map(|cmd| cmd.tick));
        return Some(ReplayDiff {
            kind: ReplayDiffKind::LengthMismatch,
            tick: next_tick,
            details: DiffDetails::Length {
                left: left.commands.len(),
                right: right.commands.len(),
            },
        });
    }

    None
}

impl ReplaySummary {
    fn from(header: &crate::format::ReplayHeader, commands: usize) -> Self {
        Self {
            version: header.version,
            ticks_per_second: header.ticks_per_second,
            command_count: commands,
        }
    }
}

impl CommandSummary {
    fn from(command: &crate::format::CommandRecord) -> Self {
        Self {
            tick: command.tick,
            player_slot: command.player_slot,
            action_kind: command.action_kind,
            payload_len: command.payload.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{parse_replay, Replay};

    fn build_simple_replay(ticks: &[u32], command_hint: u32) -> Replay {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[b'F', b'R', b'R', b'E', b'P', 0, 0, 0]);
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&42u64.to_le_bytes());
        bytes.extend_from_slice(&30u32.to_le_bytes());
        bytes.extend_from_slice(&0xAAAAu32.to_le_bytes());
        bytes.extend_from_slice(&0xBBBBu32.to_le_bytes());
        bytes.extend_from_slice(&0xCCCCu32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&command_hint.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 32]);

        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&0xDDDDu32.to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(b"Test");

        for (idx, tick) in ticks.iter().enumerate() {
            bytes.extend_from_slice(&tick.to_le_bytes());
            bytes.extend_from_slice(&0u16.to_le_bytes());
            bytes.extend_from_slice(&(10u16 + idx as u16).to_le_bytes());
            bytes.extend_from_slice(&1u32.to_le_bytes());
            bytes.push(idx as u8);
        }

        bytes.extend_from_slice(&0u32.to_le_bytes());

        parse_replay(&bytes).unwrap()
    }

    #[test]
    fn diff_detects_header_change() {
        let left = build_simple_replay(&[1, 2], 2);
        let mut right = build_simple_replay(&[1, 2], 2);
        right.header.build_hash ^= 1;
        let diff = diff_replays(&left, &right).unwrap();
        assert!(matches!(diff.kind, ReplayDiffKind::HeaderMismatch));
    }

    #[test]
    fn diff_detects_command_change() {
        let left = build_simple_replay(&[1, 2], 2);
        let mut right = build_simple_replay(&[1, 2], 2);
        right.commands[1].payload = vec![99];
        let diff = diff_replays(&left, &right).unwrap();
        assert!(matches!(diff.kind, ReplayDiffKind::CommandMismatch));
        assert_eq!(diff.tick, Some(SimTick(2)));
    }

    #[test]
    fn diff_detects_length_change() {
        let left = build_simple_replay(&[1, 2], 2);
        let right = build_simple_replay(&[1, 2, 3], 2);
        let diff = diff_replays(&left, &right).unwrap();
        assert!(matches!(diff.kind, ReplayDiffKind::LengthMismatch));
    }
}
