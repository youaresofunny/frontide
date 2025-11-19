# F10 Lifecycle Layer — Scaffold Notes

The lifecycle milestone introduces three deterministic crates that sit between orders and downstream sim systems:

- `frontide_state` — finite state machines that gate unit lifecycles.
- `frontide_status` — status effect storage, stacking logic, and periodic hooks.
- `frontide_stats` — stat projections derived from archetype baselines and modifiers.

## Current Status

- Workspace now includes the new crates with fully wired registries and data loaders (RON/YAML) for state graphs, status specs, and stat archetypes.
- `FixedSim` schedule exposes dedicated stages: `StateMachine`, `StatusEffects`, `Stats`, each backed by deterministic single-thread systems.
- `frontide_state` ships a guard-aware executor (`GuardContext`) and `StateCallbackRegistry` so gameplay code can register `on_enter/on_exit/on_tick` hooks. Tidebound heroes already consume this to drive respawn/cast behaviour.
- `frontide_status` provides stacking, periodic scheduling, `StatusPeriodicEvent`, and modifier bridging into `frontide_stats`.
- `frontide_stats` maintains dirty flags, clamps (via `StatClampRegistry`), helper APIs (`add_modifier`, `remove_modifiers_by_source`), and projects modifiers into `FinalStats`.

## Next Steps

1. Roll status periodic events into gameplay systems (e.g., combat DoT/HoT).
2. Wire movement/combat to consume `FinalStats`; extend replay hashing and goldens.
3. Expand lifecycle callbacks for minions/neutral units and document patterns in Tidebound guides.

These notes now embed the full roadmap content so this file is the canonical source for the F10 milestone.

---

## Detailed Roadmap

## Architecture Overview

### New/updated crates

* `frontide_state` — deterministic **Finite State Machine (FSM)** for units.
* `frontide_stats` — **Stats & Modifiers** system (base stats + additive/multiplicative stacks).
* `frontide_status` — **Status Effects** (buff/debuff/conditions) with tick duration & stacking.
* `frontide_events` (update) — canonical **Sim events** emitted by the above.
* `frontide_replay` (update) — hash inputs include state/stats/status projections.
* `frontide_examples` (update) — micro scenes & golden tests.

> All run in the **FixedSim** schedule. No wall-clock, no floats inside sim.

---

## Deterministic Scheduling

```
FixedSim (per tick, explicit order)
  10: OrdersApply               // existing
  20: StateMachineApply         // NEW: transitions + guards
  30: StatusEffectsTick         // NEW: advance timers, expirations
  40: StatsRecompute            // NEW: fold modifiers → final stats
  50: Movement                  // existing (consumes final stats)
  60: CombatProjectiles         // existing (consumes final stats)
  70: SensorsFoW                // existing
  80: InfluenceUpdate           // existing
  90: ReplayHashSample          // existing (now includes F10 projections)
```

*Determinism guard:* all three new systems are **single-thread fold** over stable entity order (by `SimId`) when combining modifiers, to avoid non-associative accumulation drift.

---

## Core Data Model

### 1) FSM (frontide_state)

```rust
// Marker on entities that have a lifecycle FSM
#[derive(Component)]
pub struct SimStateMachine {
  pub graph_id: StateGraphId,       // data asset id
  pub current: StateId,             // "Idle" | "Moving" | "Attacking" | ...
  pub entered_at: SimTick,
}

pub trait StateGuardCtx {
  fn has_order(&self) -> bool;
  fn target_in_range(&self) -> bool;
  fn is_dead(&self) -> bool;
  fn has_status(&self, tag: &str) -> bool; // e.g., "stunned"
  fn elapsed_in_state(&self) -> u32;
}

pub trait StateCallbacks {
  fn on_enter(&mut self, e: Entity, state: StateId);
  fn on_tick(&mut self, e: Entity, state: StateId);
  fn on_exit(&mut self, e: Entity, state: StateId);
}
```

**StateGraph (data, RON/YAML)**

