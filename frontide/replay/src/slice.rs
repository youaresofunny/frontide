use frontide_core::SimTick;

use crate::format::Replay;

pub fn slice_replay(replay: &Replay, from: SimTick, to: SimTick) -> Replay {
    replay.slice_by_tick(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{CommandRecord, PlayerInfo, Replay, ReplayHeader};

    fn build_replay() -> Replay {
        Replay {
            header: ReplayHeader {
                version: 1,
                seed: 42,
                ticks_per_second: 30,
                build_hash: 0xAAAA,
                map_crc32: 0xBBBB,
                ruleset_hash: 0xCCCC,
                player_count: 1,
                command_hint: 3,
                checksum_crc32: 0,
            },
            players: vec![PlayerInfo {
                slot_index: 0,
                input_buffer_ticks: 2,
                faction_hash: 0xDDDD,
                name: "Test".into(),
            }],
            commands: vec![
                CommandRecord {
                    tick: SimTick(5),
                    player_slot: 0,
                    action_kind: 1,
                    payload: vec![1],
                },
                CommandRecord {
                    tick: SimTick(10),
                    player_slot: 0,
                    action_kind: 2,
                    payload: vec![2, 3],
                },
                CommandRecord {
                    tick: SimTick(20),
                    player_slot: 0,
                    action_kind: 3,
                    payload: vec![4],
                },
            ],
        }
    }

    #[test]
    fn slice_filters_range() {
        let replay = build_replay();
        let sliced = slice_replay(&replay, SimTick(6), SimTick(20));
        assert_eq!(sliced.commands.len(), 2);
        assert_eq!(sliced.commands[0].tick, SimTick(10));
        assert_eq!(sliced.commands[1].tick, SimTick(20));
    }
}
