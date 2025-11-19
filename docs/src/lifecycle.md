# Lifecycle Status & Stat Modifiers

_Work log for F10 tasks._

## Planned work

### 1. Status stacking & periodic hooks → stat modifiers
- Extend `frontide_status` so `StatusSpec` emits stat modifiers through
  `StatModifiers` with deterministic stacking (Refresh/StackAdd/Ignore) and
  periodic ticks that align with stat recompute.
- Ensure Tidebound bootstrap statuses (`dot_flat`, `hero_cast`) use the new
  pipeline and interact with `StatsDirty` correctly.
- Document how periodic ticks enqueue damage/events without double-applying
  modifiers.

### 2. Stat recompute dirty bit + perf benches
- Audit `StatsDirty` usage; only mark dirty when modifiers actually change.
- Add micro benchmarks (e.g., 1k entities) to capture recompute cost and record
  baseline numbers.

### 3. Movement/combat integration + replay hashes
- Verify final stat outputs feed movement (path/cadence) and combat (damage,
  projectile cadence) systems.
- Refresh replay goldens and hash expectations after stat changes.

## Progress

- Status mods now update StatModifiers via upsert without redundant dirty flips.
- Stat recompute benchmark (`cargo bench -p frontide_stats`) captures recompute cost on 1k entities.
- Determinism log hashes include FinalStats, keeping replay goldens aligned.

## Notes
- `StatusSpec::stat_mods` currently pushes templates directly; stacking rules
  must remove previous entries using the same source ID.
- Terrain slows already use stat modifiers; ensure new stacking code reuses the
  existing helper.
- Periodic DOT (1 tick) should rely on `StatusPeriodicEvent`; the recompute pass
  should only mark dirty when the periodic effect alters stats.
