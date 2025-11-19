# ENGINE_ROADMAP.md

This document is the canonical backlog for **FRONTIDE Core**. It tracks the deterministic RTS framework milestones
from the kernel through lifecycle layers. See `docs/ENGINE_VISION.md` for the product pillars and collaboration
guardrails that guide every phase below.

## Phase Overview

| Phase | Theme                          | Status      |
| ----- | ------------------------------ | ----------- |
| F0    | Deterministic Kernel           | Complete    |
| F1    | Commands & Orders              | Complete    |
| F2    | Map Format & Bake              | Complete    |
| F3    | Pathfinding & Movement         | Complete    |
| F4    | Projectiles & Combat Primitives| Complete    |
| F5    | Fog of War & Sensors           | Complete    |
| F6    | Influence Grids                | Complete    |
| F7    | Tech Graphs & Research         | Complete    |
| F8    | UI Kit & Telemetry             | Complete    |
| F9    | CI, Docs & Goldens             | Complete    |
| F10   | Lifecycle Layer                | In progress |

## Engine Roadmap (Phases, Deps, Criteria)

> Duration ≈ 11 work weeks. All sim runs in a single `FixedSim` schedule with explicit stage ordering.

### F0 — Deterministic Kernel (1w)

**Goals:** Fixed tick; fixed-point math; RNG substreams; IDs; replay harness.

* **Deliverables**

  * `frontide_core::time` (`SimTick`, fixed-TPS scheduler, `FixedSim` stage).
  * `frontide_core::num` (`SimNum` Q16.16 vectors, clamps).
  * `frontide_core::rng` (xorshift128+ substreams: `map/combat/neutral/fx/ability`).
  * `frontide_core::ids` (`SimId` allocator; sort helpers).
  * `frontide_replay` (record/apply command streams; stage hashes).

* **Completion criteria**

  * Same replay ⇒ identical world hashes on Linux/Mac/Win over 30 minutes.
  * Sim code isolated to `FixedSim`; no wall-clock usage.

---

### F1 — Commands & Orders (1w)

**Goals:** Lockstep-safe input API; deterministic order queues.

* **APIs**

  * `Command { tick, player, action, params }`
  * `OrderHandler` trait (`validate`, `apply`); `OrderQueue` component.

* **Completion criteria**

  * Fuzzed ingestion; cancel/replace deterministic; replay round-trip exact.

---

### F2 — Map Format, Bake, Serialization (1w)

**Goals:** Versioned binary map format; deterministic generator hooks; bake outputs.

* **Deliverables**

  * `MapHeader { version, seed, size }` + layers (`Height`, `Pass`, `Resource`, `Hazard`).
  * Bake to `NavGrid`, `FoWGrid`, `CoverGrid`.
  * CRC + endianness-stable serialization.

* **Completion criteria**

  * Same seed ⇒ byte-equal maps and bakes across OS.

---

### F3 — Pathfinding & Movement (2w)

**Goals:** Deterministic A*; local avoidance; path cache.

* **APIs**

  * `Mover { footprint, speed, turn_rate }`
  * `PathRequest` → `Path(Vec<Tile>)`, stable tie-break.
  * Portal shortcuts; deterministic cache eviction.

* **Completion criteria**

  * 200 agents traverse choke w/o oscillation; node lists match across runs; perf ≤ budget.

---

### F4 — Projectiles & Combat Primitives (2w)

**Goals:** Projectile kinds; damage pipeline; deterministic events.

* **APIs**

  * `WeaponSpec { cadence, range, projectile, damage_model }`
  * `ProjectileKind::{Ray,Ballistic{speed,arc},Beam}`
  * `DamageEvent { amount, type, source, target }` + hooks.

* **Completion criteria**

  * 1k projectile stress stable; micro golden replays pass.

---

### F5 — Fog of War & Sensors (2w)

**Goals:** Per-player FoW grids, memory layer, elevation modifiers.

* **APIs**

  * `Sensor { radius, cone, elevation_bonus }`
  * `FoWGrid` bitsets; incremental updater; memory shadows; ramp/cliff rules.

> Status: the new `frontide_fow` crate ships per-player visibility bitsets, sensor
> components with memory retention, and deterministic updates wired into the
> fixed schedule. Elevation heuristics remain simple weight thresholds for now.

* **Completion criteria**

  * Snapshot hashes invariant in replays; LOS unit tests (uphill/downhill/cliff) pass.

---

### F6 — Influence Grids & Emitters (1w)

**Goals:** Generic spatial layers; emitters; optional diffusion/decay ops.

* **APIs**

  * `InfluenceGrid { combine: Sum|Max|… }`
  * `Emitter { layer, shape, falloff, strength, duration }`
  * Layer ops (optional): `DiffusionOp`, `ExponentialDecay`.

