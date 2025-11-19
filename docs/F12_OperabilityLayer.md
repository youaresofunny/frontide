# F12 — Operability Layer (Scaffold)

This document tracks the implementation of the operability layer (formerly split across
the standalone F12 roadmap). Recent changes move the snapshot crate from a stub to a
functional serializer that exports deterministic world state.

## Scope

- `frontide_net_proto`, `frontide_net_core`, `frontide_net_runtime`, `frontide_net_client`,
  `frontide_net_server`, `frontide_net_authority`: NSNM v1 networking (authoritative lockstep +
  sliding window).
- `frontide_sim_bridge`: deterministic glue between authoritative frames and the simulation schedule.
- `frontide_snapshot`: binary snapshot serializer/deserialiser.
- `frontide_replay_tools`: replay timeline/diff stubs.
- `frontide_inspector`: deterministic inspector stub.
- `frontide_core`: fixed-schedule labels for the new systems.

## Status

- ✅ Crates are registered in the workspace with placeholder APIs and tests.
- ✅ Fixed simulation schedule exposes the F12 stage labels.
- ✅ Snapshot serializer emits deterministic binaries (header, component table,
  entity payloads) and validates component layouts on load.
- ✅ NSNM v1 runtime runs in authority/replica mode: the host queues local
  inputs, enforces per-tick limits, streams authoritative frames, and
  the replica pipeline ingests validated snapshots.
- ⬜ Replay diff tooling, inspector capture, and end-user documentation.
- ⬜ Documentation for end-user tooling and telemetry budgets.

Subsequent commits will replace the stubs with full implementations and expand
this document with detailed instructions, configuration tables, and examples.

### Snapshot highlights

- Binary format: `SNAP` magic, version, seed, map CRC, component CRC, tick.
- Component registry: stable IDs, layout hashing, storage type verification.
- Entity payloads sorted by `SimIdComponent`; component blobs use `bincode`
  over `serde` data for deterministic reconstruction.
- Loader now clears the sim world, recreates entities (with `SimIdComponent`),
  restores registered components, resets `SimTick`, and reseeds deterministic
  RNG state.
- Loader validates headers/layout metadata and applies snapshots in place, so
  replay tooling can immediately diff or resume from deterministic state.

### NSNM v1 highlights

- Authority host owns the simulation tick, queues local command batches, and
  broadcasts deterministic authoritative frames with rolling hashes; replicas
  forward UI commands and consume the stream without running the heavy sim.
- Sliding windows (`frontide_net_core`) manage per-peer admission, credits,
  and resend caches while the runtime (`frontide_net_runtime`) handles NACK
  repair, redundant bundling, and progress advancement.
- The server runtime (`frontide_net_server`) seals ticks once input quorums
  are satisfied, broadcasts authoritative frames with acks, and exposes
  snapshot hooks for late-join/reconnect flows.
- `frontide_net_client` now bundles the Bevy integration (env parsing, command latency,
  snapshot hash tracker, event surface) while `frontide_net_authority` wraps the runtime with
  snapshot caching and tick pacing for examples and harnesses.
- `frontide_sim_bridge` feeds authoritative frames into the fixed simulation
  schedule and surfaces state hashes so snapshot/resync flows stay deterministic.

### Replay tooling highlights

- `frontide_replay_tools` now ships a `frontide-replay` CLI (`info`,
  `timeline`, `slice`, `diff`) while the library exposes matching helpers.
- Parser support in `frontide_replay` reads v1 headers, player blocks, and
  command streams so the CLI can report real metadata and first-divergence
  ticks even before the full diff/slice implementation arrives.
- Timeline output lists per-player command counts and `diff` reports the first
  mismatched command payload, while `slice` now writes a replay filtered to the
  requested tick range using the shared parser.

### Inspector highlights

