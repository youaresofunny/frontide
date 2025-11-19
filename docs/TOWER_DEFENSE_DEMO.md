# FRONTIDE Tower Defense Demo (Design Note)

## Goals
- Showcase a second example that exercises the deterministic `frontide_core` loop without relying on a large bespoke game stack.
- Demonstrate basic tower-defense mechanics (lane creeps marching along waypoints, towers firing fixed-rate shots) while keeping behaviour deterministic across runs.
- Surface the simulation through a minimal Bevy 2D client so contributors can place towers with the mouse and watch the ticks advance.
- Keep the code compact enough for agents and contributors to extend into richer demos later.

## Core Loop
1. **Initialization (Tick 0)**
   - Spawn a straight waypoint path made of fixed grid coordinates.
   - Register a single tower positioned near the midpoint and one spawn gate at the path entrance.
2. **Creep Spawning**
   - Every 60 ticks the spawn gate emits one creep with 10 HP.
   - Creeps advance along the waypoint list using `SimVec2::step_towards` with a speed of `0.15` tiles per tick.
3. **Tower Targeting**
   - Tower systems run in the `FixedCoreSet::Combat` set.
   - Each tick a tower selects the closest creep within a fixed range (4 tiles) and accumulates a cooldown timer.
   - When the timer reaches the fire interval (15 ticks) it deals 4 damage to the target and resets.
4. **Damage & Cleanup**
   - Creeps reaching 0 HP are despawned with a log entry.
   - If a creep reaches the final waypoint, it leaks through and increments the `leaks` counter before despawning.
5. **Telemetry**
   - The `RecordTelemetry` set prints a deterministic summary every 120 ticks: alive creep count, defeats, leaks, and tower cooldown state.
6. **Client Layer**
   - A `Camera2dBundle`, sprite tiles, and a scoreboard text entity render the lane each frame.
   - The hover ghost follows the snapped cursor; when valid the sprite glows blue, otherwise red.
   - Left-clicking on a valid tile enqueues a build command in a `BuildQueue` resource that the sim drains in `FixedCoreSet::ApplyCommands`.

## Determinism Guardrails
- All movement and timers use `SimNum` fixed-point math (`SimVec2` helpers and integer tick counters).
- No randomness is introduced; tower choice is deterministic because creeps are iterated in `Entity` order after `assign_sim_ids`.
- Systems are scheduled explicitly:
    - `ApplyCommands`: spawn scheduling and queued tower builds.
  - `Grid`: creep pathing and waypoint progression.
  - `Combat`: tower targeting and damage application.
  - `Cleanup`: despawn dead or leaked creeps.
  - `AdvanceTick`: increment `SimTick`.
  - `RecordTelemetry`: render console output.

## Extension Hooks
- Add multiple towers with different fire rates or damage profiles.
- Support deterministic RNG for crit variants (`RngStreamId::Combat`).
- Expose the simulation as a Bevy plugin so example UIs can render the lane in `frontide_ui`.
- Swap the static path for data-driven maps from `frontide_io`.
