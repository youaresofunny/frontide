use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use frontide_core::SimTick;
use frontide_replay::diff::{DiffDetails, ReplayDiffKind};
use frontide_replay_tools::{
    bisect_replay, open, replay_info, slice, timeline, verify_replays, ReplayHandle,
};
use frontide_snapshot::{diff_snapshots, read_snapshot_bytes};
use tempfile::NamedTempFile;

#[derive(Parser, Debug)]
#[command(author, version, about = "FRONTIDE replay utility (F12 scaffold)")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Show basic metadata for a replay file
    Info { path: PathBuf },
    /// Print a placeholder timeline summary
    Timeline {
        path: PathBuf,
        #[arg(long)]
        from: Option<u64>,
        #[arg(long)]
        to: Option<u64>,
    },
    /// Write a slice of the replay to a new file (currently copies the full payload)
    Slice {
        input: PathBuf,
        output: PathBuf,
        #[arg(long)]
        from: u64,
        #[arg(long)]
        to: u64,
    },
    /// Compare two replays and report if their payloads diverge
    Diff { a: PathBuf, b: PathBuf },
    /// Verify that two replays are identical; optionally dump snapshot diffs
    Verify {
        a: PathBuf,
        b: PathBuf,
        #[arg(long = "snapshot-a")]
        snapshot_a: Option<PathBuf>,
        #[arg(long = "snapshot-b")]
        snapshot_b: Option<PathBuf>,
    },
    /// Run a binary search against a runner command to find the earliest divergence
    Bisect {
        replay: PathBuf,
        #[arg(long)]
        runner: PathBuf,
        #[arg(long = "runner-arg")]
        runner_args: Vec<String>,
        #[arg(long, default_value_t = 0)]
        from: u64,
        #[arg(long)]
        to: Option<u64>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Info { path } => {
            let handle = open(path)?;
            let info = replay_info(&handle);
            let header = handle.replay().header.clone();
            println!("{}", info.path.display());
            println!("  size: {} bytes", info.size_bytes);
            println!("  hash: 0x{:016x}", info.hash);
            println!(
                "  version: {}  tps: {}  seed: {}",
                header.version, header.ticks_per_second, header.seed
            );
            println!(
                "  map_crc32: 0x{:08x}  ruleset_hash: 0x{:08x}",
                header.map_crc32, header.ruleset_hash
            );
            println!(
                "  commands: {} (hint {})",
                handle.replay().commands.len(),
                header.command_hint
            );
            if handle.replay().players.is_empty() {
                println!("  players: (none)");
            } else {
                println!("  players:");
                for player in handle.replay().players.iter() {
                    println!(
                        "    slot {} buffer {} faction 0x{:08x} name {}",
                        player.slot_index,
                        player.input_buffer_ticks,
                        player.faction_hash,
                        player.name
                    );
                }
            }
        }
        Command::Timeline { path, from, to } => {
            let handle = open(path)?;
            let entries = timeline(&handle, from.map(SimTick), to.map(SimTick));
            println!("Timeline (from {:?} to {:?}):", from, to);
            for entry in &entries {
                println!("  tick {:>8}: {}", entry.tick.0, entry.summary);
                for per_player in &entry.per_player {
                    println!(
                        "    slot {:>2}: {} command(s)",
                        per_player.slot, per_player.count
                    );
                }
            }
        }
        Command::Slice {
            input,
            output,
            from,
            to,
        } => {
            let handle = open(&input)?;
            slice(&handle, &output, SimTick(from), SimTick(to))?;
            println!(
                "wrote replay slice to {} (tick {}..={})",
                output.display(),
                from,
                to
            );
        }
        Command::Diff { a, b } => {
            let handle_a = open(&a)?;
            let handle_b = open(&b)?;
            if let Some(diff) = verify_replays(&handle_a, &handle_b) {
                print_diff(&diff, Some(&handle_a), Some(&handle_b));
            } else {
                println!(
                    "replays match (hash=0x{:016x}, size={} bytes)",
                    handle_a.hash(),
                    handle_a.bytes().len()
                );
            }
        }
        Command::Verify {
            a,
            b,
            snapshot_a,
            snapshot_b,
        } => {
            let handle_a = open(&a)?;
            let handle_b = open(&b)?;
            if let Some(diff) = verify_replays(&handle_a, &handle_b) {
                print_diff(&diff, Some(&handle_a), Some(&handle_b));
                if let (Some(sa), Some(sb)) = (snapshot_a.as_ref(), snapshot_b.as_ref()) {
                    print_snapshot_diff(sa, sb)?;
                }
                bail!("replays diverged");
            } else {
                println!(
                    "replays match (hash=0x{:016x}, size={} bytes)",
                    handle_a.hash(),
                    handle_a.bytes().len()
                );
                if snapshot_a.is_some() || snapshot_b.is_some() {
                    println!("snapshot flags ignored because replay diff reported no divergence");
                }
            }
        }
        Command::Bisect {
            replay,
            runner,
            runner_args,
            from,
            to,
        } => {
            let reference = open(&replay)?;
            let max_tick = to.or_else(|| {
                reference
                    .replay()
                    .commands
                    .last()
                    .map(|command| command.tick.0)
            });
            let hi_tick = max_tick.unwrap_or(from);
            if hi_tick < from {
                bail!("invalid bisect bounds (from {} > to {})", from, hi_tick);
            }
            let mut runner_closure =
                |target: SimTick| run_runner(&runner, &runner_args, SimTick(from), target);
            let outcome = bisect_replay(
                &reference,
                SimTick(from),
                SimTick(hi_tick),
                &mut runner_closure,
            )?;
            if let Some(diff) = outcome.last_diff {
                println!(
                    "divergence detected near tick {} after {} iterations",
                    diff.tick.map(|t| t.0).unwrap_or(outcome.final_tick.0),
                    outcome.iterations
                );
                print_diff(&diff, None, None);
            } else {
                println!(
                    "runner output matches reference replay through tick {} ({} iterations)",
                    outcome.final_tick.0, outcome.iterations
                );
            }
        }
    }
    Ok(())
}

