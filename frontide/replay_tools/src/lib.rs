//! Replay inspection utilities (initial F12 tooling scaffold).
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use frontide_core::SimTick;
use frontide_replay::{
    diff::{diff_replays, ReplayDiff},
    hash_with_u64, parse_replay, Replay, ReplayParseError, SnapshotHasher,
};

/// In-memory representation of a replay file.
#[derive(Clone, Debug)]
pub struct ReplayHandle {
    path: PathBuf,
    bytes: Vec<u8>,
    hash: u64,
    replay: Replay,
}

impl ReplayHandle {
    /// Raw file contents.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Deterministic checksum of the replay payload.
    pub fn hash(&self) -> u64 {
        self.hash
    }

    /// Source path of the replay (if available).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Parsed replay representation.
    pub fn replay(&self) -> &Replay {
        &self.replay
    }
}

/// High-level metadata extracted from a replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayInfo {
    pub path: PathBuf,
    pub size_bytes: usize,
    pub hash: u64,
}

/// Placeholder timeline entry (real parsing will land in later milestones).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineEntry {
    pub tick: SimTick,
    pub summary: String,
    pub per_player: Vec<PlayerCount>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerCount {
    pub slot: u16,
    pub count: usize,
}

/// Lightweight hash of replay commands up to a specific tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotLike {
    pub tick: SimTick,
    pub hash: u64,
    pub command_count: usize,
    pub per_player: BTreeMap<u16, usize>,
}

/// Open a replay file for inspection.
pub fn open(path: impl AsRef<Path>) -> Result<ReplayHandle> {
    let path_ref = path.as_ref();
    let bytes = fs::read(path_ref)
        .with_context(|| format!("failed to read replay {}", path_ref.display()))?;
    let replay = parse_replay(&bytes).map_err(|err| to_anyhow(err, path_ref))?;
    let hash = hash_bytes(&bytes);
    Ok(ReplayHandle {
        path: path_ref.to_path_buf(),
        bytes,
        hash,
        replay,
    })
}

/// Produce lightweight metadata for a replay.
pub fn replay_info(handle: &ReplayHandle) -> ReplayInfo {
    ReplayInfo {
        path: handle.path.clone(),
        size_bytes: handle.bytes.len(),
        hash: handle.hash,
    }
}

/// Return a stub timeline describing the replay payload.
pub fn timeline(
    handle: &ReplayHandle,
    from: Option<SimTick>,
    to: Option<SimTick>,
) -> Vec<TimelineEntry> {
    if handle.replay.commands.is_empty() {
        return vec![TimelineEntry {
            tick: SimTick(0),
            summary: "no commands recorded".to_string(),
            per_player: Vec::new(),
        }];
    }
    let per_tick_counts = handle.replay.command_counts_by_tick();
    let from_tick = from.unwrap_or(SimTick(0)).0;
    let to_tick = to.map(|t| t.0);
    let mut entries = Vec::new();
    for (tick, count) in per_tick_counts.iter() {
        if *tick < from_tick {
            continue;
        }
        if let Some(max_tick) = to_tick {
            if *tick > max_tick {
                break;
            }
        }
        let per_player_counts = handle
            .replay
            .commands_for_tick(SimTick(*tick))
            .into_iter()
            .fold(Vec::<PlayerCount>::new(), |mut acc, record| {
                if let Some(entry) = acc
                    .iter_mut()
                    .find(|entry| entry.slot == record.player_slot)
                {
                    entry.count += 1;
                } else {
                    acc.push(PlayerCount {
                        slot: record.player_slot,
                        count: 1,
                    });
                }
                acc
            });
        entries.push(TimelineEntry {
            tick: SimTick(*tick),
            summary: format!("{count} command(s)"),
            per_player: per_player_counts,
        });
        if entries.len() == 20 {
            break;
        }
    }
    if entries.is_empty() {
        entries.push(TimelineEntry {
            tick: SimTick(from_tick),
            summary: "no commands in range".to_string(),
            per_player: Vec::new(),
        });
    }
    entries
}

