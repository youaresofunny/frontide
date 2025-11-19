# ENGINE_IMPLEMENTATION_CHECKLIST.md

> Step-by-step, commit-sized tasks to implement **FRONTIDE Core** (framework). Each task has: **Goal**, **Actions**, **Files/Crates**, **Acceptance Criteria (AC)**. Follow order unless marked (parallel).

---

## 0. Repo & Tooling Bootstrap (Day 0)

**Goal:** Workspace skeleton + CI runners + basic test green.

**Actions**

* Init cargo workspace: `frontide/` engine crates plus `frontide/examples/` scaffolds with empty libs.
* Pin toolchain: `rust-toolchain.toml` (stable, exact version).
* Add `justfile` (or `make`) with common commands: `build`, `test`, `fmt`, `clippy`, `ci`.
* Set up GitHub Actions (or GitLab CI): matrix (ubuntu-latest, macos-latest, windows-latest).
* Add `third_party/` notice and `LICENSE` (Apache-2.0 or MIT).
* Enable `-D warnings` in CI.

**Files/Crates**

* `Cargo.toml` (workspace)
* `/.github/workflows/ci.yml`
* `/.cargo/config.toml` (incremental=false in CI, RUSTFLAGS)
* `justfile`

**AC**

* CI builds empty crates on 3 OSes; `cargo fmt --check`/`clippy` pass.

---

## 1. F0 — Deterministic Kernel (Week 1)

### 1.1 Sim Time & Schedules

**Goal:** Fixed tick scheduler & sim stage.

**Actions**

* Create `frontide_core::time`: `SimTick(u64)`, `Tps(u32)`, `FixedSimPlugin`, stage labels (`ApplyCommands`, `Economy`, `Tech`, `Grid`, `Pathing`, `Combat`, `FoW`, `Cleanup`, `RecordTelemetry`).
* Guard: no system in `CoreSchedule::Main` may mutate sim state.

**Files**

* `frontide/core/src/time.rs`
* `frontide/examples/minimal/src/main.rs` (spins empty sim)

**AC**

* Unit test: 10k ticks advance with exact count; wall-clock independent.

### 1.2 Fixed-Point Math Facade

**Goal:** Deterministic numerics.

**Actions**

* Implement `SimNum(Q16_16)` + `SimVec2`, clamps, conversions.
* Feature gate `sim_fp=float|fixed` (default: fixed) but **all sim code** uses `SimNum`.

**Files**

* `frontide/core/src/num.rs`

**AC**

* Property tests: addition/mul saturate within bounds; no panic on div by zero (returns 0 or clamped).

### 1.3 RNG Substreams

**Goal:** Seeded deterministic randomness.

**Actions**

* xorshift128+ implementation; streams: `Map`, `Combat`, `Neutral`, `FX`, `Ability`.
* API: `rng::with_stream(StreamId, |r| {...})`.

**Files**

* `frontide/core/src/rng.rs`

**AC**

* Same seed + call order ⇒ same sequence across OS; stream isolation tests.

### 1.4 Stable IDs & Snapshot Hash

**Goal:** Deterministic ordering & verification.

**Actions**

* `SimId(u64)` allocator; attach to sim entities.
* Snapshot: canonical serialization of select components → blake3 hash.

**Files**

* `frontide/core/src/ids.rs`
* `frontide/replay/src/snapshot.rs`

**AC**

* Two runs produce identical snapshot hashes after 1k ticks.

---

## 2. F1 — Commands & Orders (Week 2)

### 2.1 Command Schema & Input Buffer

**Goal:** Lockstep input path.

**Actions**

* Define `Command { tick, player, action, params }` + serde (bincode).
* Ring buffer keyed by tick; validate `tick >= now + input_buffer`.

**Files**

* `frontide/orders/src/command.rs`

**AC**

* Fuzz: random commands in/out round-trip serialize → exact equality.

### 2.2 Order Queues & Handlers

**Goal:** Deterministic execution.

**Actions**

* `OrderQueue` component.
* `trait OrderHandler { validate(&OrderCtx)->Result; apply(&mut World, &mut Rng) }`.
* Built-ins: `Move`, `Stop`, `Hold`, `Rally`, `Build` (stub).

**Files**

* `frontide/orders/src/lib.rs`

**AC**

* Replace/cancel behavior deterministic; golden replay with 1000 enqueues identical across OS.

---

## 3. F2 — Map I/O, Bake, Serialization (Week 3)

### 3.1 Binary Format & Loader

**Goal:** Stable, versioned map files.

**Actions**

* `MapHeader { version,u32; seed,u64; w,h }`, CRC32.
* Layers: `Height(u8[])`, `Pass(u8[])`, `Resource(vec)`, `Hazard(vec)`.
* Define canonical example map specs under `frontide/examples` and bake them via the shared generator at startup (optional asset emitted for inspection).

**Files**

* `frontide/io/src/map.rs`

**AC**

* Same seed ⇒ same bytes across OS; CRC verified.

### 3.2 Bake Products

**Goal:** Derived grids.

**Actions**

* Bake to `NavGrid`, `FoWGrid`, `CoverGrid`; cache metadata.
* Example bootstrap inserts baked grids as resources for downstream systems.

**Files**

* `frontide/io/src/bake.rs`

**AC**

* Deterministic bake hashes; regression test fixtures.

---

## 4. F3 — Pathfinding & Movement (Weeks 4–5)

### 4.1 NavGrid & A*

**Goal:** Deterministic paths.

**Actions**

* A* with stable neighbor ordering; footprints (S/M/L); corner-cut rules.
* Path cache with deterministic LRU.

