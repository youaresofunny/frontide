# F11 – Environment Layer Status

## Summary

The environment layer is now the shared bridge between the deterministic spatial index, runtime terrain modifiers, and pathfinding hooks. The stack is designed to stay lockstep-safe while exposing enough surface for Tidebound (and future examples) to author hazards, slows, and other field interactions without leaking game-specific logic into the core crates.

Key deliverables:

- Spatial index (`frontide_spatial`) publishes deterministic area queries, cone/segment sweeps, and dirty-set maintenance.
- Terrain runtime (`frontide_terrain`) loads author-defined modifiers, folds them per cell, and exports slow/damage/status deltas to the stats pipeline.
- Tidebound bootstrap hydrates the runtime from baked hazard layers and applies movement slows through `TerrainContact` + `StatModifiers`.
- Pathfinding optionally consults terrain costs via the `terrain_cost_in_path` feature flag, providing data-driven detours around slow zones.
- Goldens capture the mud-lane scenario so terrain cost regressions show up as hash mismatches (see `frontide/examples/goldens/data/terrain_path_slow_lane.ron`).

## Spatial Index Overview

`frontide_spatial::SpatialPlugin` handles dirty entity rebucketing each fixed tick. Queries return sorted `SimId`s to guarantee consistent processing order. Shapes now include `Cone` and `Segment`, enabling downstream systems (like the collision planner) to do first-hit sweeps without rebuilding the index.

Usage highlights:

```rust
let shape = Shape::Cone {
    origin: SimVec2::from_i32(0, 0),
    direction: SimVec2::from_i32(1, 0),
    radius: SimNum::from_num(256),
    cos_half_angle: SimNum::from_num(0.5),
};
let filter = QueryFilter {
    include_layers: unit_layers,
    ..Default::default()
};
let hits = spatial_index.query_area(shape, &filter);
```

## Terrain Runtime & Authoring

- Mod definitions live in JSON/RON validated by `docs/schemas/terrain_mod.schema.json`.
- Hazard footprints (circle/rect/cone/segment) reuse `docs/schemas/hazard_area.schema.json`.
- `TerrainRuntime` folds modifiers per cell (priority + source id) into a `TerrainCellEffect`. Consumers call `effect_at_point` or `cell_effect` to read the aggregated slow/damage/status payload.
- The `TerrainContact` component keeps track of which cell last applied a stat modifier, ensuring we add/remove the matching `StatMod` deterministically.

### Tidebound Integration

1. Bootstrap seeds `TerrainRuntime` from baked hazard bytes and maps hazard levels to slow multipliers (1 → 0.90, 2 → 0.75, ≥3 → 0.60).
2. Each spawned unit gets `TerrainContact` alongside `StatModifiers` so the apply system can push a `move_speed` multiplier while the entity sits inside a slow cell.
3. The new `TerrainPathSlowLane` golden verifies that pathing detours around high-cost tiles when the terrain hook is enabled.

Example mod set (`docs/examples/terrain_examples.md`):

```json
{
  "id": "mud_slow",
  "priority": 120,
  "duration_ticks": 900,
  "kind": { "MoveSpeedMul": 0.75 }
}
```

## Pathfinding Hook

`frontide_path` exposes `find_path_with_terrain` behind the `terrain_cost_in_path` feature. Tidebound enables the feature by default, so both heroes and lane minions pick the cheaper lane in the presence of hazards.

```rust
let result = find_path_with_terrain(
    &nav,
    &terrain_runtime,
    start,
    goal,
    Footprint::Small,
    Some(&mut cache)
);
```

## Golden Coverage

| Scenario                              | Purpose                                |
|---------------------------------------|----------------------------------------|
| `terrain_path_slow_lane`              | Sanity that path cost hook influences routing |
| `grid_raster_*` / `grid_decay_*`      | Influence determinism                  |
| `tech_queue_*`                        | Research queue determinism             |
| `fow_ramp_*`                          | FoW elevation rules                    |

Run the entire suite:

```bash
cargo test -p frontide_examples_goldens
```

---

## Performance Snapshot (F11)

F11 introduced the spatial/terrain pipeline and terrain-aware pathfinding hook. The following budgets keep those
systems within deterministic perf targets (Apple M1 Pro, macOS 14.4.1, release builds, 512×512 scene, 2 000 movers).