- Channels track capture history in-memory with configurable tick cadence.
- `FixedCoreSet::InspectorCapture` schedules an automatic capture system so
  enabled channels record ticks without manual intervention.
- Optional output directories persist per-channel history as JSON snapshots,
  enabling external tooling to diff or archive inspector captures.

---

## Detailed Roadmap

# F12 — **Lockstep Net Stub · Snapshots · Replay Introspection · Sim Inspector**

Goal: add the **operability layer** required for real projects to develop, debug, and ship:
minimal **deterministic networking skeleton**, **save/load snapshots**, **replay diff & timeline tools**, and a **runtime inspector** (debug-only) — all without breaking determinism or engine purity.

---

## Architecture Overview

### New / Updated Crates

* `frontide_net_proto`, `frontide_net_core`, `frontide_net_runtime`, `frontide_net_server` — NSNM v1 authoritative lockstep pipeline (windowing, credits, NACK repair, redundancy).
* `frontide_sim_bridge` — deterministic adapter that feeds authoritative frames into the fixed simulation schedule.
* `frontide_snapshot` — **binary world snapshots** (save/load; endianness-stable).
* `frontide_replay_tools` — **timeline + diff CLI** (inspect, slice, compare).
* `frontide_inspector` — **deterministic sim inspector** (debug HUD & queries).
* `frontide_replay` (update) — expose hash/checksum APIs; indexing; bookmarks.
* `frontide_core` (update) — expose stable component registry for snapshot I/O.
* `frontide_examples` (update) — micro scenes + goldens.

> All runtime features run inside **FixedSim**; debug UI is **command-driven** to avoid nondeterministic inputs.

---

## Deterministic Scheduling (per tick)

```
FixedSim
  02: Netlock_RecvWindow        // NEW: collect remote commands for tick T
  04: Netlock_Validate          // NEW: window completeness, checksum check
  06: Netlock_Resync            // NEW: (optional) fast-forward / state load when allowed
  08: Snapshot_AutoHook         // NEW: optional periodic snapshot (disabled by default)
  10: OrdersApply               // existing
  20: StateMachineApply         // F10
  30: StatusEffectsTick         // F10
  35: Terrain/Spatial …         // F11
  40: StatsRecompute            // F10
  50: Movement / Combat …       // existing
  90: ReplayHashSample          // existing
  92: Netlock_SendLocal         // NEW: ship local commands for T+Δ
  94: Inspector_Capture         // NEW: capture whitelisted debug channels (dev only)
```

*Windowing:* The authority buffers inputs for tick `T` collected over a fixed horizon (`Δ=3` by default), applies them deterministically, and streams state deltas to replicas – no variable timestep.

---

## 1) NSNM v1 Networking (`frontide_net_proto`, `frontide_net_core`, `frontide_net_runtime`, `frontide_net_server`)

**Non-goals:** matchmaking, NAT traversal, rollback.
**Goals:** deterministic **authoritative lockstep** with **sliding window admission**, **credit-based flow control**, **redundant bundling**, **NACK repair**, and **snapshot-driven resync** suitable for LAN/dev validation.

**Key building blocks**

- `frontide_net_proto`: versioned packet schema (`CommandBundlePacket`, `AuthFramePacket`, `SnapshotPacket`, `NackRequestPacket`, CRC/rolling hash helpers).
- `frontide_net_core`: shared window tracker (`WindowTracker`), ack range logic, resend cache utilities, telemetry structs.
- `frontide_net_runtime`: client runtime (`ClientRuntime`) that buffers local commands, enforces `input_lead`, rebundles redundant frames, issues NACKs, and exposes `poll_outgoing_packets`/`poll_authoritative_frames`.
- `frontide_net_server`: authoritative runtime (`AuthorityRuntime`) that seals ticks once quorums are met, broadcasts frames with per-peer ack state, manages resend caches, and serves snapshots for late join/reconnect.
- `frontide_sim_bridge`: deterministic adapter from authoritative frames → fixed simulation schedule (applies frames only when contiguous, surfaces state hashes for diagnostics).

