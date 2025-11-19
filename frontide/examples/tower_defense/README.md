# FRONTIDE Tower Defense Example

Interactive tower-defense sandbox that exercises the deterministic `frontide_core`
fixed-tick loop. The sim renders a simple 2D lane and lets you place towers with the
mouse while the lockstep schedule advances in the background.

Run the demo from the workspace root:

```bash
cargo run -p frontide_examples_tower_defense
```

Controls:

- Left click on any non-lane tile to queue a tower build (ghost indicator shows validity).
- Towers fire automatically once their cooldowns are ready; creeps leak if they reach the end.
- Shared HUD (top-left) mirrors the engine HUD module: tick telemetry, creep/tower totals, and
  delta timing pulled from the fixed schedule.
- The minimap (bottom-right) tracks creeps and towers, mirroring FoW-aware overlays used by
  Tidebound.
- Press `F1` to view raw authoritative poses (no render delay) or `F2` to re-enable FRONTIDE's
  smoothing pipeline.
- Press `F4` to toggle periodic render-metrics logging; when built with the `frontide_render/debug_overlay`
  feature, `F3` shows the on-screen diagnostics overlay.
- If the authority reports a hash mismatch, a HUD alert highlights the tick and offending players so
  you can capture logs immediately.

The client defaults to offline mode and runs the deterministic sim locally. To join an NSNM v1
authority:

1. Launch the server (authoritative simulation + NSNM transport):

   ```bash
   cargo run -p frontide_examples_tower_defense --bin server -- 127.0.0.1:9100 1@127.0.0.1:9101
   ```

   The argument format is `<bind_addr> <session@peer_addr> [...]`. In this example the authority
   listens on `127.0.0.1:9100` and expects a single client with session id `1` bound to
   `127.0.0.1:9101`.

2. Start the client with the NSNM environment variables:

   ```bash
   FRONTIDE_TD_NET_REMOTE=127.0.0.1:9100 \
   FRONTIDE_TD_NET_BIND=127.0.0.1:9101 \
   FRONTIDE_TD_NET_SESSION=1 \
   FRONTIDE_TD_NET_SIM_HZ=40 \
   FRONTIDE_TD_NET_INPUT_LEAD=2 \
   FRONTIDE_TD_NET_MAX_WINDOW=64 \
   FRONTIDE_TD_NET_GRACE_TICKS=1 \
   FRONTIDE_TD_NET_LATENCY_MS=0 \
   cargo run -p frontide_examples_tower_defense
   ```

   The client blocks until the handshake completes, then streams authoritative frames and snapshots
   from the server while rendering locally with the FRONTIDE render timeline (render delay,
   interpolation, and deterministic snapshots). The shared simulation runs at 40 Hz; set
   `FRONTIDE_TD_NET_SIM_HZ` if you need to match a different authority configuration.

For ad-hoc soak tests with the CLI tools you can enable rolling state hashes directly on the
authority:

```bash
frontide-net-tools server 127.0.0.1:9100 1@127.0.0.1:9101 hash=60
```

   The client HUD will raise an alert if any mismatch is detected during the run.

   Use `FRONTIDE_TD_NET_LATENCY_MS` to specify client command latency in milliseconds (rounded up to
   the nearest tick), or `FRONTIDE_TD_NET_LATENCY` to set raw tick offsets directly.

Every tick uses deterministic fixed-point math so the outcome stays identical across platforms.
See `docs/TOWER_DEFENSE_DEMO.md` for the design note and extension ideas.
