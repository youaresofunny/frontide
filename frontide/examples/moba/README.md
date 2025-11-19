# FRONTIDE MOBA Mini-Example

A micro scenario that exercises the FRONTIDE fixed-step simulation with command-driven hero control.

## Goals

- Demonstrate how UI input flows through `CommandBuffer` before entering the deterministic sim.
- Keep all gameplay math inside `FixedSimSchedule` with `SimNum` / `SimVec2`.
- Showcase simple AI (lane creeps from four sides) plus an auto-attacking hero.
- Provide a lightweight 2D rendering of the sim state built on vanilla Bevy sprites.

## Mechanics Overview

| Element      | Notes |
| ------------ | ----- |
| Hero control | Left-click issues `MoveHero { target }` commands. A ghost indicator shows the latest queued target. |
| Hero stats   | 200 HP, melee attack every 20 ticks, 2.6-unit range, 18 damage, 0.14 units/tick move speed. |
| Creeps       | Spawn from N/E/S/W edges on independent timers, march toward the hero, deal contact damage, 30 HP. |
| Combat       | Hero auto-acquires nearest creep in range. Creeps damage the hero when inside 0.5 units. |
| Arena        | Square bounds of ±14 sim units, converted to world pixels only at the render edge. |

## Determinism Guardrails

- Commands: `CommandBuffer<MobaCommand>` enforces a 2-tick input lead; the sim only reads drained commands.
- Fixed math: all movement/targeting uses `SimNum` + `SimVec2::step_towards`.
- No RNG: spawn offsets cycle deterministically per lane.
- Rendering: sprites mirror `SimPosition` through a `RENDER_SCALE` constant; no logic depends on Bevy floats.

## Controls

- **Left Click** – queue a move order for the hero.
- **Esc / Alt+F4** – standard Bevy exit shortcuts.

Run via the example runner:

```
cargo run -p frontide_examples_runner -- run moba
```

Or directly:

```
cargo run -p frontide_examples_moba
```
