# FRONTIDE Tower Defense — Isometric UI QA Checklist

## Build + Load
- ☐ `cargo run -p frontide_examples_tower_defense` launches without logs/warnings.
- ☐ Assets hot-load correctly from `frontide/examples/tower_defense/assets` (no purple checkerboards).
- ☐ Intro flyover plays once and releases camera control at the center frame.

## Camera & Navigation
- ☐ Mouse wheel cycles three zoom tiers with stable orthographic scale.
- ☐ `F1/F2/F3` snap to lanes A/B/C and `Space` recenters on the command core.
- ☐ WASD/arrow keys pan within clamped bounds (no visible voids).
- ☐ Edge cases: during flyover movement keys and zoom remain locked out.

## HUD & Readability
- ☐ Resource summary headline shows: Credits, Deck, Wave, Next Wave, Base Integrity.
- ☐ Lane rows update live with creep counts and integrity percentages.
- ☐ Telemetry row numbers remain deterministic when re-running the same replay.
- ☐ Controls row advertises camera + build commands (matches implemented inputs).

## In-World Overlays
- ☐ Hover ghost snaps to iso tiles, tinting teal for valid placements and red when blocked.
- ☐ Selection marker aligns with towers from the isometric angle.
- ☐ Health bars spawn on new creeps, stick through motion, and despawn with unit.
- ☐ Health fill shifts from green→amber→crimson at 60%/25% thresholds.

## Minimap & Telemetry
- ☐ Minimap matches iso world bounds; tower/creep pips align with playfield lanes.
- ☐ ResourceSummary data matches telemetry logs every 120 ticks.
- ☐ Wave preview text names the correct next wave and flags bosses.

## Determinism & Performance
- ☐ Running two local instances with identical input produces the same camera path and creep deaths tick-for-tick.
- ☐ No frame hitching when health bars spawn/animate (profile frame time < 4 ms on reference hardware).
- ☐ Screenshot golden at ticks 0, 180, 360 shows no diffs after formatting updates.

## Accessibility
- ☐ UI text/background contrast meets WCAG AA (≥ 4.5:1) at default zoom.
- ☐ Color-blind palette toggle (future) noted if ghost/health cues rely on hue-only.
- ☐ Font sizes readable at 1080p when window is scaled to 75% width.
