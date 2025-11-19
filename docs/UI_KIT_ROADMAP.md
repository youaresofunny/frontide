# FRONTIDE UI Kit — Roadmap v0.1

> Purpose: deliver a reusable, deterministic RTS HUD toolkit that ships with the engine, lets example games wire in data-only UIs, and keeps all player interaction flowing through command queues.

---

For practical integration examples, see the [UI Kit Usage Notes](UI_KIT_USAGE.md).

## Vision & Scope

- **Audience:** engine consumers building RTS experiences on FRONTIDE Core (tower defense demos, internal protos, future content packs).
- **Surface:** HUD widgets (resources, selection, production, abilities, minimap, alerts), deterministic input bindings, and telemetry overlays that run inside Bevy’s `Update` schedule without mutating simulation state.
- **Non-goals:** cinematic UI, non-deterministic animations, faction-specific art; those belong to example-layer skins.

---

## Dependencies & Interfaces

- Depends on `frontide_core::FixedSimSchedule` telemetry taps, `frontide_orders` command APIs, `frontide_fow` visibility snapshots, `frontide_influence` layer hashes, and `frontide_stats` resources.
- Must remain data-driven via configuration structs or handles (`ResourceSummary`, `MinimapConfig`, `CommandBindings`) so downstream games can author UI behavior out of data packs.
- Integration points:
  - `frontide/examples/*` (demos + golden fixtures)
  - Future editor features (replay viewer, visual hash overlays)

---

## Parallel Workstreams

Although the milestones read sequentially, most deliverables can advance in parallel once shared foundations land. We explicitly organize four tracks that coordinate through weekly syncs and common UX gates:

```mermaid
gantt
    title UI Kit Parallel Streams (v0.1)
    dateFormat  YYYY-MM-DD
    section Track A – HUD & Panels
    Foundations (Phase 0)       :a1, 2024-01-08, 5d
    HUD Core (Phase 1)          :a2, after a1, 5d
    Selection Panels (Phase 2)  :a3, after a2, 5d
    section Track B – Input & Minimap
    Foundations (shared)        :b1, 2024-01-08, 5d
    Ability/Input (Phase 3)     :b2, after b1, 5d
    Minimap/Overlays (Phase 4)  :b3, after b2, 5d
    section Track C – Alerts/Telemetry/Docs
    Foundations (shared)        :c1, 2024-01-08, 5d
    Alerts (Phase 5)            :c2, after c1, 4d
    Telemetry (Phase 6)         :c3, after c2, 5d
    Docs & Goldens (Phase 8)    :c4, after c3, 5d
    section Track D – Theme & Localization
    Foundations (shared)        :d1, 2024-01-08, 5d
    Accessibility (Phase 7)     :d2, after d1, 5d
```

Each track owns its portion of the backlog yet shares the same determinism guardrails, CI matrix, and UX validation checkpoints.

---

## UX Validation Gates

After each major functional phase (1 through 4) we schedule a one-day UX validation sprint:

- Capture golden HUD screenshots (1080p + 1440p) in deterministic capture mode.
- Measure input→command latency during scripted replay and update metrics dashboard.
- Run automated contrast and color-blind checks on the current theme tokens.
- Collect designer feedback; file deltas before beginning the next phase.

These checkpoints keep the data-driven configuration aligned with practical usability and prevent regressions from lingering.

---

## Milestones

### 0) Foundations & API Audit (Week 0)

**Deliverables**

- Document current widgets (`hud`, `minimap`, `alerts`, `bindings`, `telemetry`) and identify gaps vs. F8 checklist.
- Define public API surface (traits, resources, events) and stability guarantees.
- Establish performance gauges (UI ≤ 2 ms/tick) and determinism assertions (no mutable access to sim resources).
- Introduce the `UiMirror<T>` pattern that mirrors simulation resources into read-only UI data channels with explicit tick lag guarantees.
- Draft the `HudWidgetPlugin` trait skeleton and `UiCommandBus` resource design doc so downstream phases can target a stable API.

**Acceptance**