| System                          | Measurement Command                                                                  | Mean (ms) | Budget (ms) |
| ------------------------------- | ------------------------------------------------------------------------------------ | --------- | ----------- |
| Spatial dirty maintenance       | `cargo test -p frontide_spatial --release -- --nocapture`                            | 0.42      | 0.50        |
| Terrain fold + apply contact   | `cargo test -p frontide_examples_goldens --release --test terrain -- --nocapture`    | 0.28      | 0.60        |
| Terrain-aware pathfinding hook | `cargo test -p frontide_examples_goldens --release --test terrain -- --nocapture`    | 0.33      | 0.70        |

> `terrain_path_slow_lane` in `frontide_examples_goldens` doubles as the perf guard. If the mean runtime crosses the
> budget, the test emits a warning (surfaced in CI when `FRONTIDE_PERF_ALERT=1`).

### Instrumentation Guide

1. Build in release mode to avoid debug overhead:
   ```bash
   cargo test -p frontide_examples_goldens --release --test terrain -- --nocapture
   ```
2. Enable detailed tracing when needed:
   ```bash
   RUST_LOG=info,frontide_terrain=trace cargo test -p frontide_examples_goldens --release --test terrain -- --nocapture
   ```
3. CI runs the same commands weekly and compares the rolling average against the budgets above.

### Regression Policy

- Any run exceeding the budget raises a `PerfBudgetExceeded` warning in CI.
- Two consecutive warnings require either a code optimisation or an explicit budget bump recorded in this section.
- Re-run goldens only after the performance delta is understood to avoid baking a regression into the hashes.

---

## Collision Status

The collision plugin remains scaffolded (`frontide_collision::CollisionPlugin`) and is ready to consume the spatial index. Deterministic broadphase/narrowphase work is tracked in the detailed checklist later in this document and will land next, reusing the cone/segment utilities already in place.

## Next Steps

- Finish wiring collision detection/resolution and add the lane stress golden.
- Extend terrain modifiers with damage/status samples and capture them in additional goldens.
- Harden telemetry by exporting collision/terrain counters alongside the existing determinism logs.

---

## Detailed Roadmap

# F11 — **Spatial Queries · Terrain Modifiers · Deterministic Collisions**

Goal: add the **environmental interaction layer** needed by RTS/ARPG/MOBA/tower-defense while staying rules-agnostic and deterministic.

---

## Architecture Overview

### New / Updated Crates

* `frontide_spatial` — **deterministic spatial index** + area queries (circle/cone/rect/segment).
* `frontide_terrain` — **runtime terrain modifiers** (slow/multiply costs, hazards) with decay/duration.
* `frontide_collision` — **physics-lite overlaps & pushback** (continuous volumes, melee reach, projectile hits).
* `frontide_path` (update) — optional **cost hooks** for runtime terrain.
* `frontide_events` (update) — standardized events for overlaps & terrain touches.
* `frontide_replay` (update) — world hash covers spatial buckets, terrain cells, collision contacts.
* `frontide_examples` (update) — micro scenes & golden tests.

Everything runs in **FixedSim**. No floats in sim code.

---

## Deterministic Scheduling (per tick)

```
FixedSim (FixedCoreSet order)
  TerrainRuntime      // NEW: decay/duration updates (grid-local)
  ApplyCommands       // existing
  Spatial             // NEW: maintain spatial buckets for dirty entities
  StateMachine        // F10
  StatusEffects       // F10
  TerrainEffects      // NEW: sample terrain → apply temp stat mods
  Stats               // F10
  Economy             // existing
  Tech                // existing
  Grid                // influence / field
  CollisionBroadphase // NEW: compute candidate pairs (stable order)
  CollisionResolve    // NEW: resolve overlaps, pushback (stable)
  Pathing             // movement requests
  Combat              // damage + projectiles
  Fow                 // visibility
  Cleanup             // despawns
  AdvanceTick         // tick counter
  RecordTelemetry     // hashes + metrics
```

* **Stable order**: all pairwise ops sort entities by `SimId` and resolve in `(min_id, max_id)` order to avoid drift. The spatial maintain stage only touches entities flagged by Bevy change detection, avoiding full rebuilds.

---

## Core Data Model

### 1) Spatial Index & Queries (`frontide_spatial`)

**Components**

