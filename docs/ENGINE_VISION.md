# ENGINE_VISION.md

## Tagline & Mission

**Ride the Living Front.** FRONTIDE delivers a deterministic RTS framework for Bevy ECS where core crates stay
faction-agnostic and every gameplay beat is expressed through reusable primitives. Examples (tower-defense, goldens,
hook demos) merely exercise the public APIs—proof points that the framework enables modern RTS tempo without locking
designers into one game.

## Vision Snapshot

FRONTIDE Core exposes fixed-tick, data-driven systems for orders, movement, projectiles, fog-of-war, influence,
tech graphs, map IO, telemetry, and deterministic UI widgets. Each crate enforces deterministic math (`SimNum`
Q16.16) and explicit `FixedSimSchedule` ordering so every participant in a lockstep session reaches identical state
hashes. Example games integrate via thin plugins, schema-driven data packs, and `frontide_core::DeterministicRng`
substreams—never by embedding bespoke rules inside the engine.

## Pillars

1. **Determinism-first** – Fixed tick, fixed-point numerics, seeded RNG streams, and golden replay coverage on
   Linux/macOS/Windows.
2. **Framework-before-game** – Shared crates (`frontide_*`) only expose reusable mechanics; example crates carry
   gameplay/faction rules.
3. **Data-first surfaces** – RON/YAML schemas for maps, effect graphs, and HUD bindings with versioning + CRCs.
4. **Replay + observability** – Command-stream authority, rolling hashes, and telemetry taps that prove parity.
5. **Tick-based tempo** – Buffs, cooldowns, economy pulses, and visibility operate in discrete ticks to keep
   timing aligned with lockstep replication.

## Architecture Snapshot

| Layer                  | Crates / Notes                                                                 |
| ---------------------- | ------------------------------------------------------------------------------ |
| Deterministic kernel   | `frontide_core`, `frontide_replay`, deterministic RNG, tick scheduler, hashes. |
| Simulation primitives  | `frontide_orders`, `frontide_path`, `frontide_combat`, `frontide_fow`, `frontide_influence`, `frontide_tech`. |
| Lifecycle systems      | `frontide_state`, `frontide_status`, `frontide_stats` (state machine + modifiers). |
| Visibility & telemetry | `frontide_ui`, `frontide_telemetry`, deterministic HUD widgets + tick metrics. |
| Networking             | `frontide_net_*` crates for NSNM v1 lockstep replication and snapshot repair.  |
| Examples               | `frontide/examples/*` tower defense, goldens, gold-standard validation scenes. |

All simulation logic runs inside the `FixedSimSchedule`. Mutating `Update` systems must raise
`flag_main_schedule_violation` or move back into fixed stages.

## Determinism Guardrails

- **SimNum everywhere** – Use `frontide_core::num::SimNum` (Q16.16) in gameplay math; cast to `f32` only on render
  boundaries with clamping.
- **Explicit ordering** – Register every ECS system inside ordered `SystemSet`s; avoid implicit parallel iteration.
- **Documented randomness** – Any randomness uses `DeterministicRng` substreams (`Map`, `Combat`, `Neutral`, `Fx`,
  `Ability`). No ad-hoc seeds or `rand` calls.
- **Golden parity** – Replay suites and snapshot hashes must pass before merging subsystem work.
- **Data, not code** – Extend schemas when adding gameplay knobs; prefer config-driven behavior over ad-hoc enums.

## Field Philosophy & Skill Axes

| Element        | Role                       | Skill Dimension            |
| -------------- | -------------------------- | -------------------------- |
| **Hero**       | Field core / command focus | Micro / decision precision |
| **Field**      | Territory, energy, rhythm  | Macro / spatial control    |
| **Economy**    | Field-synced resource flow | Tempo awareness            |
| **Combat**     | Pressure over time         | Burst timing               |
| **Visibility** | Field-based fog            | Predictive reading         |

Every new feature must clarify which skill axes it exercises and how it influences tempo or territory leverage.

## Collaboration Principles

- **Docs before code** – Propose specs or schemas in `/docs` before implementing large deterministic systems.
- **Simulation discipline** – Keep systems atomic, tick-based, and gated behind explicit `SystemSet` ordering.
- **Example boundaries** – Gameplay rules and factions stay in examples/data packs; core crates remain reusable.
- **Testing-first mindset** – Add or update goldens, snapshot hashes, or mdBook sections with each substantive change.
- **Clear deltas** – Change summaries explain the resulting tempo/field impacts so other collaborators can reason
  about lockstep implications.