- ADR published; `frontide/ui` docs updated with API contract; baseline benchmarks recorded; `UiMirror` prototype plus trait signatures merged behind feature flags.

---

### 1) HUD Core & Layout System (Week 1)

**Deliverables**

- Modular HUD root supporting docked panels (left/right/top/bottom) with z-layer constants.
- Integer-based visual tokens (spacing, padding, typography scale) to avoid float drift across platforms.
- Theme palette definitions with deterministic level ladders and accessibility metadata.
- Pluginized widget registration via `HudWidgetPlugin` so consuming crates can add panels without patching engine code.
- Resource summary widget upgraded to support multi-resource columns, income rates, and passive income forecasting.

**Acceptance**

- Tidebound can toggle panels without code changes.
- Layout choices serialized via config resource; golden asset ensures deterministic startup.
- UX Validation Gate #1 executed; screenshots and findings stored alongside roadmap notes.

---

### 1.5) Layout & Theme Hot Reload (Week 1.5)

**Deliverables**

- File watcher for layout/theme RON manifests that triggers deterministic reload of HUD panels and color tokens.
- Smoke test ensuring hot reload does not mutate sim state and respects `UiMirror` tick lag.

**Acceptance**

- Hot reload round-trip observed in Tidebound client without desync.
- Reload events recorded in telemetry trace for debugging.

---

### 2) Selection & Command Panels (Week 2)

**Deliverables**

- Selection card widget with support for single-unit stats, multi-unit rollups, ability cooldown readouts, and status icons (fed via data channels to avoid reading sim components directly).
- Contextual command buttons emitting `StandardOrder` payloads, with disabled states for invalid targets.
- Production queue widget hooking into `frontide_orders` producers (progress bars, cancel/refund).
- Centralized `UiCommandBus` that receives typed UI intents, applies priority ordering, and flushes into `frontide_orders` during `FixedSimSchedule::ApplyCommands`.

**Acceptance**

- Example scenario (mini skirmish) provides command-only gameplay path; replay hash matches headless run.
- Widgets updated solely through resource events; no direct entity queries from `Update`.
- UX Validation Gate #2 completed; latency capture added to metrics history.

---

### 3) Ability Bar & Input Binding Orchestration (Week 3)

**Deliverables**

- Ability bar supporting hero/structure abilities with deterministic cooldown visuals (fixed tick increments).
- Group/ability hotbar configuration derived from `CommandBindings`, with visual feedback on key press/hold.
- Command palette (⌘K equivalent) to queue orders via keyboard without pointer dependency.
- Deterministic input binding registry defined in RON (`bindings.schema.ron`) with validation CLI hooked into CI.

**Acceptance**

- Lockstep client (two peers) triggers abilities via UI; both sides stay in sync (hash match after 500 ticks).
- Binding panel auto-updates when bindings mutate at runtime (for rebind support).
- UX Validation Gate #3 executed; accessibility checks signed off.

---

### 4) Minimap & Tactical Overlays (Week 4)

**Deliverables**

- Minimap tile renderer consuming baked FoW/influence grids with palette blending.
- World-to-minimap ping & drag movement, emitting `Command::Standard(TargetPoint)` commands.
- Overlay toggles (FoW, influence layers, navmesh, field radius) with deterministic color ramps.
- Spectator/replay attachment mode that consumes replay streams read-only, exposes deterministic timeline scrubber, and locks UI to observer permissions.

**Acceptance**

- Integration test ensures minimap inputs translate to correct world commands.
- Visual hash stability test for minimap overlay across Linux/Mac/Win.
- UX Validation Gate #4 completed; observer HUD reviewed with replay tooling.

---

### 5) Alerts & Messaging System (Week 5)

**Deliverables**

- Alerts feed with severity levels, stacking, throttling, and replay deterministic ordering.
- Audio cue hooks (data-driven) with deterministic cooldowns.
- Notifications bridge for Tidebound-specific events using typed channels.

**Acceptance**

- Stress test (100 alerts within 10 seconds) maintains deterministic ordering; hash fixture added.
- Alerts panel < 0.3 ms/tick under load.