**Data path**

* **Authority**:
  * queues local command batches (bounded per tick) and tracks remote submissions via `WindowTracker`;
  * seals tick `T` when all required peers submit or the grace timeout elapses, then broadcasts `AuthFramePacket` with ack ranges and rolling hashes;
  * serves snapshots (`SnapshotPacket`) plus frame replay when replicas fall behind or reconnect with stale progress.
* **Replica**:
  * pushes UI commands into `ClientRuntime::submit_local_cmds`, which bundles them respecting window/credit limits;
  * polls authoritative frames via `poll_authoritative_frames`, handing them to `frontide_sim_bridge` only when contiguous;
  * emits `NackRequestPacket` for missing ticks and drops out-of-window frames deterministically.

**Scheduling**

- `FixedCoreSet::NetlockRecvWindow`   → ingest `CommandBundlePacket`s, update window state, queue submissions.
- `FixedCoreSet::NetlockValidate`     → seal authoritative ticks, raise resync markers when peers exceed `max_delay`.
- `FixedCoreSet::NetlockResync`       → drive snapshot/replay catch-up (late joins, reconnects).
- `FixedCoreSet::NetlockSend`         → flush bundles, resend caches, snapshots, and telemetry.

**Determinism guardrails**

- `SimClock { tick, seed }` remains the single deterministic timebase; avoid wall-clock anywhere in the NSNM pipeline.
- All packets carry version + CRC + rolling frame hashes; mismatches surface via telemetry and trigger resync instead of silent drops.
- Command submissions obey `input_lead`; replicas attempting to send ahead of the horizon receive deterministic errors.
- Flow-control stats (ack/send/recv highs, credit in flight, window bounds) power HUD/debug output and automated tests.

**Diagnostics & tooling**

- `frontide_net_tools` CLI orchestrates in-process authority/client harnesses, scripted jitter/loss, and long-running soaks.
- Metrics exporter + PCAP capture (`metrics=<path>`, `pcap=<path>`) ship with the CLI so chaos/soak runs produce Grafana-ready gauges and Wireshark-friendly captures.
- Golden tests exercise burst loss, reorder, reconnect, and snapshot recovery to guarantee deterministic convergence.
- Inspector/telemetry surfaces handshake progress, credit usage, resend counts, jitter estimates, and snapshot application events.

---

## 2) World Snapshots (`frontide_snapshot`)

**Purpose:** mid-game save/load; net resync; editor tooling.

**Format**

* Versioned binary; little-endian with **endianness-stable encoding**.
* Header: `SNAP{version:u16} {seed:u64} {map_crc:u32} {component_crc:u32} {tick:u64}`
* **Component table**: for each registered component type: type-id, `ComponentVersion(u16)`, field count/tags hash, entity count, layout hash.
* **Entity stream**: `(SimId, ArchetypeId, ComponentBlob[])`
* CRC32 of payload; optional zstd compression (deterministic).
* Provide `upgrade_snapshot_in_place(bytes)` hooks so golden fixtures can stay in sync when component versions evolve.

**Stable Component Registry**

* `frontide_core::snapshot_registry()` — ordered registration of *snapshotable* component types with **stable type IDs** (frozen once `v1`).
* Non-snapshot components are either **reconstructable** (e.g., caches) or ignored.

**APIs**

```rust
pub struct SnapshotMeta { pub tick: SimTick, pub map_crc: u32, pub seed: u64 }
pub fn take_snapshot() -> (SnapshotMeta, Vec<u8>);     // no allocation spikes; uses arenas
pub fn load_snapshot(bytes: &[u8]) -> Result<SnapshotMeta, SnapshotError>;
pub fn diff_snapshots(a: &[u8], b: &[u8]) -> SnapshotDiff; // structural diff for tools
```

**Scheduling**