**Files**

* `frontide/path/src/navgrid.rs`
* `frontide/path/src/astar.rs`

**AC**

* Unit test: start/end produce identical node lists; cache evictions stable.

### 4.2 Local Avoidance & Formations

**Goal:** Non-oscillatory movement.

**Actions**

* Priority lanes; no random jitter; slot-based formation from (group_id, index).

**Files**

* `frontide/path/src/avoid.rs`

**AC**

* 200 agents through choke without oscillation; tick budget ≤ target.

---

## 5. F4 — Projectiles & Combat Primitives (Weeks 6–7)

### 5.1 Projectile System

**Goal:** Rays, ballistic, beams.

**Actions**

* `ProjectileKind::{Ray,Ballistic{speed,arc},Beam}`; fixed-tick update.
* Stable hit resolution order (by `SimId`).

**Files**

* `frontide/combat/src/projectile.rs`

**AC**

* 1k projectile stress under budget; replays exact.

### 5.2 Damage & Status Hooks

**Goal:** Neutral pipeline.

**Actions**

* `DamageEvent{amount,type,source,target}`; status components with tick durations.

**Files**

* `frontide/combat/src/damage.rs`, `status.rs`

**AC**

* Armor/weapon table unit tests; exact totals in golden micro fights.

---

## 6. F5 — Fog of War & Sensors (Weeks 8–9)

### 6.1 FoW Grids

**Goal:** Visibility & memory.

**Actions**

* Per-player bitsets; incremental updates; memory shadow entities.

**Files**

* `frontide/fow/src/lib.rs`

**AC**

* Snapshot image hashes equal across OS.

### 6.2 Elevation Modifiers

**Goal:** LOS with relief.

**Actions**

* Height penalties, ramps/cliffs tagging.

**Files**

* `frontide/fow/src/lib.rs`

**AC**

* Uphill/downhill tests pass; perf within budget.

---

## 7. F6 — Influence Grids & Emitters (Week 10)

### 7.1 Influence Grid Core

**Goal:** Generic spatial layers.

**Actions**

* `InfluenceGrid { combine: Sum|Max|… }`, storage, sampling APIs.

**Files**

* `frontide/influence/src/lib.rs`

**AC**

* Raster hash stable; property tests (monotonic decay, clamped combine).

### 7.2 Emitters & Layer Ops

**Goal:** Spatial sources.

**Actions**

* `Emitter { layer, shape, falloff, strength, duration }`
* Optional ops: `DiffusionOp`, `ExponentialDecay`.

**Files**

* `frontide/influence/src/lib.rs`

**AC**

* Golden replay spawns/decays match hashes.

---

## 8. F7 — Tech Graphs & Research (Week 11)

**Actions**

* [x] Loader (RON/YAML→hashed), cycle detect; `ResearchQueue` with reservation; effects = tags only (`frontide/tech`).

**Files**

* `frontide/tech/src/lib.rs`

**AC**

* DAG validated; rollback via replay exact.

---

## 9. F8 — UI Kit, Input & Telemetry (Week 12)

**Actions**

* Widgets: resources, selection, production queue, ability bar, minimap (FoW overlay), alerts feed.
* Input bindings (LMB select, RMB command, Ctrl groups, Shift queue).
* Telemetry taps (per-stage spans, tick time, entity counts, path metrics) → CSV/trace.
* Follow the detailed plan in [`docs/UI_KIT_ROADMAP.md`](UI_KIT_ROADMAP.md) for parallel streams, UX validation gates, and architectural contracts (`UiMirror`, `HudWidgetPlugin`, `UiCommandBus`).

**Files**

* `frontide/ui/src/{lib.rs,hud.rs,minimap.rs,alerts.rs,bindings.rs,telemetry.rs}`
* `frontide/examples/tower_defense/src/main.rs`

**AC**

* Example scene interacts only via Commands; UI < 2ms/tick.

---

## 10. F9 — CI, Docs, Golden Replays (Week 13)

**Actions**

* Golden suites:

  * `move_formation`, `path_choke`, `proj_arc`, `fow_ramp`, `orders_cancel`, `grid_raster`.
* Stress: 10k movers, 1k projectiles.
* Visual hash offscreen render (FoW/influence).
* Docs site (mdbook): determinism rules, stage order, plugin cookbook.

**Files**

* `ci/golden/*.rep`, `frontide/docs/`
* `tools/visual_hash/`

**AC**

* All suites green across 3 OS; release tags `frontide_* = 0.1.0`.

---

## Parallel “Always-On” Tasks

* **Perf Budgets:** Add `perf_budget.toml`; assert per-stage ms in telemetry tests.
* **Lint Rules:** Custom clippy lint forbidding `f32/f64` in sim (allow in render/UI).
* **Schema Versioning:** Map & replay schemas bump with deterministic version tests.
* **Dev Tools:** `--det_dump` (per-stage hashes), `--det_compare` (diff two runs).

---

## Definition of Done (Framework v0.1.0)

* [ ] Fixed-tick only; sim in `FixedSim` stages.
* [ ] Deterministic across OS (golden suites pass).
* [ ] Commands are sole input; UI drives commands.
* [ ] Path/FoW/Projectiles/Influence grids under perf budgets.
* [ ] Map/replay schemas versioned with CRC and deterministic upgrade tests.
* [ ] Public APIs documented; examples compile & run.

---

## Quick Start (Developer)

```bash
just bootstrap          # fmt, clippy, test
just run:minimal        # empty sim with HUD scaffold
just golden:update      # regenerate hashes on your machine
just golden:verify      # verify vs repo hashes
```
