# FRONTIDE Tower Defense — Isometric Style Brief

## Vision Snapshot
- **Goal**: Make the tower defense example read like a shipped RTS slice from an isometric angle while staying within deterministic FRONTIDE constraints.
- **Mood Board Keywords**: resilient frontier outpost, dusk-lit ridgelines, luminous conduits, brass-and-cerulean faction accents.
- **Skill Axes**: clarity for macro lane reads (Field), responsive hero/tower focus cues (Hero), and tempo-aligned wave telegraphs (Economy).

## Camera & Scene Composition
- Fixed 3/4 tilt (`~54°` pitch, `35°` yaw) that keeps all lanes legible without rotating the map.
- Three zoom tiers tied to deterministic steps (close micro, default control, macro preview); easing uses SimNum curves.
- Edge-pan at the same tilt to reveal flanks; quick-jump shortcuts focus the highest-pressure lane.
- Intro flyover: spline through spawn, choke, core, ending on default framing; duration 90 fixed ticks.

## Lighting & Atmosphere
- Single directional key light (late-sun amber) with opposite cool fill baked into ambient term.
- Low-intensity volumetric fog for depth; parameters locked in docs to keep renders deterministic.
- Static sky dome texture (512²) showing distant storm fronts; no animated sky to preserve determinism.
- Shadow cascades tuned for the isometric angle (primary cascade hugging the play area).

## Environment Kit
- Modular ground tiles: 4×4 SimNum units, bevelled edges, normal-mapped trims for lane separation.
- Cliff and ramp pieces sharing a 1024² palette atlas; combine warm rock with cool metal insets.
- Path markers: inlay strips emitting low-intensity teal, pulsing on wave start (animation steps in ticks).
- Props: tower bases, control pylons, barricades; keep silhouettes readable from the tilt.

## Towers & Units
- Towers: tiered chassis with upgrade sockets; each upgrade adds silhouette height toward the camera.
- Enemies: three body plans (skirmisher, bruiser, flyer) with faction accent lights on top planes.
- LOD policy: LOD0 for <15 SimNum distance, LOD1 simplified meshes, billboards beyond 40 SimNum.
- Export pipeline: Blender → glTF 2.0; apply `frontide_isometric_export.gltf` preset (triangulate, +Y up, 0.01 scale, embedded textures).

## HUD Language
- **Top-left**: resource panel (energy, cores) with tick-synced gain readouts.
- **Right side vertical**: wave timeline showing current/next wave comps and countdown; highlight tempo spikes.
- **Bottom bar**: build deck with silhouette previews, upgrade status, tooltips on hover using deterministic tween (enter = 6 ticks, exit = 6 ticks).
- **Floating overlays**: depth-aware health bars offset toward camera; targeting markers anchored to SimNum positions.
- Color coding: resources gold/bronze, defensive cues teal, enemy warnings crimson.

## Interaction & Feedback
- Placement preview grid conforming to terrain using snapped SimNum heights; invalid tiles glow red, valid tiles cyan.
- Deterministic animation library (SimNum tween curves) for HUD transitions, wave banners, upgrade popups.
- Combat feedback: projectile trails with layered quads facing camera tilt, impact decals aligned to surface normal, and screen-space damage indicator pointing toward breach lane.
- Audio cues triggered via DeterministicRng stream IDs; share same seeds for hit, build, and wave events.

## Narrative Shell
- Mission briefing overlay (pre-wave) in isometric freeze frame with callouts over lanes.
- Wave start banners sliding from screen edge at 12-tick entry, strobing accent stripes matching faction palette.
- Victory/defeat sequences: camera pulls back 12 SimNum, letterboxing fades in, text overlay uses SimNum fade.

## Accessibility & QA Notes
- Ensure UI text meets WCAG AA contrast against background panels.
- Provide colorblind-friendly accent alternatives (swap teal/crimson for blue/orange toggle).
- Document deterministic repro steps: load example, run 300 ticks, capture screenshots at reference camera states using automation.
- Maintain `docs/checklists/tower_defense_ui.md` alongside this brief for validation after each major change.