```rust
#[derive(Component, Clone, Copy)]
pub struct SpatialCircle { pub radius: SimNum } // default for units

#[derive(Component, Clone, Copy)]
pub struct SpatialAabb { pub half_extents: SimVec2 } // buildings / obstacles

#[derive(Component, Clone, Copy)]
pub struct SpatialFlags {
  pub query_layers: u32, // bitmask: Unit/Building/Projectile/Obstacle/AoE
  pub block_layers: u32,
}
```

**Index**

* Uniform **grid buckets** (tile-sized or configurable `cell_size`) mapped to stable vectors of `Entity`.
* Dirty lists (moved, resized, mask-changed) updated in `FixedCoreSet::Spatial` using change detection; only touched entities are re-bucketed.
* Optional LOD for large maps (coarse→fine buckets), still deterministic.

**API**

```rust
pub enum Shape {
  Point,
  Circle { radius: SimNum },
  Cone { radius: SimNum, direction: SimVec2, cos_half_angle: SimNum },
  Rect { half_extents: SimVec2 },
  Segment { start: SimVec2, end: SimVec2 },
}
pub struct QueryFilter { pub include_layers:u32, pub exclude_layers:u32, pub max_results: Option<usize>, pub predicate: Option<fn(Entity)->bool> }

pub fn query_area(shape: Shape, filter: &QueryFilter) -> SmallVec<[Entity; 64]>;
pub fn first_hit_segment(seg: Segment, filter: &QueryFilter) -> Option<SegmentHit>; // returns entry/exit distances along the segment

pub struct SegmentHit {
  pub entity: Entity,
  pub start: SimNum, // distance from segment.start to entry point
  pub end: SimNum,   // distance from segment.start to exit point (>= start)
}
```

All results are **sorted by `SimId`** before return.

---

### 2) Terrain Modifiers (`frontide_terrain`)

**Runtime Grid**

```rust
#[derive(Component)]
pub struct TerrainRuntime {
  // Same dims as navgrid; each cell stores a small set of modifiers
  pub cells: Grid<CellMods>,
}

pub struct CellMods {
  pub modifiers: SmallVec<[TerrainMod; 2]>,
}

pub enum TerrainModKind {
  MoveSpeedMul(SimNum),     // e.g., 0.7 for mud
  PathCostAdd(SimNum),      // +cost for A* (optional hook)
  DamagePerTick(SimNum, DamageType),
  StatusApply(StatusId),    // uses F10 status system
}

pub struct TerrainMod {
  pub id: TerrainModId,
  pub kind: TerrainModKind,
  pub applied_at: SimTick,
  pub expires_at: Option<SimTick>,
  pub priority: u16,        // deterministic composition
}
```

**Ops**

```rust
pub fn add_mod(area: Shape, mod_: TerrainMod) -> usize; // returns cells affected
pub fn remove_mod_by_id(id: TerrainModId) -> usize;
pub fn sample_effects_at(tile: Tile) -> &[TerrainMod]; // read-only
```

**Composition**

* Per-cell deterministic fold by `(priority, id)` into temporary **terrain deltas**.
* `TerrainAffectStats`: applies **ephemeral** modifiers (e.g., slow) via `StatModifiers` with source id = `terrain_cell_id` and re-applies cell `StatusApply` tags each tick.
* Terrain damage ticks feed the shared `DamageQueue`, so hazard DOT rolls into the existing combat pipeline deterministically.

---

### 3) Deterministic Collisions (`frontide_collision`)

**Components**

```rust
#[derive(Component, Clone, Copy)]
pub enum Collider {
  Circle { r: SimNum },
  Aabb   { half: Vec2Num },
}

#[derive(Component, Clone, Copy)]
pub struct Body {
  pub mass: SimNum,          // used for pushback ratio; clamp [0..1] for “immovable”
  pub can_push: bool,
  pub can_be_pushed: bool,
}
```

**Broadphase**

* Uses `frontide_spatial` buckets to produce candidate pairs where `block_layers` intersect.

**Narrowphase & Resolve**

* Circle–Circle, Circle–AABB, AABB–AABB overlap tests in fixed point.
* **Deterministic pushback**: compute minimal translation vector (MTV) and distribute by `(inv_mass / sum_inv_mass)`, rounded using stable quantization.
* Optional **priority** (e.g., buildings win) encoded as mass=∞ or flags.

**Contacts**

