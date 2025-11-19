# Frontide Editor UI — Roadmap v0.1

> Goal: ship a deterministic, author‑grade editor to assemble RTS games on Frontide without touching engine code. Scope: desktop MVP with map/data/FEG/AI/sim modes, hot‑reload, telemetry, and golden replay parity.

---

## 0) Groundwork (Week 0)

**Outcomes**: tech choices, repo skeleton, design tokens, CI, seed docs.

* Tech stack: Bevy + egui (in‑engine) **or** Web (Tauri/Electron + Rust IPC). MVP targets **Bevy+egui** for determinism parity.
* Repo: `frontide_editor/*` (app_shell, modes, panels, common, assets).
* Design tokens: spacing (4/8/12/16/24), radii (16/12/8), typography (Inter/JetBrains Mono), color palettes (bright default + CB‑safe layers).
* CI: lint + unit + snapshot (ui widgets), code coverage.
* Docs: CONTRIBUTING, UX principles, hot‑reload contract, hash/telemetry spec.

**Acceptance**: skeleton compiles; empty app shows shell frame; CI green.

---

## Phase A — App Shell & Docking (Week 1)

**Deliverables**

* Top bar (project/mode/search/hot‑reload/play/record/hash).
* Left rail (Library/Layers/Assets/Snippets) with collapsible behavior.
* Right inspector (schema‑driven property panel, tabs: Props/Links/Meta/Docs/History).
* Bottom bar (Timeline, Telemetry, Validation, Console, Hash status) with resizable panes.
* State persistence (panel sizes, collapsed states, last project).

**DoD**: Resizable/dockable layout; ⌘K search palette stub; hash strip placeholder; keyboard map implemented.

---

## Phase B — Map Builder Mode (Week 2)

**Deliverables**

* Terrain tools: paint height/texture, ramp/cliff tagging; grid overlay.
* Pathing tools: passability paint; footprint preview.
* Entity placers: resources, spawns, regions, sensors, hazards, emitters.
* Minimap with FoW and pings; overlay toggles (Grid/Path/FoW/Influence/Nav).
* Inspector forms for selected tiles/entities (Q16.16 hints, validation).
* Undo/redo; snap/grid; selection marquee; measure tool.

**DoD**: save/load map to Frontide format; hot‑reload map bake in running sim; deterministic bake checksum displayed.

---

## Phase C — Data Graph Mode (Week 3)

**Deliverables**

* Graph canvas for Units/Weapons/Projectiles/Abilities/Upgrades/Tech/Emitters.
* Library with templates; create from palette; auto‑layout; reveal refs.
* Inspector: schema‑driven forms + inline docs (schemars → help panel).
* Cross‑refs viewer; multi‑edit; tag batch operations.

**DoD**: create/edit nodes; serialize to RON/YAML; validation errors inline; jump to ref target.

---

## Phase D — FEG (Effect Graph) Editor (Week 4)

**Deliverables**

* Blueprint‑style graph editor with node palette (Selectors, Filters, ApplyDamage, AddStatus, SpawnEmitter/Projectile, CreateHazard, PlayVfx/Sfx, Branch, ForEach(bounded), EmitEvent).
* SimExpr inline editor with Q16.16 previews; clamps; test inputs.
* Subgraph test runner: run node chain at tick N with fixture; show event hash.

**DoD**: compile to bytecode JSON for FEG VM; step budget validator; no loops allowed.

---

## Phase E — AI Graph (Behavior Trees) (Week 5)

**Deliverables**

* BT canvas: Selector/Sequence/Condition(Action)/WaitTicks/IssueOrder/QueryFoW/QueryInfluence.
* Fixtures (enemy comp, map size, resource rates) for local runs.
* Autoskirmish runner (batch N) with win‑rate band chart.

**DoD**: serialize BT to data; run 10× batch locally; view summary.

---

## Phase F — Test/Sim & Replay (Week 6)

**Deliverables**

* Runtime sim player: play/pause/step/bookmarks.
* Overlays: FoW heat, Influence layer viewer (Sum/Max), Path debug, Projectile rays.
* A/B viewer: left=golden, right=current; hash match indicator; drift location hints.
* Replay manager: load/save, checkpoints, export event stream CSV.

**DoD**: identical hashes between editor sim and headless golden for canonical scenes.

---

## Phase G — Telemetry & Validation (Week 7)

**Deliverables**

* Telemetry cards: tick time, entities, path nodes, fow tiles touched, grid tiles/emitters.
* CSV export; tracing spans; perf budget alerts.
* Validation panel: schema errors, DAG cycles, influence budget overruns, determinism lint (float paths, unstable iteration, RNG misuse).

**DoD**: green/amber/red statuses; click‑through to offending node/data field.

---