```ron
StateGraph(
  id: "unit_basic",
  states: ["Idle","Moving","Attacking","Casting","Dead"],
  // deterministic priority order for edges
  transitions: [
    { from:"Idle",      to:"Dead",      guard:"is_dead" },
    { from:"Idle",      to:"Casting",   guard:"has_status:casting" },
    { from:"Idle",      to:"Attacking", guard:"target_in_range" },
    { from:"Idle",      to:"Moving",    guard:"has_order" },

    { from:"Attacking", to:"Dead",      guard:"is_dead" },
    { from:"Attacking", to:"Idle",      guard:"!target_in_range" },

    { from:"Moving",    to:"Dead",      guard:"is_dead" },
    { from:"Moving",    to:"Idle",      guard:"!has_order" },

    { from:"Casting",   to:"Dead",      guard:"is_dead" },
    { from:"Casting",   to:"Idle",      guard:"elapsed>=cast_ticks" },
  ],
)
```

> Guards are **pure**, deterministic predicates mapped to engine facts (no randomness, no time other than ticks elapsed).

---

### 2) Stats & Modifiers (frontide_stats)

**Concepts**

* `BaseStats` — declared in data (per archetype).
* `StatModifiers` — additive `%` and multiplicative stacks with deterministic order.
* `FinalStats` — computed projection used by Movement/Combat.

```rust
#[derive(Component, Clone)]
pub struct BaseStats {
  pub move_speed: SimNum,       // tiles/sec in fixed point
  pub attack_speed: SimNum,     // attacks/sec
  pub damage_min: SimNum,
  pub damage_max: SimNum,
  pub armor: SimNum,
  pub hp_max: SimNum,
  pub hp_regen: SimNum,         // per second, converted per tick
  // extensible map<string, SimNum> allowed
}

#[derive(Component, Default)]
pub struct StatModifiers {
  /// Stable vector sorted by (source_id, apply_order)
  pub stacks: SmallVec<[StatMod; 8]>,
}

pub enum ModMode { AddFlat, AddPercent, Mul }
pub struct StatMod {
  pub id: SimId,                // deterministic source id
  pub stat: StatKey,            // e.g., "move_speed"
  pub mode: ModMode,
  pub value: SimNum,            // fixed-point
  pub apply_order: u16,         // deterministic ordering
  pub expires_at: Option<SimTick>,
}

#[derive(Component, Clone)]
pub struct FinalStats {
  pub move_speed: SimNum,
  pub attack_period_ticks: u32, // derived from attack_speed
  pub damage_min: SimNum,
  pub damage_max: SimNum,
  pub armor: SimNum,
  pub hp_max: SimNum,
  pub hp_regen_per_tick: SimNum,
}
```

**Combination rule (deterministic):**

1. Start with `BaseStats`.
2. Apply all `AddFlat`, sorted by `(apply_order, id)`.
3. Apply all `AddPercent`, sorted by `(apply_order, id)`; clamp each step.
4. Apply all `Mul`, sorted by `(apply_order, id)`; clamp.
5. Quantize to fixed stat resolution (e.g., Q16.16; int ticks for periods).

---

### 3) Status Effects (frontide_status)

**Concepts**

* `StatusEffect` with **duration in ticks**, **tags**, and **stat hooks**.
* **Stacking model**: `Refresh`, `StackAdd`, `IgnoreWhileActive` (data-driven).
* Optional **periodic ticks** (DoT/HoT) with deterministic cadence.

```rust
#[derive(Component, Default)]
pub struct StatusEffects {
  pub active: SmallVec<[ActiveStatus; 8]>,
}

pub struct ActiveStatus {
  pub effect_id: StatusId,      // data id
  pub source_id: SimId,
  pub applied_at: SimTick,
  pub expires_at: SimTick,
  pub stacks: u8,
  pub next_periodic_at: Option<SimTick>,
}

#[derive(Debug, Clone)]
pub struct StatusSpec {
  pub id: StatusId,
  pub tags: SmallVec<[&'static str; 4]>,         // e.g., ["slow","magic"]
  pub duration_ticks: u32,
  pub stacking: Stacking,                        // Refresh | StackAdd | Ignore
  pub periodic: Option<Periodic>,                // e.g., DoT every 30 ticks
  pub stat_mods: SmallVec<[StatModTemplate; 4]>, // materialized to StatMod per apply
  pub guards: SmallVec<[Guard; 2]>,              // optional: e.g. not_on_hero
}

pub struct Periodic {
  pub period_ticks: u32,
  pub on_tick: PeriodicAction,  // e.g., ApplyDamage(amount, type)
}
```

