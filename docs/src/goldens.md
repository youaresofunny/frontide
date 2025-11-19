# Golden Suites & CI Harness

The goldens CLI wraps every deterministic snapshot used by the project and is
intended to run on all operating systems in CI.

```
# Run every scenario, visual hash, stress sim, and replay check
default> cargo run -p frontide_examples_goldens

# List available data-driven scenarios
$ cargo run -p frontide_examples_goldens -- --list

# Execute only the FoW scenarios
$ cargo run -p frontide_examples_goldens -- --suite fog

# Generate FoW / influence visual hashes without running the replay suite
$ cargo run -p frontide_examples_goldens -- --visual

# Fire the heavy deterministic replays
$ cargo run -p frontide_examples_goldens -- --replays
```

The stress simulations currently cover:

- `path_stress`: 200 agents navigating a corridor with obstruction updates.
- `influence_decay_stress`: diffusion + decay + moving emitters to ensure the
  per-tick budgets remain deterministic.

Replay checks piggyback on the example replay harness and simply execute the
golden CLI with the `--replays` flag so CI has a single entrypoint.

Visual hashes convert FoW visibility and influence grid values into byte arrays
before hashing with BLAKE3, giving us a deterministic “render” for regression
tracking without generating PNG assets.

## F12 Golden Additions

- `golden_snapshot_reload` (unit test in `tests/f12.rs`) advances a minimal sim,
  saves a snapshot, reloads it, and asserts that the resumed world hash matches
  the baked constants.
- `golden_nsnm_checksum` runs the deterministic NSNM chaos harness with three
  clients, enabling snapshot/state-hash intervals and verifying that each client
  reports hashes while staying in sync.
- `golden_replay_diff_detects_tick` generates baseline/mutated replays and
  exercises `frontide_replay_tools` to ensure the diff/bisect flows pinpoint the
  first divergent tick.

## Example Runner

A companion CLI makes it easier to explore the shipped demos:

```
$ cargo run -p frontide_examples_runner -- list
  minimal        – Fixed-tick hello world showing the core schedule.
  hook-demo      – Ability hook playground demonstrating effect callbacks.
  tower-defense  – Tower defense sandbox built on the FRONTIDE core APIs.

$ cargo run -p frontide_examples_runner -- run tower-defense --release
```

Both tools integrate with the mdBook documentation and the workspace `just`
commands so that CI (and developers) have a single workflow for running golden
replays, stress sims, and examples.