## Phase H — Asset Atlas Manager (Week 8)

**Deliverables**

* Sprite atlas management (4‑frame anims, 8‑dir), pivot metadata; packing.
* Icon atlas (abilities/upgrades) with logical IDs.
* Audio SFX registry with tags; quick preview; volume groups.
* Drag‑drop from Assets → Inspector fields; live preview in canvas.

**DoD**: atlases re‑packed on change; hot‑reload in sim without reset; visual hash stable.

---

## Phase I — Polish & Accessibility (Week 9)

**Deliverables**

* Bright default theme, CB‑safe palettes for layers; UI scale 90–130%.
* Empty states, error overlays (schema fail, hash mismatch), onboarding tips.
* Search: semantic (tags + descriptions), create‑from‑query.

**DoD**: heuristics tests for search; WCAG contrast; all overlays localized (EN/RU ready).

---

## Phase J — Packaging, Docs & Examples (Week 10)

**Deliverables**

* Example project (Tidebound Slice) with 1 map, 1 hero, 2 units, 2 upgrades.
* Tutorials: "Map in 10 minutes", "Your first Ability", "Replay parity check".
* CLI helpers: `tb-validate`, `tb-pack`, `tb-golden` integration hooks.
* Release builds for Linux/Mac/Win; settings persistence; crash reporter.

**DoD**: fresh user can build a map, add a simple ability, run sim, export replay, match golden.

---

## Parallel Swimlanes & Owners

* **Shell/Docking** — UX infra team
* **Map Mode** — World tools team
* **Data Graph** — Data pipeline team
* **FEG Editor** — Gameplay tools team
* **AI Graph** — AI/BT team
* **Sim/Replay** — Runtime team
* **Telemetry/Validation** — Perf & QA tools team
* **Assets Manager** — Content pipeline team

Each lane owns its widgets, docs, fixtures, and golden scenarios.

---

## Cross‑Cutting Requirements

* **Determinism**: editor sim ≡ headless; hashes visible in UI; goldens in CI (3 OS).
* **Hot‑Reload**: map/data/graphs/assets apply without full reset when possible; system‑scoped soft resets (FoW/Grid/Path).
* **Schema‑Driven**: forms/doc auto‑generated from `schemars`; no hand‑rolled drift.
* **Undo/Redo**: command bus; all edits are commands; log → fixtures.
* **Performance Budgets**: UI ≤ 2 ms/tick in sim view; graph canvas 60 FPS on 1080p.

---

## Metrics & Telemetry KPIs

* Time‑to‑first‑play (project open → first sim): target < 3 min.
* Author speed: map paint throughput (tiles/s), node edits/min.
* Determinism health: golden pass rate; hash drift incidents per build.
* Perf health: 95p tick time; UI frame time.

---

## Risks & Mitigations

* **Scope creep** → Feature flags per mode; weekly cut.
* **Determinism drift** → A/B sim always available; red hash blocks release.
* **UX complexity** → Progressive disclosure; ⌘K omnibox; templates/snippets.
* **Perf cliffs** → Telemetry first; budgets; virtualized lists/canvases.

---

## Milestone Demos (Weekly)

* **W1**: Shell/docking + ⌘K + rails/inspector stubs.
* **W2**: Map painting + FoW/Influence overlays + hot‑reload bake.
* **W3**: Data Graph create/edit + schema docs.
* **W4**: FEG build + subgraph test.
* **W5**: AI BT run with autoskirmish mini‑report.
* **W6**: Sim A/B with hash parity.
* **W7**: Telemetry/validation gating builds.
* **W8**: Asset atlas hot‑reload.
* **W9**: Theming, accessibility, search.
* **W10**: Tower Defense slice shipped; tutorials + release builds.

---

## MR Breakdown (Squash‑friendly)

1. `editor:shell+docking+⌘K scaffold`
2. `map:terrain/pathing/entities+overlays+minimap`
3. `data_graph:canvas+inspector+schemas`
4. `feg:graph+simexpr+subgraph-runner`
5. `ai:bt-canvas+fixtures+autoskirmish`
6. `sim:player+overlays+replay-manager+A/B`
7. `telemetry+validation:cards+alerts+lint`
8. `assets:atlases+dragdrop+hotreload`
9. `polish:theme+a11y+search+empty-states`
10. `packaging:example-bundle+docs+release`

---

## Definition of Ready (UI backlog items)

* User story + acceptance criteria + perf budget + determinism notes.
* Schema defined (or stub) if form‑based.
* Telemetry fields enumerated.

## Definition of Done (UI items)

* Feature flagged; docs + help hovers; keyboard shortcuts.
* Unit tests + snapshot tests; golden (if relevant) added and green on 3 OS.
* Telemetry emits; validation errors handled; undo/redo integrated.
