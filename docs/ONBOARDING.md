# FRONTIDE Onboarding Guide

This document gives new contributors enough context to start working in the
repo within an hour. It cites canonical sources for deeper reading when needed.

---

## 1. Repository Overview
- `frontide/` – multi-crate workspace (`core`, `state`, `stats`, `status`, `render`,
  `net_*`, etc.). Each crate has its own `README` or roadmap context.
- `docs/` – canonical specs (start with `ENGINE_ROADMAP.md`, `F10/F11/F12_*Layer.md`,
  and `FRONTIDE_RENDER_LAYER.md`). **Always read the relevant roadmap before touching a subsystem.**
- `frontide/examples/` – thin demos such as `tower_defense`, `goldens`, `minimal`.
  Examples consume public APIs and double as regression tests.

## 2. Deterministic Simulation Pipeline
1. `FixedSimSchedule` (20 Hz, see `frontide/core/src/time.rs`). Ordering enforced via
   `FixedCoreSet` – never mutate sim state in Bevy `Update`.
2. `frontide_state` (FSM), `frontide_status`, `frontide_stats` run before movement/combat.
3. F11 crates (`spatial`, `terrain`, `collision`) maintain environment/runtime modifiers.
4. F12 hooks (`net_runtime`, `snapshot`, `sim_bridge`) capture authoritative inputs /
   snapshots without breaking determinism.
5. Render layer (`frontide_render`) runs in its own `RenderSchedule` and reads from
   snapshot rings; it never feeds back into the sim.

Helpful reference: `docs/F10_LifecycleLayer.md`, `docs/F11_EnvironmentLayer.md`, `docs/F12_OperabilityLayer.md`.

## 3. Client-Server Lockstep (NSNM v1)
- Authority: run `frontide/examples/tower_defense/src/server.rs`.
  * `FrontideAuthorityApp` wraps the sim, captures snapshots, and streams
    authoritative frames via `frontide_net_server`.
- Client: `frontide_net_client` + `frontide_net_runtime` ingest snapshots and drive
  `frontide_render`. State hashes (`WorldHash`) are piggybacked on command bundles,
  and the render layer keeps a rolling hash buffer (`StateHashBuffer`).
- Snapshot capture path: `frontide_snapshot::take_snapshot` →
  hashed world bytes buffered via `StateHashBuffer` →
  reported through `report_state_hashes` → `ClientRuntime::record_world_hash()`.
  Server side sources the same payload via `SnapshotProducer` (`WorldSnapshotProducer`
  or cached variants). Use `frontide/sim_bridge/src/snapshot.rs` for generic Bevy worlds.
- Midgame save/resume: `cargo run -p frontide_examples_tower_defense --bin snapshot -- save td.snap`
  captures an offline snapshot; `resume <path> <extra_ticks> [output]` loads and advances it.
- Dev-only inspector channels (stats/grid/unit) can be registered via `frontide_inspector`; captures
  are written to `runs/<timestamp>/tick_<T>/channel_<name>.*` so QA can browse JSON metadata and PNG rasters.

## 4. Key Commands
```bash
cargo fmt
cargo clippy
cargo test -p frontide_examples_tower_defense
cargo test -p frontide_render
just td-server      # see justfile for example commands
frontide-replay info path/to/game.rep
frontide-replay verify a.rep b.rep --snapshot-a a.snap --snapshot-b b.snap
frontide-replay bisect game.rep --runner ./det_run.sh --from 0 --to 2000
```

## 5. Adding Code
- Read applicable roadmap section + crate README.
- Prefer small, atomic PRs mapped to roadmap checkboxes.
- New components that must survive snapshots implement `SnapshotComponent` and
  register via `register_snapshot_component`.
- When touching networking, update both `frontide_net_runtime` (client) and
  `frontide_net_server` (authority). All deterministic data crossing the network
  must be serialized via the canonical codecs in `frontide_net_proto`.

## 6. Debug / Telemetry
- `RenderDebugSettings::log_metrics` (F-key toggles in tower-defense) logs buffer stats.
- `frontide_net_tools` provides loopback harnesses and chaos tests.
- `docs/F12_OperabilityLayer.md` summarizes networking/snapshot tooling.

## 7. Useful Files
- `docs/FRONTIDE_RENDER_LAYER.md`
- `docs/F10_LifecycleLayer.md`, `docs/F11_EnvironmentLayer.md`, `docs/F12_OperabilityLayer.md`
- `frontide/render/README.md`
- `frontide/net_client/src/lib.rs` (client integration)
- `frontide/net_runtime/src/lib.rs` (lockstep runtime)
- `frontide/examples/tower_defense/src/systems/render.rs` (render + hash pipeline)

Welcome aboard! Start by reading the relevant roadmap and running the example;
then pick a remaining checkbox and follow the deterministic workflow.*** End Patch
