# Frontide Editor — Visual UI Blueprint v0.1

> Purpose: a detailed, printable UI scheme for a **data‑driven RTS editor** (Frontide). Focus on clarity, determinism overlays, hot‑reload flows, and authoring speed. All modules share the same shell; only center tools swap per mode.

---

## A. Global Shell Layout

```
┌───────────────────────────────────────────────────────────────────────────────┐
│ Top App Bar (A)                                                               │
├─┬──────────────────────────┬───────────────────────────────┬──────────────────┤
│ │ Left Rail (B)            │ Center Work Area (C)         │ Right Inspector  │
│ │                          │  • Viewport / Canvas         │   / Properties (D)│
│ │                          │  • Mode-specific panels      │                  │
│ │                          │                               │                  │
│ │                          │                               │                  │
│ ├──────────────────────────┴───────────────────────────────┴──────────────────┤
│ │ Bottom Bar (E): Timeline | Telemetry | Console | Validation | Hash Status   │
└─┴─────────────────────────────────────────────────────────────────────────────┘
```

**Zones**

* **A. Top App Bar:** Project switcher, mode switcher, quick actions, search, play/record.
* **B. Left Rail:** Tools & libraries (terrain, entities, layers, graph nodes, assets).
* **C. Center:** Primary canvas/viewport; mode tabs; undockable sub-panels.
* **D. Right Inspector:** Context‑sensitive: selection, properties, metadata, schema docs.
* **E. Bottom:** Global timeline, perf/telemetry, validation issues, command log, hash.

**Sizing (guideline, 1440×900)**

* Left Rail: 280 px (collapsible to 64 px icons).
* Right Inspector: 380 px (resizable, min 280, max 520).
* Bottom Bar: 200 px (min 120; collapsible sections).
* Top Bar: 56 px (dense); 64 px (comfy).

**Layout Tokens**

* Spacing: 4 / 8 / 12 / 16 / 24.
* Radius: 16 (cards), 12 (inputs), 8 (chips).
* Grid: 8‑pt; snap lines visible in editor mode.
* Typography: Inter or JetBrains Mono for data; 12/14/16/20 size steps.

---

## B. Top App Bar (Global)

**Left cluster**

* **Project** ▼ (recent, open folder)
* **Mode Switcher**: Map ▸ Data Graph ▸ Effect Graph ▸ AI Graph ▸ Test/Sim
* **Scene** ▼ (map S/M/L, seed)

**Center cluster**

* **Search (⌘K)**: semantic across Units/Abilities/Tags/Files.

**Right cluster**

* **Play/Stop (space)** — deterministic sim preview
* **Record** — capture replay hash; compare vs golden
* **Hot Reload** — apply changes without reset
* **Hash**: world: `0xA1BC…` (green if equal to golden)
* **Profile** (settings, theme: light/bright by default)

---

## C. Left Rail (Mode‑specific tool palettes)

**Common tabs**

1. **Library** — items by category with search & favorites.
2. **Layers** — visibility toggles, solo, lock.
3. **Assets** — atlases, sounds, icons (drag‑drop to nodes/props).
4. **Snippets** — reusable graph fragments (FEG, BT) and templates.

**Tab behaviors**

* Hover preview (sprite, node doc, hotkeys).
* Drag from Library/Assets to Canvas/Inspector fields.

---

## D. Right Inspector (Context)

**Header**: Selected object(s) name, breadcrumbs (Map ▸ Region ▸ Node)

**Sections** (auto‑collapsible, remember state per type)

1. **Properties** (schema‑driven forms; validation inline)
2. **Links/Refs** (outgoing/incoming; navigate with ⇧↩)
3. **Metadata** (id, tags, version, CRC)
4. **Docs** (auto from schemars; examples; constraints)
5. **History** (recent edits; revert chunk)

**Inline validation states**

* Error (red): blocks save; shows rule.
* Warning (amber): allowed but flagged (perf/hotfix).
* Info (blue): doc/help.

---

## E. Bottom Bar (Timeline, Telemetry, Validation, Console)

**Timeline**

* Tick scrubber with bookmarks; record/play; compare A/B replay.

**Telemetry panel** (switchable cards)