* `Snapshot_AutoHook` can emit snapshots on fixed cadence (disabled by default; enabled in tests/dev via command).

---

## 3) Replay Introspection & Diff Tools (`frontide_replay_tools`)

**Objectives:** make **determinism debuggable**.

**Features**

* **Timeline**: list commands, events, state hashes by tick.
* **Slice**: extract `T0..T1` into a new replay file.
* **Diff**: compare two replays at hash divergence; dump **first differing tick** with a **component-level delta** using snapshot pairs.
* **Bookmarks**: mark ticks as named anchors (e.g., `#first_blood`).

**CLI**

```
frontide-replay \
  info path/to/game.rep
frontide-replay \
  timeline path/to/game.rep --from 0 --to 600 --events DamageEvent,StatusApplied
frontide-replay \
  diff a.rep b.rep --snap-a a.snap --snap-b b.snap
frontide-replay \
  slice game.rep --from 300 --to 1800 -o midgame.rep
frontide-replay \
  verify a.rep b.rep
frontide-replay \
  bisect game.rep --runner ./det_run.sh --from 0 --to 20000
```

**Library API**

```rust
pub fn open(path: &Path) -> ReplayHandle;
pub fn replay_to_tick(rep: &ReplayHandle, target: SimTick) -> Result<SnapshotLike>;
pub fn first_divergence(a: &ReplayHandle, b: &ReplayHandle) -> Option<SimTick>;
pub fn dump_tick_state(rep: &ReplayHandle, tick: SimTick) -> SnapshotLike;
```

---

## 4) Deterministic Sim Inspector (`frontide_inspector`)

**Purpose:** in-dev **observability** without affecting determinism.

**Principles**

* **No live input hotkeys** that vary by platform.
* Exposed as **commands** on the existing command stream, e.g.:

  * `Inspector.ToggleChannel("stats")`
  * `Inspector.CaptureGrid("fow")`
* Inspector stores **captured frames** (stats JSON, thumbnails) with tick numbers for post-run viewing.

**Channels (initial)**

* `stats`: entity counts, tick timings, dirty sets sizes.
* `grids`: FoW, influence, terrain modifiers — render via deterministic CPU rasters (raw buffer hash stored) before optionally writing PNG.
* `unit`: query by `SimId` → dump FSM state, statuses, final stats.

**APIs**

```rust
pub fn register_stats_channel(name: &str, every_n_ticks: u16);
pub fn register_grid_channel(name: &str, every_n_ticks: u16, provider: GridCaptureFn);
pub fn register_unit_channel(name: &str, provider: UnitCaptureFn) -> UnitChannelHandle;
pub fn inspector_capture_now(name: &str);
pub fn inspector_last_capture_meta(name: &str) -> Option<InspectorMeta>;
```

**Output**

* Writes to run directory `runs/{date}/tick_{T}/channel_{name}.{json|png}` (dev builds).
* Never read during sim; pure side-effect **after** `ReplayHashSample`.

---

## Hashing & OOS Diagnostics

* `frontide_replay` exposes `tick_hash(T)` and **rolling checksum** helpers (e.g., `adler32` over last K ticks) used by the NSNM diagnostics.
* On OOS:

  * Log: `tick`, local hash, remote hash, last equal tick, peer id(s).
  * If `ResyncPolicy::Snapshot`, request snapshot at last agreed checkpoint and **deterministically** replay to `T`.
* Document the chosen hashing polynomial (CRC32C Castagnoli) and rolling checksum seeds in `/docs/determinism/HASHING.md` and reference it in code comments.

---

## Performance Budgets

* **NSNM runtime**: memory-only; negligible CPU (≤ 0.2 ms/tick at 10 peers).
* **Snapshot**:

  * Save of 10k entities, 30 components: ≤ 20 ms (off the hot path via staged buffer).
  * Load: ≤ 30 ms; performed **between matches** or in resync barrier.