* **Completion criteria**

  * Rasterization hashes stable; property tests (non-negative, clamp, monotonic decay) pass.

---

### F7 — Tech Graphs & Research Queues (1w)

**Goals:** Neutral DAG; tags-only effects.

* **APIs**

  * `TechGraph` loader (RON/YAML → hashed); `ResearchQueue`.
  * Effects = tags only; consumers live in plugins.

* **Completion criteria**

  * DAG validated; rollback via replay exact; schema versioned.

---

### F8 — UI Kit, Input Bindings & Telemetry (1w)

**Goals:** Reusable HUD widgets; minimap; telemetry taps.

* **Deliverables**

  * Widgets: resources, selection card, prod queue, ability bar, minimap (FoW-aware), alerts.
  * Input bindings: RTS canon (LMB select, RMB command, groups, queue with Shift).
  * `frontide_telemetry` (stage spans, tick time, entity counts, path metrics; CSV/trace).

* **Completion criteria**

  * Example scene drives UI via commands; UI perf < 2ms/tick.

---

### F9 — CI, Docs, Golden Replays (1w)

**Goals:** Release 0.1.0 core.

* **Deliverables**

  * CI matrix (3 OS), golden suites (`move_formation`, `path_choke`, `proj_arc`, `fow_ramp`, `orders_cancel`, `grid_raster`).
  * Docs: determinism rules, stage order, plugin cookbook.

* **Completion criteria**

  * All suites green; crates tagged `frontide_* = 0.1.0`.

---

### F10 — Lifecycle Layer (1w)

**Goals:** Deterministic lifecycle layer (state machines, status effects, stat projections) feeding downstream systems.

* **Deliverables**

  * Crates: `frontide_state`, `frontide_status`, `frontide_stats`.
  * Fixed schedule stages (`StateMachine`, `StatusEffects`, `Stats`) with explicit ordering.
  * Lifecycle docs + schemas (`/docs/F10_LifecycleLayer.md`).

> Status: scaffolding complete—crates and schedule hooks landed; follow-up work implements guards, modifiers, and status logic per `/docs/F10_LifecycleLayer.md`.

* **Completion criteria**

  * FSM transitions deterministic with guard registry + callbacks.
  * Status effects stack/expire identically across OS and bridge into modifiers.
  * Final stats drive downstream systems; replay hashes include lifecycle projections.

---

## Engine Implementation Checklist (Step-by-Step)

**Bootstrapping**

* [x] Create repo workspace; scaffold crates: `core`, `io`, `orders`, `path`, `combat`, `fow`, `grid`, `tech`, `ui`, `telemetry`, `replay`, `examples`. (Workspace members declared in `Cargo.toml`; crates live under `frontide/*`.)
* [x] Pin toolchain; enable CI matrix; baseline “hello tick” test. (`rust-toolchain.toml` pins nightly; `.github/workflows/ci.yml` runs fmt/clippy/tests/goldens on Linux/Mac/Win.)

**F0—Kernel**

* [x] Implement `SimNum` Q16.16 + vector ops; forbid direct floats in sim.
* [x] Fixed tick scheduler; `FixedSim` stage + explicit stage labels.
* [x] RNG substreams + helpers; `SimId` allocator.
* [x] Snapshot hash utility; replay recorder/runner.

**F1—Orders**

* [x] `Command` schema + serde; ingest → `tick+N`.
* [x] `OrderQueue`, `OrderHandler` trait; cancel/replace; validators.

**F2—Map**

* [x] Binary format + CRC; loaders for layers; bake pipeline.
* [x] Tiny deterministic generator (Voronoi + constraints); two seeds for tests.

**F3—Path**

* [x] NavGrid; A* (stable neighbor order); footprint classes; path cache.
* [x] Deterministic local avoidance; formation slots.

**F4—Combat**

* [x] Projectile systems; damage pipeline; status hooks (duration in ticks).
* [x] Unit tests: armor/weapon tables; projectile intersections.

**F5—FoW**

* [x] Bitset grids; incremental updates; memory shadow entities.
* [x] Elevation modifiers; ramp/cliff tagging; tests.

**F6—Influence Grids**

* [x] Grid storage; emitter rasterization; combine/ops; decay/diffusion optional.
* [x] Perf caps (tiles touched per tick); hashes.

**F7—Tech**

* [x] Graph parser; cycle detection; queues; reservation; hash for replay.
* [x] Tag application API only (no rules).

**F8—UI/Telemetry**

* [x] HUD widgets; minimap (FoW overlay, pings); alerts bus.
* [x] Input bindings surfaced via shared command bindings.
* [x] CSV/trace exporters for telemetry taps.