* Tick time, entities, path nodes expanded, FoW tiles touched, grid tiles/emitters updated.
* Per‑stage spans; CSV export.

**Validation**

* Schema errors (file ↦ key path), graph DAG cycles, budget overruns (influence), nondeterminism alerts.

**Console**

* Command log: `tick, player, action, params` (filterable, copyable to fixture)

**Hash status**

* World / Visual (FoW/Influence) / Tech queue hash, comparison vs golden.

---

## F. Center Work Area — Modes

### F1. Map Builder Mode

```
┌────────────────────────────── Viewport / Terrain Canvas ─────────────────────┐
│ Tool HUD: [Select V] [Paint Terrain] [Place Resource] [Place Spawn] [Pathing] │
│         [FoW Sensor] [Hazard] [Emitter] [Region] [Measure] [Ping]             │
│ Overlay toggles (top‑right): Grid ▢  Path ▢  FoW ▣  Influence ▣  Nav ▢        │
│ Minimap (bottom‑right): □ with FoW & pings                                    │
└───────────────────────────────────────────────────────────────────────────────┘
```

**Panels (dock left/right of canvas)**

* **Terrain**: brush, size, falloff, texture set, height ramp tools.
* **Pathing**: passability paint, footprint preview.
* **Resources**: node type (kelp/ore/flux), yield, regen, radius.
* **Spawns/Regions**: team slots, script triggers (events/conds/actions lite).
* **FoW/Sensors**: radius, cone, elevation bonus; memory TTL.
* **Hazards**: type, schedule, deterministic seed.
* **Emitters**: layer, shape, strength, falloff, duration.

**Inspector (right)**

* **Selected tile(s)/object** properties; numeric with Q16.16 hints.
* Ramp/Cliff tags (editable), auto‑bake preview.

**Hotkeys**

* 1 Select, 2 Terrain, 3 Resource, 4 Spawn, 5 Pathing, 6 Sensor, 7 Hazard, 8 Emitter.
* G grid, V FoW, I Influence, N Navmesh; Z undo, Y redo; H toggle hashes.

---

### F2. Data Graph Mode (Units/Weapons/Tech as a unified data model)

```
┌──────────── Graph Canvas (nodes as data records; edges = references) ─────────┐
│ [Unit]──weapon──>[Weapon]──projectile──>[Projectile]                           │
│    └─abilities→[AbilityRef]                                                    │
│ [TechNode] requires → [TechNode]                                              │
│                                                                              │
│ Search & Create (⌘K): "shield hp" → filter nodes, create from template        │
└───────────────────────────────────────────────────────────────────────────────┘
```

**Left Library**

* Categories: Units, Weapons, Projectiles, Abilities, Upgrades, Tech, Emitters.
* Templates: "Mover Small", "Beam Weapon", "Shield Upgrade (tags‑only)".

**Inspector**

* Schema‑driven forms, refs pickers, inline doc (hover question icon).
* Cross‑refs panel (incoming links) with jump.

**Graph UX**

* Pan/zoom; align/snap; auto‑layout suggestions; reveal refs.
* Multi‑select edit; batch tag operations.

---

### F3. Effect Graph (FEG) Mode (abilities & upgrades)

```
┌──────────── Blueprint‑style Node Graph ───────────────────────────────────────┐
│ [OnCast]→[SelectArea]→[SpawnEmitter]→[PlayVfx]                                │
│             │                 └→[ApplyStatus Shield]                          │
│             └→[ForEach Units]→[ApplyDamage]→[Branch (hp<thr)]→[Knockback]     │
└───────────────────────────────────────────────────────────────────────────────┘
```

**Node palette**

* Selectors, Filters, ApplyDamage, AddStatus, SpawnEmitter/Projectile,
  CreateHazard, PlayVfx/Sfx, Branch, ForEach (bounded), EmitEvent.

**SimExpr editor**

* Inline expressions with Q16.16 preview, clamps, test inputs.

**Validation**

* Step budget, no loops, deterministic randomness = disallowed here (use RNG events upstream if ever).

**Testing**

* Right‑click node → "Run Subgraph" at tick N with fixture; compare event hash.

---

### F4. AI Graph Mode (Behavior Trees)