* **Replay tools**: offline; not part of tick budget.
* **Inspector**: capture ≤ 2 ms when triggered; channels disabled by default.

---

## Public APIs Summary

```rust
// frontide_net_runtime
pub struct ConnectCfg { pub session_id: SessionId, pub start_tick: u32, pub input_lead: u32,
                        pub max_window: u32, pub max_credit: u32 }
impl ClientRuntime {
    pub fn connect(cfg: ConnectCfg) -> Self;
    pub fn submit_local_cmds(&mut self, tick: u32, cmds: Vec<Vec<u8>>) -> Result<(), RuntimeError>;
    pub fn poll_outgoing_packets(&mut self) -> Vec<Packet>;             // bundles + NACKs
    pub fn push_authoritative_frame(&mut self, frame: AuthFramePacket); // from transport
    pub fn poll_authoritative_frames(&mut self) -> Vec<AuthFramePacket>; // contiguous frames
    pub fn advance_window(&mut self, progress_tick: u32);
    pub fn stats(&self) -> RuntimeStats;
}

// frontide_net_server
pub struct AuthorityConfig { pub start_tick: u32, pub grace_ticks: u32,
                             pub max_window: u32, pub max_credit: u32,
                             pub sessions: Vec<AuthoritySessionConfig> }
impl AuthorityRuntime<C: AuthorityChannel> {
    pub fn new(cfg: AuthorityConfig, channel: C) -> Result<Self, TransportError>;
    pub fn tick(&mut self) -> Result<(), TransportError>;              // drive I/O + ingest
    pub fn seal_ready_frames(&mut self, authority_tick: u32) -> Vec<AuthFramePacket>;
    pub fn poll_snapshots(&mut self) -> Vec<SnapshotPacket>;
    pub fn stats(&self) -> AuthorityStats;
}

// frontide_sim_bridge
pub trait AuthoritativeFrameSink {
    fn apply_frame(&mut self, frame: AuthFramePacket);
    fn apply_snapshot(&mut self, snapshot: &[u8]);
    fn pending_tick(&self) -> u32;
    fn state_hash(&self) -> u64;
}

// frontide_snapshot
pub fn take_snapshot() -> (SnapshotMeta, Vec<u8>);
pub fn load_snapshot(bytes: &[u8]) -> Result<SnapshotMeta, SnapshotError>;
pub fn diff_snapshots(a: &[u8], b: &[u8]) -> SnapshotDiff;
pub fn snapshot_component_registry() -> &'static [ComponentReg];
pub fn upgrade_snapshot_in_place(bytes: &mut [u8]) -> Result<(), SnapshotError>;

// frontide_replay_tools
pub fn open(path: &Path) -> ReplayHandle;
pub fn replay_to_tick(rep: &ReplayHandle, target: SimTick) -> Result<SnapshotLike>;
pub fn first_divergence(a: &ReplayHandle, b: &ReplayHandle) -> Option<SimTick>;
pub fn slice(in_rep: &Path, out_rep: &Path, from: SimTick, to: SimTick) -> Result<()>;
pub fn verify(a: &Path, b: &Path) -> Result<()>;

// frontide_inspector
pub fn register_stats_channel(name: &str, every_n_ticks: u16);
pub fn register_grid_channel(name: &str, every_n_ticks: u16, provider: GridCaptureFn);
pub fn register_unit_channel(name: &str, provider: UnitCaptureFn) -> UnitChannelHandle;
pub fn inspector_capture_now(name: &str);
pub fn inspector_last_capture_meta(name: &str) -> Option<InspectorMeta>;
```

---

## Data & Schemas

* `/schemas/snapshot.schema.json` — metadata header contract.
* `/schemas/inspector_channels.schema.json` — declared channels and formats.
* `/schemas/nsnm_authority_config.schema.json` — validated via CLI.

---

## Testing & Golden Suites