/// Copy the replay into a new file with commands filtered to the given tick range.
pub fn slice(
    handle: &ReplayHandle,
    out_rep: impl AsRef<Path>,
    from: SimTick,
    to: SimTick,
) -> Result<()> {
    let path = out_rep.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let sliced = frontide_replay::slice::slice_replay(handle.replay(), from, to);
    let bytes = sliced.write_to_bytes();
    fs::write(path, bytes).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

/// Determine the first differing tick between two replay handles using the
/// shared parser/diff engine.
pub fn first_divergence(a: &ReplayHandle, b: &ReplayHandle) -> Option<SimTick> {
    diff_replays(&a.replay, &b.replay).and_then(|diff| diff.tick)
}

/// Returns the diff between two replays if they diverge.
pub fn verify_replays(a: &ReplayHandle, b: &ReplayHandle) -> Option<ReplayDiff> {
    diff_replays(&a.replay, &b.replay)
}

/// Builds a snapshot-like hash of commands up to the provided tick.
pub fn replay_to_tick(handle: &ReplayHandle, target: SimTick) -> Result<SnapshotLike> {
    let commands: Vec<&frontide_replay::CommandRecord> = handle
        .replay
        .commands
        .iter()
        .filter(|command| command.tick.0 <= target.0)
        .collect();
    if commands.is_empty() {
        return Err(anyhow!(
            "replay does not contain commands at or before tick {}",
            target.0
        ));
    }
    let per_player = aggregate_player_counts(&commands);
    let hash = hash_with_u64(|hasher| {
        for command in &commands {
            hasher.write_u64(command.tick.0);
            hasher.write_u16(command.player_slot);
            hasher.write_u16(command.action_kind);
            hasher.write_u32(command.payload.len() as u32);
            hasher.write_bytes(&command.payload);
        }
    });
    Ok(SnapshotLike {
        tick: target,
        hash,
        command_count: commands.len(),
        per_player,
    })
}

fn aggregate_player_counts(commands: &[&frontide_replay::CommandRecord]) -> BTreeMap<u16, usize> {
    let mut counts = BTreeMap::new();
    for command in commands {
        *counts.entry(command.player_slot).or_insert(0) += 1;
    }
    counts
}

/// Summary returned by [`bisect_replay`].
#[derive(Debug)]
pub struct BisectOutcome {
    pub iterations: usize,
    pub last_diff: Option<ReplayDiff>,
    pub final_tick: SimTick,
}

/// Performs a binary search to locate the earliest divergence between the reference replay and
/// a runner-produced replay. The `runner` closure should return a replay captured from the same
/// scenario up to the requested tick.
pub fn bisect_replay<F>(
    reference: &ReplayHandle,
    from: SimTick,
    to: SimTick,
    mut runner: F,
) -> Result<BisectOutcome>
where
    F: FnMut(SimTick) -> Result<ReplayHandle>,
{
    if reference.replay.commands.is_empty() {
        return Err(anyhow!("reference replay is empty"));
    }
    let mut low = from.0;
    let mut high = to.0.max(from.0);
    let mut iterations = 0usize;
    let mut last_diff = None;

    while low < high {
        let mid = (low + high) / 2;
        let target = SimTick(mid);
        let slice = reference.replay.slice_by_tick(SimTick(0), target);
        let candidate = runner(target)?;
        let candidate_slice = candidate.replay().slice_by_tick(SimTick(0), target);
        iterations += 1;
        if let Some(diff) = diff_replays(&slice, &candidate_slice) {
            last_diff = Some(diff);
            if mid == low {
                break;
            }
            high = mid;
        } else {
            low = mid.saturating_add(1);
        }
    }

    Ok(BisectOutcome {
        iterations,
        last_diff,
        final_tick: SimTick(low),
    })
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    hash_with_u64(|hasher: &mut SnapshotHasher| hasher.write_bytes(bytes))
}

fn to_anyhow(err: ReplayParseError, path: &Path) -> anyhow::Error {
    anyhow::anyhow!("failed to parse replay {}: {}", path.display(), err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    const MAGIC: [u8; 8] = [b'F', b'R', b'R', b'E', b'P', 0, 0, 0];

    fn build_replay(commands: &[(u32, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&MAGIC);
        bytes.extend_from_slice(&1u32.to_le_bytes()); // version
        bytes.extend_from_slice(&123u64.to_le_bytes()); // seed
        bytes.extend_from_slice(&30u32.to_le_bytes()); // tps
        bytes.extend_from_slice(&0xdead_beefu32.to_le_bytes()); // build hash
        bytes.extend_from_slice(&0x1111_2222u32.to_le_bytes()); // map crc
        bytes.extend_from_slice(&0x3333_4444u32.to_le_bytes()); // ruleset hash
        bytes.extend_from_slice(&(1u32).to_le_bytes()); // players
        bytes.extend_from_slice(&(commands.len() as u32).to_le_bytes()); // command hint
        bytes.extend_from_slice(&[0u8; 32]); // reserved

        // player block
        bytes.extend_from_slice(&0u16.to_le_bytes()); // slot
        bytes.extend_from_slice(&3u16.to_le_bytes()); // buffer ticks
        bytes.extend_from_slice(&0x5555_6666u32.to_le_bytes()); // faction hash
        let name = b"Test";
        bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
        bytes.extend_from_slice(name);

        for (idx, (tick, payload)) in commands.iter().enumerate() {
            bytes.extend_from_slice(&tick.to_le_bytes());
            bytes.extend_from_slice(&0u16.to_le_bytes()); // player slot
            bytes.extend_from_slice(&(10u16 + idx as u16).to_le_bytes()); // action kind
            bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            bytes.extend_from_slice(payload);
        }

        bytes.extend_from_slice(&0u32.to_le_bytes()); // crc placeholder
        bytes
    }

    fn build_simple_replay(ticks: &[u32], command_hint: u32) -> Vec<u8> {
        let commands: Vec<(u32, Vec<u8>)> = ticks
            .iter()
            .enumerate()
            .map(|(idx, tick)| (*tick, vec![idx as u8]))
            .collect();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&MAGIC);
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
        bytes.extend_from_slice(&3u16.to_le_bytes());
        bytes.extend_from_slice(&0x1234_5678u32.to_le_bytes());
        let name = b"Player";
        bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
        bytes.extend_from_slice(name);
        for (tick, payload) in commands {
            bytes.extend_from_slice(&tick.to_le_bytes());
            bytes.extend_from_slice(&0u16.to_le_bytes());
            bytes.extend_from_slice(&10u16.to_le_bytes());
            bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&payload);
        }
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes
    }

    fn temp_path(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        path.push(format!("frontide_replay_tools_{name}_{nanos}.rep"));
        path
    }

    #[test]
    fn open_infers_hash_and_size() {
        let path = temp_path("info");
        let replay_bytes = build_replay(&[(5, &[1, 2][..])]);
        fs::write(&path, replay_bytes).unwrap();
        let handle = open(&path).unwrap();
        let info = replay_info(&handle);
        assert_eq!(info.size_bytes, handle.bytes().len());
        assert!(info.hash != 0);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn slice_copies_payload() {
        let path = temp_path("slice_src");
        let out = temp_path("slice_out");
        let replay_bytes = build_replay(&[(1, &[1u8, 2, 3][..]), (15, &[4u8][..])]);
        fs::write(&path, replay_bytes.clone()).unwrap();
        let handle = open(&path).unwrap();
        slice(&handle, &out, SimTick(0), SimTick(10)).unwrap();
        let copied = fs::read(&out).unwrap();
        let sliced = frontide_replay::slice::slice_replay(handle.replay(), SimTick(0), SimTick(10));
        assert_eq!(copied, sliced.write_to_bytes());
        fs::remove_file(path).unwrap();
        fs::remove_file(out).unwrap();
    }

    #[test]
    fn divergence_detects_mismatch() {
        let path_a = temp_path("diff_a");
        let path_b = temp_path("diff_b");
        fs::write(&path_a, build_replay(&[(1, &[1u8][..])])).unwrap();
        fs::write(&path_b, build_replay(&[(2, &[2u8][..])])).unwrap();
        let a = open(&path_a).unwrap();
        let b = open(&path_b).unwrap();
        assert_eq!(first_divergence(&a, &a), None);
        assert_eq!(first_divergence(&a, &b), Some(SimTick(1)));
        fs::remove_file(path_a).unwrap();
        fs::remove_file(path_b).unwrap();
    }

    #[test]
    fn replay_to_tick_hash_changes_over_time() {
        let bytes = build_replay(&[(5, &[1, 2][..]), (7, &[3][..]), (10, &[4][..])]);
        let handle = open_from_bytes(bytes);
        let snap_a = replay_to_tick(&handle, SimTick(7)).expect("snapshot");
        let snap_b = replay_to_tick(&handle, SimTick(10)).expect("snapshot");
        assert_eq!(snap_a.command_count, 2);
        assert_ne!(snap_a.hash, snap_b.hash);
        assert_eq!(snap_a.per_player.get(&0), Some(&2));
    }

    #[test]
    fn bisect_runner_closure_reports_diff() {
        let bytes = build_simple_replay(&[1, 2, 3, 4], 4);
        let reference = ReplayHandle {
            path: PathBuf::new(),
            bytes: bytes.clone(),
            hash: hash_bytes(&bytes),
            replay: parse_replay(&bytes).unwrap(),
        };
        let mut runner = |tick: SimTick| -> Result<ReplayHandle> {
            let mut replay = reference.replay.clone();
            if tick.0 >= 3 {
                replay.commands[2].payload = vec![9];
            }
            let bytes = replay.write_to_bytes();
            Ok(ReplayHandle {
                path: PathBuf::new(),
                hash: hash_bytes(&bytes),
                bytes,
                replay,
            })
        };
        let outcome =
            bisect_replay(&reference, SimTick(0), SimTick(4), &mut runner).expect("bisect");
        assert!(outcome.iterations > 0);
        assert!(outcome.last_diff.is_some());
    }

    fn open_from_bytes(bytes: Vec<u8>) -> ReplayHandle {
        let replay = parse_replay(&bytes).expect("parse replay");
        ReplayHandle {
            path: PathBuf::new(),
            hash: hash_bytes(&bytes),
            bytes,
            replay,
        }
    }
}
