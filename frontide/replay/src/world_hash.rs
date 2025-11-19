use std::collections::VecDeque;

use frontide_core::SimTick;

/// Rolling buffer of per-tick world hashes produced by the deterministic sim.
///
/// `WorldHash` stores `(tick, hash)` pairs in ascending tick order, evicting
/// the oldest entries once the configured capacity is reached. Consumers can
/// query `tick_hash` when networking or tooling needs to compare against a
/// specific simulation tick.
#[derive(Clone, Debug)]
pub struct WorldHash {
    capacity: usize,
    history: VecDeque<WorldHashEntry>,
}

impl WorldHash {
    /// Constructs a new rolling hash buffer with the provided capacity.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            history: VecDeque::with_capacity(capacity.max(1)),
        }
    }

    /// Records the hash for the specified tick, overwriting any existing entry.
    ///
    /// Ticks are expected to be recorded in non-decreasing order; attempting to
    /// insert older ticks will update the matching entry if present and will
    /// trigger a debug assertion otherwise.
    pub fn record(&mut self, tick: SimTick, hash: u64) {
        if let Some(entry) = self.history.iter_mut().find(|entry| entry.tick == tick) {
            entry.hash = hash;
            return;
        }

        if let Some(last) = self.history.back() {
            debug_assert!(
                tick.0 > last.tick.0,
                "WorldHash::record expects non-decreasing ticks (got {} after {})",
                tick.0,
                last.tick.0
            );
        }

        self.history.push_back(WorldHashEntry { tick, hash });
        while self.history.len() > self.capacity {
            self.history.pop_front();
        }
    }

    /// Returns the recorded hash for the specified tick if still retained.
    #[must_use]
    pub fn tick_hash(&self, tick: SimTick) -> Option<u64> {
        self.history
            .iter()
            .rev()
            .find(|entry| entry.tick == tick)
            .map(|entry| entry.hash)
    }

    /// Returns the most recent `(tick, hash)` entry if available.
    #[must_use]
    pub fn latest(&self) -> Option<WorldHashEntry> {
        self.history.back().copied()
    }

    /// Number of retained entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.history.len()
    }

    /// Whether any hashes are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.history.is_empty()
    }

    /// Returns an iterator over the stored entries in ascending tick order.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = WorldHashEntry> + '_ {
        self.history.iter().copied()
    }
}

impl Default for WorldHash {
    fn default() -> Self {
        Self::new(512)
    }
}

/// Entry stored inside the rolling world hash buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldHashEntry {
    /// Simulation tick associated with the hash.
    pub tick: SimTick,
    /// Computed hash for that tick.
    pub hash: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_queries_hashes() {
        let mut world_hash = WorldHash::new(4);
        world_hash.record(SimTick(1), 0xAAAA);
        world_hash.record(SimTick(2), 0xBBBB);
        assert_eq!(world_hash.tick_hash(SimTick(1)), Some(0xAAAA));
        assert_eq!(world_hash.tick_hash(SimTick(2)), Some(0xBBBB));
        assert_eq!(world_hash.tick_hash(SimTick(3)), None);
    }

    #[test]
    fn overwrites_existing_tick() {
        let mut world_hash = WorldHash::new(2);
        world_hash.record(SimTick(5), 0x1111);
        world_hash.record(SimTick(5), 0x2222);
        assert_eq!(world_hash.len(), 1);
        assert_eq!(world_hash.tick_hash(SimTick(5)), Some(0x2222));
    }

    #[test]
    fn evicts_oldest_entries() {
        let mut world_hash = WorldHash::new(2);
        world_hash.record(SimTick(1), 0x1);
        world_hash.record(SimTick(2), 0x2);
        world_hash.record(SimTick(3), 0x3);
        assert_eq!(world_hash.len(), 2);
        assert_eq!(world_hash.tick_hash(SimTick(1)), None);
        assert_eq!(world_hash.tick_hash(SimTick(2)), Some(0x2));
        assert_eq!(world_hash.tick_hash(SimTick(3)), Some(0x3));
    }
}