**Unit Tests**

* Snapshot roundtrip equality (`save→load→hash` identical).
* Cross-endian simulation (fake read with byte swap) yields same world.
* NSNM window completeness and checksum schedule.
* Inspector command encoding/decoding (no sim effect unless enabled).

**Golden**

* `golden_snapshot_reload`: take snapshot T=1200 → reload → continue; final hash equals baseline.
* `golden_nsnm_checksum`: 3 peers, periodic checksums → no OOS; hashes line up.
* `golden_replay_diff`: injected divergence at T=900 → tool finds first differing tick and component delta.
* `golden_nsnm_late_join`: host advances to T>300, late peer joins → snapshot resync, no “too early” spam.

**Property**

* Randomized command streams → snapshot at random ticks → resume; equality holds.
* Snapshot diffs are stable under component permutation (order-insensitive, id-stable).
* Replay `replay_to_tick` vs live sim equality for random seeds (bisect helper).
* `det_audit` (float lint) passes under fuzzed feature combinations.

---

## Migration Plan (repo)

**New crates**

* `frontide/net_proto/`, `frontide/net_core/`, `frontide/net_runtime/`, `frontide/net_server/`, `frontide/net_tools/`
* `frontide/sim_bridge/`
* `frontide/snapshot/`
* `frontide/replay_tools/`
* `frontide/inspector/`

**Touch points**

* `frontide_core`: snapshot registry + schedule labels.
* `frontide_replay`: hashing API surface, bookmarks.
* `frontide_examples`: add `examples/f12_*`.

**Feature flags**

* `"f12_nsnm"`, `"f12_snapshot"`, `"f12_replay_tools"`, `"f12_inspector"`; umbrella `"f12_all"` enables all four for examples/dev builds.
* All **off by default** for release builds; inspector only under `"devtools"`.

---

## Security / Correctness Guards

* Snapshots include **map CRC**, **component layout hash**, **component version**; mismatches hard-fail with human-readable errors.
* NSNM networking never executes remote code; only ingests validated `Command` schema; handshake carries `command_schema_crc` and rejects mismatches.
* Inspector write paths sanitized; outputs **post-hash** to avoid influencing state.

---

## Acceptance Criteria for F12

* ✅ Lockstep net stub enqueues/validates inputs; periodic checksum green; OOS surfaced with actionable info.
* ✅ Snapshot save/load deterministic; endianness-stable; validated by golden.
* ✅ Replay tools: timeline, slice, diff; “first differing tick” works with snapshot-assisted delta.
* ✅ Inspector captures dev-only artifacts via command channel; no sim influence; reproducible outputs.
* ✅ Docs: `/docs/F12_OperabilityLayer.md` (how-to, constraints, perf).
* ✅ Benchmarks documented in the Performance Budgets section.
* ✅ Cross-OS golden replays (Linux/macOS/Windows; x86_64 + arm64) produce identical hashes.
* ✅ `det_audit` lint confirms no floats in hash-sensitive code.
* ✅ Chaos test (≤10 % UDP loss/dup/reorder) resyncs cleanly; no persistent “too early” warnings.
* ✅ Snapshot save/load for 10 k entities meets stated size/time budgets on x86_64 & arm64.

---

## Implementation Checklist (Atomic)

**Scaffold & Scheduling**

* [x] Create new crates; wire FixedSim stages (02/04/06/08/92/94) with labels.
* [x] Expose `WorldHash::tick_hash()` from `frontide_replay`.

> `frontide/net_proto`, `frontide/net_core`, `frontide/net_runtime`, `frontide/net_server`, `frontide/net_authority`, and `frontide/net_client`
> now live in the workspace alongside the chaos/tooling crate. `FixedCoreSet::NetlockRecvWindow`,
> `NetlockValidate`, `NetlockResync`, and `NetlockSend` are defined in `frontide/core/src/time.rs` and
> are used by the NSNM client plugin (`frontide/net_client/src/lib.rs`) and authority host
> (`frontide/net_authority/src/lib.rs`) so the deterministic schedule matches the diagram.