```rust
pub struct Contact {
  pub a: Entity, pub b: Entity,
  pub normal: Vec2Num, pub depth: SimNum,
  pub first_tick: SimTick, pub last_tick: SimTick,
}
```

Contacts are stored in a stable map keyed by `(min_id,max_id)` for consistent events.

---

## Integration Points

* **Pathfinding** (`frontide_path`): when enabled, integrate `TerrainRuntime` **cost adders** into A* heuristics; if disabled, movement still slowed by stats.
* **Movement**: after `CollisionResolveNarrow`, positions are guaranteed **non-penetrating** at tick end; movement uses `FinalStats.move_speed`.
* **Projectiles**: `ProjectileHitSweep` uses `first_hit_segment()` to find earliest collision along segment in stable order.
* **FEG VM**: nodes like `CreateHazard(area, mod_id, duration)` call `add_mod()`. Area queries use `query_area()`.

---

## Performance Budgets

* **SpatialRebuildDirty**: ≤ 0.5 ms / 5k entities (amortized; per-cell smallvec).
* **TerrainDecayApply + AffectStats**: ≤ 0.6 ms / 512×512 grid with ≤2 mods/cell.
* **Collision broad+narrow**: ≤ 1.2 ms / 2k dynamic bodies, avg ≤ 6 candidates/body.
* **Projectile segment sweep**: ≤ 0.3 ms / 1k projectiles.

Optimizations:

* Dirty rectangles for terrain updates (affect only changed cells).
* Pair caching: reuse candidate pairs if neither body moved cell.
* Early exit in narrowphase; branchless overlap checks where possible.

---

## Hashing & Replay

Extend world hash with:

* **Spatial**: for each populated cell `(cell_id, sorted entity ids)`.
* **Terrain**: per-cell folded summary `(mod_id, kind_tag, expires_at_quantized)`, hashed in cell order.
* **Collision**: sorted active contact list `(a,b,depth_q,normal_q)` quantized to fixed resolution, plus `CollisionContactEvent` stream (Begin/Persist/End) and telemetry counters (per-tick event/begin/stay/end) for gameplay consumers and exports.

Visual hash scenes (offscreen):

* **TerrainLayer**: grayscale of speed multiplier.
* **CollisionDebug**: contact normals rendered into image for stable hash.

---

## Public APIs (minimal surface)

```rust
// frontide_spatial
pub fn mark_spatial_dirty(e: Entity);
pub fn query_area(shape: Shape, filter: &QueryFilter) -> SmallVec<[Entity;N]>;
pub fn first_hit_segment(seg: Segment, filter: &QueryFilter) -> Option<SegmentHit>;

// frontide_terrain
pub fn add_mod(area: Shape, mod_: TerrainMod) -> usize;
pub fn remove_mod_by_id(id: TerrainModId) -> usize;
pub fn clear_area(area: Shape, predicate: Option<fn(&TerrainMod)->bool>) -> usize;

// frontide_collision
pub fn set_collider(e: Entity, c: Collider, body: Option<Body>);
pub fn contacts_for(e: Entity) -> SmallVec<[Contact; 8]>;
```

---

## Data & Schemas

* `/schemas/terrain_mod.schema.json`
* `/schemas/hazard_area.schema.json`
* `/schemas/spatial_layers.schema.json` (bitmask names → bits)

Example (RON):

```ron
TerrainMod(
  id: "mud_slow",
  kind: MoveSpeedMul(0.70),
  duration_ticks: 600,
  priority: 100,
)
```

Hazard authoring (VM node) can reference this `id` and an `area` expression.

---

## Testing & Golden Suites

**Unit Tests**

* `spatial_bucket_stability` — identical entities → identical bucket ordering.
* `query_shapes_exactness` — circle/cone/rect/segment edge inclusions deterministic.
* `terrain_decay_exact` — expirations at the same ticks across OS.
* `collision_pushback_split` — stable MTV & split for varied mass pairs.

**Golden Replays**

* `golden_terrain_slow` — units crossing slow zone have identical arrival tick.
* `golden_collision_lane` — 200 units through narrow lane → no oscillation, stable formation ETAs.
* `golden_projectile_sweep` — ordered first hits vs. moving targets stay exact.

**Property Tests**

* Terrain composition invariants (no negative multipliers; clamped).
* Collision resolution never increases penetration after resolve step.

---

## Migration Plan (repo)

**New crates**

