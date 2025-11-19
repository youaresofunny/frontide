# NETWORKING.md

## NSNM v1 — Authoritative Lockstep + Windowing

> Epic: Ship NSNM v1 across the FRONTIDE stack.  
> Goal: deterministic 20 Hz authoritative lockstep with sliding windows, NACK repair, hashes, snapshots, fog filtering, tooling, and rollout guardrails.

### Success Criteria (Definition of Done)

- Sessions sustain 20 Hz under 0–10 % loss / 0–100 ms jitter with no reject storms, holes, or stalls > 1 tick.
- Live sessions and replays share byte-exact command logs.
- Cross-platform determinism check (Win/macOS/Linux) remains green.
- Late join and reconnect complete < 1 s (LAN) / < 3 s (WAN).
- Fog-secure mode prevents unseen intel leakage.
- NSNM v1 becomes default; no alternate stack remains.

### Crate / Directory Plan

| Crate | Responsibility |
| --- | --- |
| `frontide_net_proto` | Packet structs, encode/decode, ack ranges, CRC/hash. |
| `frontide_net_core` | Sliding windows, credits, watermarks, timers. |
| `frontide_net_runtime` | Client runtime API (`connect`, `submit_local_cmds`, `poll_authoritative_frames`, …). |
| `frontide_net_client` | Bevy-facing client plugin: NSNM handshake, snapshot hash tracker, event surface. |
| `frontide_net_server` | Authoritative frame builder, snapshotter, fog filtering. |
| `frontide_net_authority` | Authority runner scaffolding (snapshot cache, schedule, tick pacing). |
| `frontide_net_tools` | Fuzz/load harness, packet dumpers, pcap logger. |
| `frontide_sim_bridge` | Glue from authoritative frames into deterministic sim + state hashing. |

### Issues & Deliverables

#### A — Protocol & Handshake (v1.1)

- ✅ Packets implemented in `frontide_net_proto`; round-trip encode/decode tests landed.
- Packets: `C2S_CMD_BUNDLE`, `S2C_AUTH_FRAME`, `C2S_NACK_REQ`, `S2C_SNAPSHOT`, `S2C_DESYNC`.
- Binary little-endian, varint lengths, u64 CRCs, schema/version gates, optional Ed25519 signing.
- Acceptance: golden encode/decode vectors (≥100), 1 h cargo-fuzz decode campaign.

#### B — Window, Watermarks, Credit

- ✅ Sliding window + credit tracker shipped in `frontide_net_core` with property-style coverage.
- Sliding window `[WIN.min, WIN.max]` from `progress_tick`.
- Per-peer watermarks (`send_high`, `recv_high`, `ack_high`), credit backpressure and bundling.
- Acceptance: property tests (credit non-negative, rings bounded), bursty loss sim => zero in-window rejects.

#### C — Authoritative Frame Builder (Server)

- ✅ Deterministic merge queue and resend cache in `frontide_net_server`.
- Deterministic per-tick merge of player commands, grace timeout (≈15 ms), tick sealing and broadcast, ack piggyback.
- Acceptance: 10 % loss / 100 ms jitter => continuous frames without holes; bounded CPU/queues.

#### D — Client Runtime & Sim Bridge

- ✅ Runtime API + bundling complete; sim bridge replayer available.
- API surface for connect/submit/poll/advance/stats; fixed-tick integration consuming contiguous frames only.
- Input lead = 2 ticks, local bundling `(t-1, t, t+1)`.
- Acceptance: 30 min soak, no apply stalls > 1 tick.

#### E — NACK Repair & Redundancy

- ✅ NACK ranges + redundant resend path wired between runtime and server.
- Sparse NACK ranges, rate limiting, resend cache sized to window span, redundant bundling.
- Acceptance: 20–30 % loss spike for 1–2 s recovers without desync or pauses.

#### F — Rolling State Hash & Desync Flow

- ✅ XXH3_64 seeded from handshake; server captures cached snapshots every 60 ticks and verifies client reports, emitting `S2C_DESYNC` with offender details when hashes diverge. Tower Defense client now reports local hashes via the render layer, and net_tools exposes a `hash=` interval toggle.
- Acceptance: Win/mac/Linux run 10 k ticks → identical hashes (e.g. `frontide-net-tools server 127.0.0.1:9100 1@127.0.0.1:9101 hash=60` with a matching Tower Defense client; HUD alerts/logs must stay quiet).
- ✅ Extracted Bevy-facing adapters: `frontide_net_client` bundles NSNM client wiring (env config, command buffer, snapshot hash events) while `frontide_net_authority` hosts the authority loop + snapshot cache. Tower Defense now composes both via declarative plugins.

#### G — Snapshots for Late Join / Reconnect

- ✅ Authority runtime snapshots every `handshake.snapshot_interval` ticks, caches them, and replays post-snapshot frames to any session that handshakes late or reconnects. Clients ingest chunks via `NetSnapshotReady` and feed deterministic inboxes. The chaos harness now returns structured stats plus the `late_join_client_catches_up_with_snapshot` test, which spins up a second client at tick 60 and proves it applies snapshots and reaches the authority window bound without stalls.
- Delta snapshots every 120 ticks, chunked transfers, apply-then-replay pipeline.
- Acceptance: rejoin < 1 s LAN / < 3 s WAN, no post-catch-up stalls > 1 tick.

#### H — Fog-of-War Security Mode

- ✅ Authority runtime now requires a `FogFilter` implementation whenever `FogPolicy::FogSecure` is negotiated. The filter runs per session on authoritative frames and streamed snapshots so game-side logic can strip hidden intel deterministically (`frontide_net_server::runtime::FogFilter` with tests `fog_filter_applies_to_frames_per_session` and `fog_filter_applies_to_snapshots`).
- Acceptance: red-team verifies no leakage; hashes match full-truth mode.