**NSNM Networking**

* [x] Session config + peer model + window/credit trackers.
* [x] Packet encode/decode (command bundles, authoritative frames, NACKs, snapshots) + checksum schedule.
* [x] OOS event + stats; resync policies (snapshot + fast-forward placeholder).
* [x] Handshake gating hooks (authority readiness) integrated into example apps.
* [x] Automatic late-join recovery (snapshot replay) on handshake completion.
* [x] Local submission guard via `ClientRuntime::submit_local_cmds` (input lead enforcement) surfaced to UI/input systems.
* [x] Sequence IDs, dedupe ring, per-peer command caps, and documented `PeerDropPolicy`.
* [x] Example: 3-peer loopback harness covering late join + spectator.
* [x] Chaos test harness: inject ≤10 % UDP loss/dup/reorder; verify resync & telemetry.
* [x] Integration test: late peer resync without “remote command arrived too early” spam.

> `frontide/net_authority/src/lib.rs` and `frontide/net_server/src/lib.rs` provide the full session model
> (`AuthoritySessionConfig`, `AuthorityConfig`) plus the `FrameQueue`/`WindowTracker` combo from
> `frontide/net_core` that enforces per-peer credit limits and sequence IDs. `frontide/net_proto`
> defines and tests every packet (`CommandBundlePacket`, `AuthFramePacket`, `NackRequestPacket`,
> `SnapshotPacket`, `DesyncPacket`) with checksum helpers, while `ClientRuntime` in
> `frontide/net_runtime/src/lib.rs` produces OOS/desync stats (`poll_desyncs`) and exposes snapshot
> resync flows via `poll_snapshots`. The Bevy-facing plugin in `frontide/net_client/src/lib.rs`
> wires handshake gating (`NetReadyState`) into the tower-defense example, enforces input-lead
> submission through `submit_local_cmds`, and records world hashes for diagnostics.
> `frontide/net_server/src/runtime.rs` streams snapshots through `SnapshotProducer`, enabling late-join
> recovery that tower-defense consumes via `NetSnapshotReady`. The peer drop policy lives in `docs/NETWORKING.md`
> documents how grace ticks and operator decisions remove lagging peers, while `frontide/net_tools`
> ships both a multi-client loopback CLI and the deterministic chaos harness
> (`frontide/net_tools/src/chaos.rs`) whose `late_join_client_catches_up_with_snapshot` scenario
> covers late-join resync without "too early" spam. Chaos runs accept loss/jitter/reorder settings
> and emit metrics to prove resync plus telemetry under ≤10 % loss.

**Snapshot**

* [x] Stable component registry + type IDs.
* [x] Serializer/deserializer; CRC + zstd (optional); component versions + field metadata.
* [x] Save/load API + diff engine + `upgrade_snapshot_in_place` schema bumps.
* [x] Example: midgame save & resume.

> `frontide_snapshot` already exposed the registry and component metadata; it now adds
> `save_snapshot_to_file` / `load_snapshot_from_file` helpers that wrap `take_snapshot` with a
> deterministic archive format (magic `FSNP`, v1) and optional zstd compression. Archives capture
> the snapshot metadata (tick, map CRC, seed, component CRC) plus payload lengths, and the loading
> path accepts an `upgrade_snapshot_in_place`-style hook so future schema bumps can mutate bytes
> before `load_snapshot` executes. Round-trip tests cover both raw/zstd variants and verify that the
> upgrade hook fires. The new `tower_defense` binary (`cargo run -p frontide_examples_tower_defense --bin snapshot`)
> exercises these APIs by running an offline headless sim, saving a mid-wave snapshot, and resuming
> from disk with optional continued ticks/output saves so QA can script “midgame save & resume”
> flows without spinning up the full authority.