---

### 6) Telemetry & Diagnostics (Week 6)

**Deliverables**

- Tick metrics dashboard (per-stage timings, entity counts, path/fog stats) backed by `frontide_core` telemetry samples.
- Export pipeline (CSV + tracing events) triggered via UI button; includes determinism hash metadata.
- Debug overlays (path nodes, collision contacts) toggled by UI but executed in render layer only.
- Deterministic developer console for runtime inspection (`/stats`, `/toggle-fow`, `/hash`) scoped to non-production builds and wired through `UiCommandBus`.

**Acceptance**

- Telemetry export compared against CLI tool output and matches byte-for-byte.
- UI toggles do not mutate sim state; assertions in debug builds enforce scheduling guardrails.

---

### 7) Accessibility, Theming & Localization (Week 7)

**Deliverables**

- High-contrast theme variant; color-blind safe palettes for team colors and overlays.
- Font scaling (90–130%) without layout drift; deterministic measurement ensures identical placement.
- Text bundle localization hooks (en_US default, scaffolding for additional locales).

**Acceptance**

- Snapshot tests for both themes (hash equality).
- Layout invariance verified under font scaling; no floating point rounding introduced.

---

### 8) Documentation, Examples & Golden Suites (Week 8)

**Deliverables**

- Mdbook chapter detailing UI kit usage, configuration patterns, and determinism caveats.
- Two runnable examples:
  - `frontide/examples/minimal` with HUD-only overlay.
  - Advanced Tidebound slice demonstrating full widget stack.
- Golden replay + visual hash fixtures covering command execution, minimap overlays, and telemetry export.
- `frontide/ui/tests/golden_authoring.md` describing fixture capture/approval workflows.
- `frontide/ui/versioning.md` outlining API stability guarantees and semver expectations.

**Acceptance**

- CI job runs UI kit examples on Linux/Mac/Win; hashes stable.
- Documentation cross-linked from `README.md` and engine checklist.
- CI verifies golden authoring guide followed (lint ensures fixtures include hash metadata); versioning doc published.

---

## Testing & CI Matrix

| Area                  | Method / Artifact                    | Tooling                              | Runs in CI |
| --------------------- | ------------------------------------ | ------------------------------------ | ---------- |
| Frame-time budgets    | Criterion benchmarks + telemetry tap | `cargo criterion ui_bench`           | ✅ (Linux) |
| Replay parity         | Golden hash suite                    | `cargo run -p frontide_examples_runner -- golden ui` | ✅ (Linux/Mac/Win) |
| Snapshot visuals      | Headless `bevy_render` capture       | WGPU off-screen renderer             | ✅ (Linux) |
| Input latency         | Lockstep integration test            | NSNM runtime harness                 | ✅ (Linux) |
| Binding schema        | RON schema validator                 | `cargo run -p frontide_ui --bin validate-bindings` | ✅ (Linux/Mac/Win) |
| Hot-reload sanity     | Watcher smoke test                   | `just ui:reload-check`               | ✅ (Linux) |
| Telemetry export      | CSV diff vs CLI baseline             | `just ui:telemetry-diff`             | ✅ (Linux/Mac/Win) |

All phases are expected to land alongside tests plugged into this matrix; additions should update the table rather than scatter acceptance prose.

---

## Core Architectural Patterns

- **UiMirror<T>:** Trait and derive macro that mirrors simulation resources into deterministic, read-only UI snapshots with configurable tick lag. Widgets consume mirrors exclusively, guaranteeing schedule isolation.
- **HudWidgetPlugin:** Plugin trait allowing HUD panels to self-register with the layout system, supply configuration handles, and attach to the `UiCommandBus`.
- **UiCommandBus:** Central command broker that queues typed UI intents, ensures canonical ordering, and flushes them into the lockstep command pipeline during `FixedCoreSet::ApplyCommands`.
- **Deterministic Tokens:** Integer-based sizing, spacing, and color ladders stored in RON manifests (hot reloadable) to avoid float drift across platforms.
- **Replay/Spectator Hooks:** Observer mode attaches via mirrors and command bus in read-only mode, enabling deterministic replays and tournament clients.

