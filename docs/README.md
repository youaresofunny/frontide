# FRONTIDE Docs Home

Use this page as the quick navigation hub for the documentation set. Each link points to the canonical spec for that subsystem.

## Vision & Roadmap

- [`docs/ENGINE_VISION.md`](ENGINE_VISION.md) — framework pillars, guardrails, field philosophy.
- [`docs/ENGINE_ROADMAP.md`](ENGINE_ROADMAP.md) — milestone table, checklists, phase criteria (F0–F10).
- [`docs/ENGINE_IMPLEMENTATION_CHECKLIST.md`](ENGINE_IMPLEMENTATION_CHECKLIST.md) — workspace-wide readiness list.
- [`docs/ONBOARDING.md`](ONBOARDING.md) — contributor bootstrapping guide.

## Simulation Layers

- [`docs/F10_LifecycleLayer.md`](F10_LifecycleLayer.md) — state machines, status effects, stats projections.
- [`docs/F11_EnvironmentLayer.md`](F11_EnvironmentLayer.md) — spatial index, terrain runtime, collisions, perf budgets.
- [`docs/F12_OperabilityLayer.md`](F12_OperabilityLayer.md) — networking hooks, snapshots, inspector tooling.
- [`docs/NETWORKING.md`](NETWORKING.md) — NSNM v1 plan + peer-drop policy.
- [`docs/FRONTIDE_RENDER_LAYER.md`](FRONTIDE_RENDER_LAYER.md) — render timeline, smoothing, HUD echo.
- [`docs/MAP_AND_REPLAY_SPEC.md`](MAP_AND_REPLAY_SPEC.md) — binary schemas for maps and replay streams.

## Examples, UI, and Data

- [`docs/TOWER_DEFENSE_DEMO.md`](TOWER_DEFENSE_DEMO.md) — example showcase and commands.
- [`docs/checklists/tower_defense_ui.md`](checklists/tower_defense_ui.md) — UI QA checklist for the isometric demo.
- [`docs/UI_EDITOR_BLUEPRINT.md`](UI_EDITOR_BLUEPRINT.md), [`docs/UI_KIT_USAGE.md`](UI_KIT_USAGE.md), [`docs/UI_KIT_ROADMAP.md`](UI_KIT_ROADMAP.md) — shared HUD and editor surfaces.
- [`docs/schemas/`](schemas) — validated schemas for terrain mods, hazard areas, lifecycle data.

## Working With The Docs

- Build the mdBook site locally with `just docs` or `mdbook build docs`.
- Docs follow the determinism playbook: if you change a subsystem, update the relevant spec and link it from this hub so future contributors can discover it quickly.