**F9—CI & Docs**

* [x] Golden replays across OS; stress sims; visual hash (FoW/influence) offscreen render.
* [x] Docs site; examples runner.

> The `frontide_examples_goldens` CLI now drives every deterministic snapshot (FoW,
> influence, terrain, tech, collision, combat), generates FoW/influence visual
> hashes, exercises the path/influence stress sims, and forwards to the
> Tidebound replay goldens. `frontide_examples_runner` lists and launches the
> framework demos, while `docs/book.toml` enables an mdBook build for the docs
> tree.

**F10—Lifecycle Layer**

* [x] Scaffold crates + schedule stages for lifecycle systems.
* [x] FSM guard registry + deterministic executor.
* [x] Status stacking/periodic hooks bridging to stat modifiers.
* [x] Stat recompute dirty bit + perf benches.
* [x] Movement/combat integration + replay hashes + goldens.

---

### Networking — NSNM v1

See `docs/NETWORKING.md` for the full epic and acceptance criteria. High-level milestones:

* [x] Net Protocol & Handshake (`frontide_net_proto` scaffolding, HELLO/WELCOME, packet tests).
* [x] Window / Credit core (`frontide_net_core`, rings, watermarks, property tests).
* [x] Authoritative frame builder + server runtime (`frontide_net_server`).
* [x] Client runtime + sim bridge (`frontide_net_runtime`, `frontide_sim_bridge`).
* [x] NACK repair & redundancy.
* [x] Rolling state hash + desync flow.
* [x] Snapshots, late join, reconnect (Authority runtime streams chunked snapshots per session; chaos harness tests `late_join_client_catches_up_with_snapshot` cover late activation + resync).
* [x] Fog-secure mode (Authority runtime now enforces per-session fog filters and snapshot redaction when `FogPolicy::FogSecure` is requested).
* [x] Tooling & telemetry (`frontide_net_tools` Prometheus export + PCAP capture).
* [x] Feature flag default-on (NSNM is the only supported stack; old codepaths and kill-switch flags have been deleted).

> Implementation anchors: `frontide/net_proto/src/lib.rs` encodes/decodes HELLO/WELCOME/ACK/NACK and carries CRCs; `frontide/net_core/src/lib.rs` owns the `WindowTracker` + credit accounting; `frontide/net_server/src/runtime.rs` seals authoritative frames, runs resend/NACK repair, snapshots, and fog filtering; `frontide/net_runtime/src/lib.rs` bundles redundant frames, reports hashes, and requests resends while `frontide/net_tools` exercises the chaos/metrics paths.

These tasks land behind `net.mode` feature flag, progress tracked against the epic DoD (20 Hz stability, replay parity, cross-platform determinism).

---

## Determinism & Testing Matrix

| Suite              | Scope                      | Pass                     |
| ------------------ | -------------------------- | ------------------------ |
| `golden_basic_10`  | Short mirrors              | Hash equal               |
| `econ_free`        | Reservation/queues (dummy) | Invariants               |
| `path_stress`      | 200 agents choke           | No oscillation; ≤ budget |
| `proj_arc`         | Ballistic rays/beams       | Hit frames exact         |
| `fow_ramp`         | Elevation LOS              | Snapshot hash            |
| `grid_raster`      | Emitters + decay           | Grid hash                |
| `replay_roundtrip` | Save/load                  | Byte-identical           |

---

## Risks & Mitigations

* **FP divergence** → fixed-point facade; CI on 3 OS.
* **Perf cliffs (FoW/path/grid)** → incremental updates, caches, region dirty flags, perf caps.
* **API creep** → RFCs; `frontide_examples` compile gates.
* **Replay rot** → versioned schemas; deterministic upgrade tools.

---

## Definition of Ready (Engine v0.1.0)

* [x] Fixed-tick only; sim code isolated. (`FixedSimSchedule` guard + `flag_main_schedule_violation` in `frontide/core/src/time.rs` enforce this.)
* [x] Commands = only input path; UI uses commands. (`frontide_ui` routes through `UiCommandBus`; Tidebound client enqueues via command bus.)
* [x] Replays byte-identical across OS. (`frontide_examples_goldens` replay hashes exercised in CI matrix.)
* [x] Path/FoW/Projectiles/Grids deterministic under budgets. (Golden suites `path_stress`, `fow_ramp`, `proj_arc`, `grid_raster` run in CI.)
* [x] Map & replay schemas versioned + CRC. (`frontide/io/src/map.rs` encodes version + CRC; replay schema versions tracked in `frontide/replay`.)
* [ ] Public APIs documented; golden suites ≥ 50 tests green.