These patterns become part of the public API contract and must maintain backward compatibility post v0.1.

---

## Cross-Cutting Requirements

- **Determinism First:** UI consumes `UiMirror` snapshots and emits commands solely through `UiCommandBus`.
- **Performance Budgets:** Each widget instrumented with frame-time sampling; budgets enforced via tests.
- **Data-Driven:** Configuration loads from RON/YAML; no hard-coded Tidebound logic in `frontide/ui`.
- **Testing:** Unit tests for conversion logic, golden fixtures for overlays, lockstep tests for command flow, and CI integration via the testing matrix above.

---

## Metrics

- HUD update cost (95p) ≤ 2 ms/tick.
- Command latency: UI input → command enqueue ≤ 1 tick.
- Replay parity: UI-driven sessions hash-equal to headless baseline.
- Alert drift: zero out-of-order alerts across 10k tick simulation.
- Hot reload latency: layout/theme reload ≤ 150 ms with zero desyncs.

---

## Risks & Mitigations

- **Sim state leakage via UI:** enforce read-only resource mirrors; add lint catching `ResMut` usage in UI schedule.
- **Performance regression:** telemetry budget alarms + benchmark suite in CI.
- **Skinning/divergence pressure:** provide theming hooks early; document extension points.
- **Input conflicts:** centralize bindings registry; add diagnostics for overlapping combos.

---

## Deliverable Summary

| Phase | Key Output | Acceptance |
| ----- | ---------- | ---------- |
| 0 | API audit, `UiMirror`/`HudWidgetPlugin`/`UiCommandBus` specs | Docs publish, perf baseline, prototypes merged |
| 1 | Dockable HUD layout + deterministic tokens | Configurable panels, stable startup, UX Gate #1 |
| 1.5 | Layout/theme hot reload | Reload smoke test, telemetry trace |
| 2 | Selection & production widgets | Command-only flow validated, UX Gate #2 |
| 3 | Ability bar + binding registry | Lockstep ability hash test, schema validated, UX Gate #3 |
| 4 | Minimap overlays + spectator hooks | Command translation, visual hash, UX Gate #4 |
| 5 | Alerts feed | Deterministic ordering under stress |
| 6 | Telemetry dashboard + dev console | Export parity with CLI |
| 7 | Theme & accessibility | Snapshot + scaling tests |
| 8 | Docs, goldens, versioning | CI tri-OS pass, authoring guide |

---

## Optional Future Additions (v0.2+)

| Feature                                | Description                                                       |
| -------------------------------------- | ----------------------------------------------------------------- |
| UI Layout Editor                       | Visual editor for RON layout files using egui atop runtime HUD.   |
| Replay HUD Desync Inspector            | Visual hash comparison tool highlighting divergence across ticks. |
| Multi-Aspect Scaling                   | Deterministic letterboxing and layout scaling for 16:9/21:9/4:3.  |
| Touch/Pointer Abstraction              | Deterministic gesture layer for tablet/mobile lockstep clients.   |
| Theme Marketplace                      | Data pack mechanism for swapping HUD skins without code changes.  |

These backlog items remain out-of-scope for v0.1 yet inform extensibility decisions today.

---

## API Stability & Versioning

- `frontide_ui` remains in `0.x` until replay/observer parity and editor integrations are battle-tested; expect minor version bumps to introduce breaking changes.
- Once elevated to `1.0`, the following APIs are frozen: `UiMirror` contract, `HudWidgetPlugin` trait, `UiCommandBus` event formats, deterministic token schemas, and binding RON schema.
- Versioning policy lives in `frontide/ui/versioning.md` and is referenced from publish notes; downstream games should pin to caret ranges aligned with these guarantees.

---

## Exit Criteria (UI Kit v0.1)

- All F8 checklist items validated via examples.
- Tidebound client consumes UI kit exclusively for player interaction.
- Golden suites run in CI across platforms with identical hashes.
- Public APIs documented with stability notes; semver-ready for `0.1.0`.