**Application → Stats bridge:** when a status is applied/expired, it **adds/removes** corresponding `StatMod` entries from `StatModifiers` (same deterministic source id).

**Data (RON):**

```ron
StatusSpec(
  id: "slow_30",
  tags: ["slow"],
  duration_ticks: 180,
  stacking: Refresh,
  stat_mods: [
    (stat:"move_speed", mode:Mul, value:0.70, apply_order:200),
  ],
)
```

---

## Integration with Existing Systems

* **Movement** reads `FinalStats.move_speed` (not `BaseStats`).
* **Combat** uses `FinalStats.attack_period_ticks`, `damage_min/max`, `armor`.
* **Order handlers** may push a temporary status (e.g., `casting`) that locks state transitions.
* **FEG VM** nodes like `AddStatus`, `RemoveStatus`, `HasStatus(tag)` operate on `StatusEffects`.
* **Replay hashing** includes:

  * `(entity_id, state.current, state.entered_at)`
  * `(final_stats subset quantized)`
  * Active status multiset `(effect_id, expires_at, stacks)`

---

## Public APIs (minimal surface)

```rust
// frontide_state
pub fn register_state_graph(id: StateGraphId, graph: StateGraph);
pub fn force_state(entity: Entity, to: StateId); // test/debug only

// frontide_stats
pub fn add_modifier(entity: Entity, mod_: StatMod);
pub fn remove_modifier_by_id(entity: Entity, id: SimId);

// frontide_status
pub fn apply_status(entity: Entity, spec_id: StatusId, source: SimId) -> ApplyResult;
pub fn dispel_by_tag(entity: Entity, tag: &str, max: usize) -> usize;
pub fn has_status(entity: Entity, tag: &str) -> bool;
```

---

## Data & Schema

`/schemas/state_graph.schema.json`
`/schemas/status_spec.schema.json`
`/schemas/stats_archetype.schema.json`

Validation via `schemars` + CLI: `frontide-tools validate --dir data/`.

---

## Performance Budgets

* **StateMachineApply:** ≤ 0.5 ms per 1k units (branchless guards where possible).
* **StatusEffectsTick:** ≤ 0.7 ms per 1k units (sparse periodic scheduling).
* **StatsRecompute:** ≤ 0.8 ms per 1k units (smallvec, stable sort once; reuse cache if no changes).

Dirty-bit optimization:

* Recompute `FinalStats` **only** if `BaseStats` or `StatModifiers` changed since last tick.

---

## Hashing & Replay

* Extend `frontide_replay::WorldHash` with:

  * `FSM@entity`: `current`, `entered_at`.
  * `STATUS@entity`: sorted vector of `(effect_id, expires_at, stacks)`.
  * `STATS@entity`: quantized tuple `(move_speed, atk_period, damage_min/max, armor, hp_max, regen)`.

Ensure **endianness-stable** encoding and consistent sort by `SimId`.

---

## Testing & Golden Suites

**Unit tests**

* `stats_combine_ordered_add_mul()` — verify deterministic fold order.
* `status_stacking_models()` — Refresh vs StackAdd vs Ignore.
* `fsm_transition_priority()` — higher priority edge chosen deterministically.
* `periodic_tick_cadence()` — exact ticks (no drift).

**Golden replays**

* `golden_state_cycle` — orders driving Idle→Moving→Attacking→Idle cycles.
* `golden_status_slow` — slow applied/expired; speed changes reflect in path ETA.
* `golden_stats_upgrades` — add/remove modifiers via tech tags; hashes match.

