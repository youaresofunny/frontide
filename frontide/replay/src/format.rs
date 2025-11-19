use std::collections::BTreeMap;

use frontide_core::SimTick;
use thiserror::Error;

const MAGIC: [u8; 8] = [b'F', b'R', b'R', b'E', b'P', 0, 0, 0];
const HEADER_RESERVED: usize = 32;
const CRC_LEN: usize = 4;

#[derive(Debug, Error)]
pub enum ReplayParseError {
    #[error("replay too short ({0} bytes)")]
    TooShort(usize),
    #[error("invalid magic bytes")]
    BadMagic,
    #[error("unsupported replay version {0}")]
    UnsupportedVersion(u32),
    #[error("unexpected EOF while parsing")]
    UnexpectedEof,
    #[error("string decode error: {0}")]
    StringDecode(#[from] std::string::FromUtf8Error),
}

pub type ReplayParseResult<T> = Result<T, ReplayParseError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayHeader {
    pub version: u32,
    pub seed: u64,
    pub ticks_per_second: u32,
    pub build_hash: u32,
    pub map_crc32: u32,
    pub ruleset_hash: u32,
    pub player_count: u32,
    pub command_hint: u32,
    pub checksum_crc32: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerInfo {
    pub slot_index: u16,
    pub input_buffer_ticks: u16,
    pub faction_hash: u32,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRecord {
    pub tick: SimTick,
    pub player_slot: u16,
    pub action_kind: u16,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replay {
    pub header: ReplayHeader,
    pub players: Vec<PlayerInfo>,
    pub commands: Vec<CommandRecord>,
}

impl Replay {
    pub fn slice_by_tick(&self, from: SimTick, to: SimTick) -> Replay {
        let filtered_commands: Vec<CommandRecord> = self
            .commands
            .iter()
            .filter(|command| command.tick.0 >= from.0 && command.tick.0 <= to.0)
            .cloned()
            .collect();

        Replay {
            header: ReplayHeader {
                command_hint: filtered_commands.len() as u32,
                ..self.header.clone()
            },
            players: self.players.clone(),
            commands: filtered_commands,
        }
    }

    pub fn write_to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&MAGIC);
        bytes.extend_from_slice(&self.header.version.to_le_bytes());
        bytes.extend_from_slice(&self.header.seed.to_le_bytes());
        bytes.extend_from_slice(&self.header.ticks_per_second.to_le_bytes());
        bytes.extend_from_slice(&self.header.build_hash.to_le_bytes());
        bytes.extend_from_slice(&self.header.map_crc32.to_le_bytes());
        bytes.extend_from_slice(&self.header.ruleset_hash.to_le_bytes());
        bytes.extend_from_slice(&self.header.player_count.to_le_bytes());
        bytes.extend_from_slice(&self.header.command_hint.to_le_bytes());
        bytes.extend_from_slice(&[0u8; HEADER_RESERVED]);

        for player in &self.players {
            bytes.extend_from_slice(&player.slot_index.to_le_bytes());
            bytes.extend_from_slice(&player.input_buffer_ticks.to_le_bytes());
            bytes.extend_from_slice(&player.faction_hash.to_le_bytes());
            let name_bytes = player.name.as_bytes();
            bytes.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            bytes.extend_from_slice(name_bytes);
        }

        for command in &self.commands {
            bytes.extend_from_slice(&command.tick.0.to_le_bytes());
            bytes.extend_from_slice(&command.player_slot.to_le_bytes());
            bytes.extend_from_slice(&command.action_kind.to_le_bytes());
            bytes.extend_from_slice(&(command.payload.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&command.payload);
        }

        bytes.extend_from_slice(&self.header.checksum_crc32.to_le_bytes());
        bytes
    }
}

pub fn parse_replay(bytes: &[u8]) -> ReplayParseResult<Replay> {
    if bytes.len() < MAGIC.len() + 4 {
        return Err(ReplayParseError::TooShort(bytes.len()));
    }
    let mut reader = Reader::new(bytes);
    reader.read_magic()?;
    let version = reader.read_u32()?;
    if version != 1 {
        return Err(ReplayParseError::UnsupportedVersion(version));
    }
    let seed = reader.read_u64()?;
    let tps = reader.read_u32()?;
    let build_hash = reader.read_u32()?;
    let map_crc32 = reader.read_u32()?;
    let ruleset_hash = reader.read_u32()?;
    let player_count = reader.read_u32()?;
    let command_hint = reader.read_u32()?;
    reader.consume(HEADER_RESERVED)?;
    let mut players = Vec::with_capacity(player_count as usize);
    for _ in 0..player_count {
        let slot_index = reader.read_u16()?;
        let input_buffer_ticks = reader.read_u16()?;
        let faction_hash = reader.read_u32()?;
        let name_len = reader.read_u16()? as usize;
        let name_bytes = reader.read_bytes(name_len)?;
        let name = String::from_utf8(name_bytes.to_vec())?;
        players.push(PlayerInfo {
            slot_index,
            input_buffer_ticks,
            faction_hash,
            name,
        });
    }

    let crc32 = reader.peek_crc()?;
    let mut commands = Vec::new();
    while reader.remaining() > CRC_LEN {
        let tick = SimTick(reader.read_u32()? as u64);
        let player_slot = reader.read_u16()?;
        let action_kind = reader.read_u16()?;
        let payload_len = reader.read_u32()? as usize;
        let payload = reader.read_bytes(payload_len)?.to_vec();
        commands.push(CommandRecord {
            tick,
            player_slot,
            action_kind,
            payload,
        });
    }
    reader.read_crc()?; // move cursor to end

    Ok(Replay {
        header: ReplayHeader {
            version,
            seed,
            ticks_per_second: tps,
            build_hash,
            map_crc32,
            ruleset_hash,
            player_count,
            command_hint,
            checksum_crc32: crc32,
        },
        players,
        commands,
    })
}

impl Replay {
    pub fn command_counts_by_tick(&self) -> BTreeMap<u64, usize> {
        let mut map = BTreeMap::new();
        for command in &self.commands {
            *map.entry(command.tick.0).or_insert(0) += 1;
        }
        map
    }

    pub fn commands_for_tick(&self, tick: SimTick) -> Vec<&CommandRecord> {
        self.commands
            .iter()
            .filter(|command| command.tick == tick)
            .collect()
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    cursor: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, cursor: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.cursor
    }

    fn read_magic(&mut self) -> ReplayParseResult<()> {
        let bytes = self.read_bytes(MAGIC.len())?;
        if bytes != MAGIC {
            return Err(ReplayParseError::BadMagic);
        }
        Ok(())
    }

    fn read_u16(&mut self) -> ReplayParseResult<u16> {
        let bytes = self.read_bytes(2)?;
        Ok(u16::from_le_bytes(bytes.try_into().unwrap()))
    }

    fn read_u32(&mut self) -> ReplayParseResult<u32> {
        let bytes = self.read_bytes(4)?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    fn read_u64(&mut self) -> ReplayParseResult<u64> {
        let bytes = self.read_bytes(8)?;
        Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
    }

    fn consume(&mut self, len: usize) -> ReplayParseResult<()> {
        self.read_bytes(len).map(|_| ())
    }

    fn read_bytes(&mut self, len: usize) -> ReplayParseResult<&'a [u8]> {
        if self.cursor + len > self.bytes.len() {
            return Err(ReplayParseError::UnexpectedEof);
        }
        let slice = &self.bytes[self.cursor..self.cursor + len];
        self.cursor += len;
        Ok(slice)
    }

    fn peek_crc(&self) -> ReplayParseResult<u32> {
        if self.bytes.len() < CRC_LEN {
            return Err(ReplayParseError::TooShort(self.bytes.len()));
        }
        let start = self.bytes.len() - CRC_LEN;
        Ok(u32::from_le_bytes(self.bytes[start..].try_into().unwrap()))
    }

    fn read_crc(&mut self) -> ReplayParseResult<u32> {
        if self.remaining() != CRC_LEN {
            return Err(ReplayParseError::TooShort(self.remaining()));
        }
        self.read_u32()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_replay_bytes() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&MAGIC);
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&123u64.to_le_bytes());
        bytes.extend_from_slice(&30u32.to_le_bytes());
        bytes.extend_from_slice(&0xdeadbeefu32.to_le_bytes());
        bytes.extend_from_slice(&0x1111_2222u32.to_le_bytes());
        bytes.extend_from_slice(&0x3333_4444u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; HEADER_RESERVED]);

        // player block
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&3u16.to_le_bytes());
        bytes.extend_from_slice(&0x5555_6666u32.to_le_bytes());
        let name = b"Tide";
        bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
        bytes.extend_from_slice(name);

        // command 1
        bytes.extend_from_slice(&5u32.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&10u16.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&[1u8, 2]);

        // command 2
        bytes.extend_from_slice(&6u32.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&11u16.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&[9u8]);

        bytes.extend_from_slice(&0u32.to_le_bytes()); // crc placeholder
        bytes
    }

    #[test]
    fn parse_sample_replay() {
        let bytes = sample_replay_bytes();
        let replay = parse_replay(&bytes).unwrap();
        assert_eq!(replay.header.version, 1);
        assert_eq!(replay.players.len(), 1);
        assert_eq!(replay.commands.len(), 2);
        assert_eq!(replay.commands[0].tick, SimTick(5));
        assert_eq!(replay.commands[1].payload, vec![9]);
    }
}