**Replay Tools**

* [x] CLI subcommands: `info`, `timeline`, `slice`, `diff`, `verify`, `bisect`.
* [x] Divergence finder using tick hashes + `replay_to_tick` helper.
* [x] Snapshot-assisted component delta dump.

> `frontide-replay` (the CLI in `frontide/replay_tools`) now exposes deterministic inspection helpers:
> `info`, `timeline`, `slice`, and `diff` wrap the existing scaffolding while the new `verify` command
> compares two replays and optionally loads saved snapshots via `frontide_snapshot::read_snapshot_bytes`
> to dump component-level deltas. `replay_to_tick` hashes commands up to a chosen tick so tooling can
> reason about state transitions, and `bisect` drives a binary search by shelling out to a runner
> command (`--runner ./det_run.sh --runner-arg ...`), passing `--from`, `--to`, and `--output` so the
> script can emit a fresh replay slice for comparison. The shared `bisect_replay` helper performs the
> binary search and reports the earliest mismatching tick plus diff metadata.

**Inspector**

* [x] Command protocol + channels registry.
* [x] Stats/grids/unit channels; deterministic CPU rasters + optional PNG.
* [x] Writer to `runs/…`; metadata index.

> `frontide_inspector` now exposes explicit channel registrations:
> `register_stats_channel(world, "stats", 60)` records entity/archetype counts, `register_grid_channel`
> accepts a closure producing a CPU raster that the crate writes as a deterministic grayscale PNG,
> and `register_unit_channel` returns a handle that can be used to toggle which `SimId` should be
> dumped into JSON. Captures write to `runs/<timestamp>/tick_{T}/channel_{name}.{json|png}` with
> histories tracked in `InspectorRegistry`. Channels may still be triggered manually via
> `inspector_capture_now`, but the plugin now runs on `FixedCoreSet::InspectorCapture` so cadence
> intervals execute automatically without non-deterministic inputs.

**Golden & Docs**

* [x] Add golden suites (`snapshot_reload`, `nsnm_checksum`, `replay_diff`).
* [ ] Author docs + perf report; include example outputs.
* [ ] Publish new guides: `determinism/HASHING.md`, `determinism/SNAPSHOT_COMPATIBILITY.md`, `devtools/INSPECTOR_CHANNELS.md`.

> `frontide/examples/goldens/tests/f12.rs` now exercises the F12-specific goldens:
> `golden_snapshot_reload` advances a minimal deterministic sim, saves a snapshot, reloads it,
> advances more ticks, and verifies the resulting `Counter` component hash
> (`e6b9a366…` → `933475ed…`). `golden_nsnm_checksum` uses the chaos harness to stand up three
> NSNM clients with snapshot/state-hash intervals and asserts that each client reported at least one
> hash during the run. `golden_replay_diff_detects_tick` generates baseline/mutated replays and runs
> both `verify_replays` and `bisect_replay` to ensure the tooling reports the first divergence tick.
* [ ] Cross-OS CI job (Linux/macOS/Windows; x86_64 + arm64) running golden replays.

---

## Suggested MR Sequence

1. **MR#F12-1** — Crates + schedule wiring + `SimClock` + replay hash API + docs skeleton.
2. **MR#F12-2** — Snapshot core (versions, save/load/diff, upgrade hook) + golden `snapshot_reload`.
3. **MR#F12-3** — NSNM networking (window, checksum, OOS) + late-join/spectator harness + chaos test scaffolding.
4. **MR#F12-4** — Replay tools CLI (timeline/slice/diff/verify/bisect) + `replay_to_tick` helpers + divergence tests.
5. **MR#F12-5** — Inspector channels (stats/grids/unit CPU rasters) + run artifacts + docs.
6. **MR#F12-6** — Cross-OS golden runners, perf pass, `det_audit` lint wiring, acceptance alignment.