fn print_diff(
    diff: &frontide_replay::diff::ReplayDiff,
    a: Option<&ReplayHandle>,
    b: Option<&ReplayHandle>,
) {
    match diff.kind {
        ReplayDiffKind::HeaderMismatch => {
            if let (Some(a), Some(b)) = (a, b) {
                println!(
                    "header mismatch (A hash=0x{:016x}, B hash=0x{:016x})",
                    a.hash(),
                    b.hash()
                );
            } else {
                println!("header mismatch detected");
            }
        }
        ReplayDiffKind::CommandMismatch => {
            if let DiffDetails::Command { index, left, right } = &diff.details {
                println!("command mismatch at index {} (tick {})", index, left.tick.0);
                println!(
                    "  A: player {} action {} payload {} bytes",
                    left.player_slot, left.action_kind, left.payload_len
                );
                println!(
                    "  B: player {} action {} payload {} bytes",
                    right.player_slot, right.action_kind, right.payload_len
                );
            }
        }
        ReplayDiffKind::LengthMismatch => {
            if let DiffDetails::Length { left, right } = diff.details {
                println!("command stream length mismatch (A={}, B={})", left, right);
            }
        }
    }
    if let Some(tick) = diff.tick {
        println!("first differing tick: {}", tick.0);
    }
}

fn print_snapshot_diff(path_a: &Path, path_b: &Path) -> Result<()> {
    let (_, bytes_a) = read_snapshot_bytes(path_a)
        .with_context(|| format!("failed to read snapshot {}", path_a.display()))?;
    let (_, bytes_b) = read_snapshot_bytes(path_b)
        .with_context(|| format!("failed to read snapshot {}", path_b.display()))?;
    let diff = diff_snapshots(&bytes_a, &bytes_b);
    println!(
        "snapshot diff: +{} entities, -{} entities, {} changed",
        diff.added_entities.len(),
        diff.removed_entities.len(),
        diff.entity_diffs.len()
    );
    for entity in diff.entity_diffs.iter().take(5) {
        println!(
            "  entity {} changed components: {:?}",
            entity.sim_id, entity.changed_components
        );
    }
    Ok(())
}

fn run_runner(
    runner: &Path,
    runner_args: &[String],
    range_start: SimTick,
    target: SimTick,
) -> Result<ReplayHandle> {
    let temp = NamedTempFile::new().context("failed to create runner output file")?;
    let output_path = temp.path().to_path_buf();
    let mut command = ProcessCommand::new(runner);
    command.args(runner_args);
    command
        .arg("--from")
        .arg(range_start.0.to_string())
        .arg("--to")
        .arg(target.0.to_string())
        .arg("--output")
        .arg(&output_path);
    let status = command
        .status()
        .with_context(|| format!("failed to run {}", runner.display()))?;
    if !status.success() {
        bail!("runner exited with {}", status);
    }
    let handle = open(&output_path)?;
    temp.close().ok();
    Ok(handle)
}
