use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Configures deterministic hashing/logging for lockstep verification.
#[derive(Resource, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct DeterminismConfig {
    pub enabled: bool,
    pub interval: u32,
    pub max_records: usize,
}

impl Default for DeterminismConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval: 30,
            max_records: 128,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeterminismRecord {
    pub tick: u64,
    pub hash: u64,
}

/// Rolling log of determinism hashes captured during simulation.
#[derive(Resource, Default, Debug)]
pub struct DeterminismLog {
    records: VecDeque<DeterminismRecord>,
    last_hash: Option<u64>,
}

impl DeterminismLog {
    pub fn push(&mut self, record: DeterminismRecord, capacity: usize) {
        if let Some(back) = self.records.back_mut() {
            if back.tick == record.tick {
                *back = record;
                self.last_hash = Some(record.hash);
                return;
            }
        }

        self.records.push_back(record);
        if capacity > 0 {
            while self.records.len() > capacity {
                self.records.pop_front();
            }
        }
        self.last_hash = Some(record.hash);
    }

    pub fn last_hash(&self) -> Option<u64> {
        self.last_hash
    }

    pub fn iter(&self) -> impl Iterator<Item = &DeterminismRecord> {
        self.records.iter()
    }

    pub fn clear(&mut self) {
        self.records.clear();
        self.last_hash = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_overwrites_same_tick() {
        let mut log = DeterminismLog::default();
        log.push(DeterminismRecord { tick: 1, hash: 10 }, 8);
        log.push(DeterminismRecord { tick: 1, hash: 20 }, 8);
        assert_eq!(log.last_hash(), Some(20));
        assert_eq!(log.iter().count(), 1);
    }
}