**Property tests**

* Modifiers with commutative subsets keep invariants (e.g., non-negative armor).
* Expiration at tick `T` produces identical world snapshot across OS.

---

## Migration Plan (repo)

**New crates**

* `crates/frontide_state/`
* `crates/frontide_stats/`
* `crates/frontide_status/`

**Touch points**

* `frontide_core::schedule` — insert stages at 20/30/40.
* `frontide_replay` — extend hashers.
* `frontide_examples` — add scenes under `examples/f10_*`.

**Feature flags**

* `features = ["f10_states", "f10_stats", "f10_status"]` for early adopters; default-on once stable.

---

## Developer UX

* In editor/dev builds, provide a **Debug Inspector** (behind `devtools` feature):

  * Current state name, time in state.
  * Active statuses with remaining ticks.
  * Final vs base stats diff.

No nondeterministic behavior—only reads & UI overlay.

---

## Security/Correctness Guards

* Clamp all `SimNum` after each fold; define per-stat min/max.
* Reject data that defines unknown `StatKey` or cycles in `StateGraph`.
* Status application returns `ApplyResult` with exact reason for rejection (e.g., `GuardFailed`, `MaxStacks`).

---

## Acceptance Criteria for F10

* ✅ Stages integrated into `FixedSim` and documented.
* ✅ FSM transitions deterministic with priority order and pure guards.
* ✅ Status effects apply/expire identically across OS; stacking models covered.
* ✅ FinalStats drives Movement/Combat; dirty-bit recompute works.
* ✅ Replay hashes include F10 projections; golden suites pass.
* ✅ Data schemas + validation CLI in place.
* ✅ Benchmarks meet performance budgets (document results in the Performance Budgets section).

---

## Implementation Checklist (atomic)

**Scaffold**

* [x] Create crates `frontide_state`, `frontide_stats`, `frontide_status`.
* [x] Wire schedule stages 20/30/40 with explicit labels and ordering.

**FSM**

* [x] Data schema + loader for `StateGraph`.
* [x] Guard registry with pure predicates.
* [x] `StateMachineApply` system + tests.
* [x] Examples: basic unit lifecycle (Tower defense creeps/towers in `frontide/examples/tower_defense`).

**Stats**

* [x] `BaseStats`, `StatModifiers`, `FinalStats` components.
* [x] Stable fold algorithm + quantization.
* [x] Dirty-bit recompute, perf benches.
* [x] Examples: upgrade adds 10% damage (tower upgrade pipeline in `frontide/examples/tower_defense/src/main.rs` adjusts attack stats per level).

**Status**

* [x] `StatusSpec` schema + loader.
* [x] Apply/expire/periodic logic; stacking models.
* [x] Bridge to `StatModifiers`.
* [x] Examples: slow / shield / dot (tower defense casts exercise `StatusEffect::DamageOverTime` in `frontide/examples/tower_defense`).

**Integration**

* [x] Movement uses `FinalStats.move_speed`.
* [x] Combat uses `FinalStats` for damage/period.
* [ ] FEG nodes: `AddStatus`, `RemoveStatus`, `HasStatus` (deferred to effect-graph milestone; tracked in F11/F12 roadmap).

**Replay & Golden**

* [x] Extend hashers; add three golden suites listed above.

**Docs**

* [x] `/docs/F10_LifecycleLayer.md` — concepts, data examples, constraints.
* [x] Update `ENGINE_ROADMAP.md` with F10.

---

## Suggested MR Sequence

1. **MR#F10-1** — Crate scaffolding + schedule wiring + docs skeleton.
2. **MR#F10-2** — FSM core + guards + tests + example.
3. **MR#F10-3** — Stats system + fold + dirty-bit + benches + example.
4. **MR#F10-4** — Status effects + stacking + periodic + bridge to stats + examples.
5. **MR#F10-5** — Movement/Combat integration + hash updates + golden suites.
6. **MR#F10-6** — Docs + schemas + validation CLI + perf report.
