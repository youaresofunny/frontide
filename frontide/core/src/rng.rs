use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};

/// Resource inserted by games/examples to seed deterministic RNG streams.
#[derive(Resource, Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct RngSeed(pub u64);

/// Deterministic substreams reserved for framework subsystems so that consuming
/// randomness in one area does not perturb other features.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub enum RngStreamId {
    Map,
    Combat,
    Neutral,
    Fx,
    Ability,
}

impl RngStreamId {
    const fn index(self) -> usize {
        match self {
            Self::Map => 0,
            Self::Combat => 1,
            Self::Neutral => 2,
            Self::Fx => 3,
            Self::Ability => 4,
        }
    }

    pub const ALL: [Self; 5] = [
        Self::Map,
        Self::Combat,
        Self::Neutral,
        Self::Fx,
        Self::Ability,
    ];
}

const STREAM_SALT: [u64; RngStreamId::ALL.len()] = [
    0x6a09e667f3bcc909,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
];

#[derive(Clone)]
struct XorShift128Plus {
    state: [u64; 2],
}

impl XorShift128Plus {
    fn from_seed(seed: u64) -> Self {
        let mut splitmix = SplitMix64::new(seed);
        let s0 = splitmix.next();
        let mut s1 = splitmix.next();
        if s0 == 0 && s1 == 0 {
            s1 = 1;
        }
        Self { state: [s0, s1] }
    }

    fn reseed(&mut self, seed: u64) {
        *self = Self::from_seed(seed);
    }

    fn next_u64(&mut self) -> u64 {
        let mut s1 = self.state[0];
        let s0 = self.state[1];
        self.state[0] = s0;
        s1 ^= s1 << 23;
        let new_s1 = s1 ^ s0 ^ (s1 >> 17) ^ (s0 >> 26);
        self.state[1] = new_s1;
        new_s1.wrapping_add(s0)
    }

    fn gen_range_i32(&mut self, range: std::ops::RangeInclusive<i32>) -> i32 {
        let (start, end) = (*range.start(), *range.end());
        assert!(start <= end, "invalid inclusive range");
        let width = (end as i64 - start as i64 + 1) as u64;
        let sample = self.next_u64();
        start + (sample % width) as i32
    }
}

#[derive(Clone)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next(&mut self) -> u64 {
        let mut z = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        self.state = z;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// Deterministic RNG with isolated substreams.
#[derive(Resource, Clone)]
pub struct DeterministicRng {
    streams: [XorShift128Plus; RngStreamId::ALL.len()],
}

impl DeterministicRng {
    pub fn new(seed: u64) -> Self {
        let streams = std::array::from_fn(|idx| {
            let salted = seed ^ STREAM_SALT[idx];
            XorShift128Plus::from_seed(salted)
        });
        Self { streams }
    }

    pub fn reseed(&mut self, seed: u64) {
        for (idx, stream) in self.streams.iter_mut().enumerate() {
            let salted = seed ^ STREAM_SALT[idx];
            stream.reseed(salted);
        }
    }

    pub fn next_u64(&mut self, stream: RngStreamId) -> u64 {
        self.streams[stream.index()].next_u64()
    }

    pub fn gen_range_i32(
        &mut self,
        stream: RngStreamId,
        range: std::ops::RangeInclusive<i32>,
    ) -> i32 {
        self.streams[stream.index()].gen_range_i32(range)
    }
}

impl FromWorld for DeterministicRng {
    fn from_world(world: &mut World) -> Self {
        let seed = world
            .get_resource::<RngSeed>()
            .copied()
            .unwrap_or_default()
            .0;
        Self::new(seed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_sequences_match() {
        let mut rng_a = DeterministicRng::new(42);
        let mut rng_b = DeterministicRng::new(42);
        for stream in RngStreamId::ALL {
            for _ in 0..8 {
                assert_eq!(rng_a.next_u64(stream), rng_b.next_u64(stream));
            }
        }
    }

    #[test]
    fn reseed_resets_streams() {
        let mut rng = DeterministicRng::new(1);
        let first = rng.next_u64(RngStreamId::Map);
        let second = rng.next_u64(RngStreamId::Map);
        assert_ne!(first, second);
        rng.reseed(1);
        assert_eq!(first, rng.next_u64(RngStreamId::Map));
    }

    #[test]
    fn range_generation_is_inclusive() {
        let mut rng = DeterministicRng::new(7);
        for _ in 0..32 {
            let value = rng.gen_range_i32(RngStreamId::Neutral, -2..=2);
            assert!((-2..=2).contains(&value));
        }
    }
}