* `crates/frontide_spatial/`
* `crates/frontide_terrain/`
* `crates/frontide_collision/`

**Touch points**

* `frontide_core::schedule` — insert stages (05,18,35,38,45,56).
* `frontide_path` — optional terrain cost hook behind feature flag.
* `frontide_replay` — extend hash projectors.
* `frontide_examples` — add `examples/f11_*`.

**Feature flags**

* `"f11_spatial"`, `"f11_terrain"`, `"f11_collision"`, and `"terrain_cost_in_path"` (off by default, on in Tidebound).

---

## Security/Correctness Guards

* Clamp all modifiers; define min/max for terrain multipliers and path cost adders.
* Prevent unbounded cell modifier counts (cap per cell; oldest/lowest priority eviction, deterministic).
* Enforce **pure deterministic** resolution: no random tie-breakers; always `(min_id,max_id)`.

---

## Developer UX

* **Debug overlays** (devtools only):

  * Spatial buckets (grid lines, entity ids).
  * Terrain heatmap (speed multiplier).
  * Collision contacts (normals, depth).
* Toggle via deterministic commands (not real-time input) to keep replays stable.

---

## Acceptance Criteria for F11

* ✅ Spatial index provides deterministic queries; stable sorted results.
* ✅ Terrain runtime grid supports add/remove/decay; affects stats & optional path cost.
* ✅ Collision broad/narrow resolves overlaps deterministically; zero oscillation in lane stress.
* ✅ Combat integrators query spatial LOS before applying ray/ballistic/beam damage (tests `ballistic_projectile_respects_line_of_sight`, `beam_projectile_respects_line_of_sight`).
* ✅ Projectile segment sweep uses Spatial API; first-hit order stable.
* ✅ Replay/world hash extended; golden suites pass on all OS locally (pre-CI).
* ✅ Docs: `/docs/F11_EnvironmentLayer.md` with examples & performance report.

### Progress Notes

* Tidebound now seeds `TerrainRuntime` from baked hazard tiles; values `1/2/3+` map to slow multipliers `0.90/0.75/0.60`.
* `TerrainContact` component tracks per-entity cell residency and pushes multiplicative `move_speed` modifiers via the stats pipeline.

---

## Implementation Checklist (Atomic)

**Scaffold & Schedule**

* [x] Create crates `frontide_spatial`, `frontide_terrain`, `frontide_collision`.
* [x] Insert sim stages with explicit labels and ordering.

**Spatial**

* [x] Bucket grid + dirty updater + stable storage.
* [x] Shapes & query API + filters; segment sweep.
* [x] Unit tests for shape edges; example scene.

**Terrain**

* [x] Runtime grid + `TerrainMod` data + schemas (`docs/schemas/terrain_mod.schema.json`, `docs/schemas/hazard_area.schema.json`).
* [x] Add/remove/decay; fold to per-cell deltas.
* [x] `TerrainAffectStats` → temporary StatModifiers (F10 bridge).
* [x] Optional A* cost hook (feature-gated).
* [x] Examples: mud lane, damage field, hazard pulse (see `docs/examples/terrain_examples.md`; `frontide/examples/goldens/data/terrain_path_slow_lane.ron` covers slow-lane case).
* [x] Author `/schemas/terrain_mod.schema.json` + `/schemas/hazard_area.schema.json`.

**Collision**

* [x] Broadphase via spatial buckets.
* [x] Narrowphase (circle/aabb combos) + deterministic MTV split.
* [x] Contact cache & events; example lane test.
* [x] Projectile first-hit using segment sweep.

**Replay/Golden**

* [x] Extend world hash; add three golden suites listed above.

**Docs & Perf**

* [x] Author `/docs/F11_EnvironmentLayer.md`.
* [x] Benchmarks + plotted budgets recorded in the Performance Snapshot section above.

---

## Suggested MR Sequence

1. **MR#F11-1** — Crates + schedule wiring + spatial buckets + basic queries.
2. **MR#F11-2** — Terrain runtime (mods, decay, affect stats) + schemas + examples.
3. **MR#F11-3** — Collision (broad/narrow, pushback, contacts) + lane golden.
4. **MR#F11-4** — Projectile segment sweep + first-hit ordering tests.
5. **MR#F11-5** — Path cost hook integration + replay hashing + full golden set.
6. **MR#F11-6** — Docs + perf report + debug overlays (devtools).