#### I — Tooling & Telemetry

- ✅ `frontide-net-tools` now exports Prometheus-friendly metrics for the client, authority, and chaos harness (`metrics=<path>`) and records synthetic NSNM traffic into deterministic PCAP files (`pcap=<path>`). Chaos scenarios retain per-client progress/snapshot counts while the UDP client/server CLIs emit window/credit gauges for Grafana.
- CLI chaos harness (loss/jitter/reorder patterns), pcap/hex dumpers, Grafana-ready metrics (window occupancy, credit, loss, RTT).
- Acceptance: 8-player 60 min soak, bounded buffers/allocs, telemetry exports.

#### J — Deployment & Kill-Switch

- ✅ NSNM v1 is now the only networking path. Tower Defense always boots the NSNM stack, and `frontide-net-tools` no longer gates commands on `FRONTIDE_NET_MODE`.
- Acceptance: QA green on NSNM when the kill-switch is removed.

### API Sketch (Net Runtime)

```rust
pub struct ConnectCfg { /* addr, token, sim_hz, fog_policy, ... */ }
pub struct SessionId(pub u32);

pub trait NetRuntime {
    fn connect(&mut self, cfg: ConnectCfg) -> SessionId;
    fn submit_local_cmds(&mut self, tick: u32, cmds: &[Command]);
    fn poll_authoritative_frames(&mut self) -> Vec<AuthFrame>;
    fn advance_window(&mut self, progress_tick: u32);
    fn stats(&self) -> NetStats;
}

pub struct AuthFrame {
    pub tick: u32,
    pub cmds: Vec<CanonCmd>,
    pub frame_crc: u64,
    pub progress_tick: u32,
    pub win: (u32, u32),
}
```

Admission helper:

```rust
fn admit(t: u32, win: (u32, u32), ring: &mut Ring) -> Result<(), DropReason> {
    if t < win.0 || t > win.1 {
        return Err(DropReason::OutOfWindow);
    }
    if ring.contains(t) {
        return Err(DropReason::Duplicate);
    }
    ring.insert(t);
    if ring.len() > MAX_WINDOW_SLOTS {
        ring.evict_lowest();
    }
    Ok(())
}
```

### Test Matrix & KPIs

1. Net chaos: loss 0/2/5/10 %, jitter 0/50/100 ms, reorder 0/25/50 %; 60 min soak.
2. Slow peer: one client 200 ms RTT, smooth session, credit throttling.
3. Snapshot paths: late join at minute 5/15, reconnect after 30 s drop.
4. Desync hunt: forced platform diffs trigger hash alerts.
5. Security: invalid signatures/opcodes rejected; fog mode leak test.
6. Replay: network log == offline replay (byte-exact).

KPIs (gates): reject rate < 0.01 %, no stalls > 1 tick, bandwidth ≤ 10 KB/s @ 20 Hz, reconnect ≤ targets.

### Rollout Phases

0. Land `frontide_net_proto` + encode/decode tests.  
1. Add server frame builder & client runtime behind feature flag.  
2. Bridge into sim, replay equivalence tests.  
3. Snapshots + reconnect + fog mode.  
4. Tooling, dashboards, long soaks.  
5. Enable by default, remove alternate paths.

### Risks & Mitigation

- Float nondeterminism → continue fixed-point façade; hash only deterministic subset.  
- Snapshot bloat → delta/chunking with bandwidth caps.  
- NACK DoS → rate-limit, cap ranges, per-IP quotas.  
- Grace timeout tuning → start 15 ms, auto-tune via measured RTT.

### Related Plans

- Client render/prediction smoothing tasks are tracked in `docs/FRONTIDE_RENDER_LAYER.md`.

## NSNM Peer Drop Policy

This note captures the authoritative peer drop behaviour implemented by the
NSNM v1 runtime so every crate and operator shares the same expectations.

### Admission & Window Guardrails

- Session metadata (player slot, credit/window, grace ticks) is defined by
  `AuthoritySessionConfig` / `AuthorityConfig`
  (`frontide/net_authority/src/lib.rs`).
- The authoritative `FrameQueue` (`frontide/net_server/src/lib.rs`) wraps a
  `WindowTracker` from `frontide/net_core`, so each peer’s submissions must land
  inside the `[win_min, win_max]` range. Sequence IDs/ack windows ensure a
  monotonic stream even under loss.
- The queue tracks redundancy via its resend cache; duplicate submissions are
  dropped before they enter the merge path.

### Grace & Drop Escalation

- Every slot inherits the configured `grace_ticks`. While all peers stay within
  window, the queue waits for `player_count` submissions.
- When a peer misses more than `grace_ticks`, the authority seals the frame
  (with `missing_players` filled) and continues progressing. Downstream
  telemetry surfaces the offender list to operators.
- The current policy **does not automatically eject the peer**; instead, the
  authoritative runner expects an operator instruction (CLI restart, config
  change, or manual kill) if a peer should be kicked. This keeps state changes
  deterministic and observable.

### Rejoin / Manual Removal Path

- When a peer reconnects it must perform the full handshake again. The server
  streams the most recent cached snapshot followed by the delta frames (see
  `AuthorityRuntime::with_snapshot_and_fog`), so the returning session catches
  up without manual intervention.
- Operators that decide to remove a peer entirely update the authority’s CLI
  session list or restart the sim; the next broadcast cycle will no longer
  expect commands from that slot.

This policy guarantees that the server never silently alters the player set,
keeps every decision reproducible, and still bounds latency via the grace
timeout + telemetry.