```
┌──────────── Behavior Tree Canvas ─────────────────────────────────────────────┐
│ [Selector]                                                                    │
│  ├─[Sequence: Opening]→[BuildOrder A]                                         │
│  ├─[Condition: UnderAttack]→[Retreat]                                         │
│  └─[ContestMid]                                                                │
└───────────────────────────────────────────────────────────────────────────────┘
```

**Nodes**: Selector, Sequence, Condition(Action), WaitTicks, IssueOrder, QueryFoW/Influence.

**Fixtures**: enemy comp, map S/M/L, resource rates. Run 100 autoskirmishes, show win‑rate band.

---

### F5. Test / Sim Mode

```
┌────────────────────────────── Runtime View ───────────────────────────────────┐
│ Live sim @ fixed tick: play/pause, step, bookmarks                            │
│ Overlays: FoW heat, Influence layers (Sum/Max), Path debug, Projectile rays    │
│ A/B: Left = golden, Right = current; drift indicator (hash match/mismatch)     │
└───────────────────────────────────────────────────────────────────────────────┘
```

**Panels**

* **Replay Manager**: load/save, checkpoints every N ticks, diff hashes.
* **Perf**: per‑stage breakdown; CSV export.
* **Events**: stream view with filters (combat, tech, ai, orders).

---

## G. Asset Atlas Manager

* **Sprites**: 4‑frame animations, 8‑dir; pivot metadata; packing presets.
* **Icons**: ability/upgrade atlas with logical IDs.
* **Audio**: SFX list with tags; volume ducking groups.
* Drag‑drop to Inspector fields, live preview on canvas.

---

## H. Validation & Determinism Aids

* **Hash Strip** (top bar): World / Visual / Tech — green=match, amber=unknown, red=drift.
* **Determinism Lint**: flags any float paths, nondeterministic iteration, unstable RNG.
* **Golden Runner**: button to execute predefined scenarios; results pinned in timeline.

---

## I. Hot‑Reload Workflow

1. Edit RON/YAML → autosave (local history chunk).
2. Schema validate → if OK, apply to running sim without reset.
3. If structure‑changing (map bake), soft reset affected systems only (FoW/Grid/Path recompute with stamp).
4. Update hashes; if mismatch, offer diff tooling.

---

## J. Keyboard Map (essentials)

* ⌘K: Global search / create
* Space: Play/Pause sim; . Step
* Z / Y: Undo / Redo
* 1..8: Tool slots (Map mode)
* G/V/I/N: Grid / FoW / Influence / Nav overlays
* F: Focus selection; ⌘F: Find in graph
* H: Toggle hash bar; L: Toggle layers

---

## K. Theming & Accessibility

* **Theme**: Bright default (high‑contrast), optional dark.
* **Color‑blind safe** layers; user‑selectable palettes for influence.
* **Scalable UI**: 90–130% scale presets.

---

## L. Screen Variants

* **Single‑screen** (laptop): stacked panels; inspector auto‑collapse.
* **Dual‑screen**: undock inspector/telemetry to 2nd monitor.
* **Ultra‑wide**: side‑by‑side A/B sim + editor.

---

## M. File/Panel Mapping to Code

* `frontide_editor/app_shell/*` — top/bottom bars, docking, theming.
* `frontide_editor/modes/map/*` — terrain, pathing, sensors, emitters.
* `frontide_editor/modes/data_graph/*` — node canvas, refs, inspector schemas.
* `frontide_editor/modes/feg/*` — blueprint graph, SimExpr editor, validators.
* `frontide_editor/modes/ai/*` — BT canvas, fixtures, autoskirmish runner.
* `frontide_editor/modes/sim/*` — replay loader, A/B compare, overlays.
* `frontide_editor/panels/assets/*` — atlas manager, previews.
* `frontide_editor/panels/telemetry/*` — perf charts, CSV export.
* `frontide_editor/common/validation/*` — schema, determinism lint, hash bar.

---

## N. Next Steps (visual)

* Wireframe → interactive prototype (clickable hotspots).
* Define component library (buttons, chips, tabs, dock panels) with spacing tokens.
* Produce icon set for tools (terrain/emitters/fow/path/etc.).
* Draft empty‑states and error overlays (schema error, hash mismatch).
