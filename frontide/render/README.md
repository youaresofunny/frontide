# FRONTIDE Render Layer

`frontide_render` provides the deterministic client interpolation plugin used by the
FRONTIDE examples. It ingests authoritative snapshots emitted by the NSNM runtime,
maintains a delayed render timeline, and applies interpolated transforms/scalars/
animation states to regular Bevy entities.

## Schedules & Resources

- `RenderSchedule` – inserted after Bevy `Update`. All render-only systems (ingestion,
  delay control, interpolation, debug logging) run here so gameplay systems in
  `FixedSimSchedule` stay deterministic.
- `RenderSettings` – runtime configuration for delay targets, extrapolation bounds,
  history depth, catch-up thresholds, and clamping behaviour. Hot-swappable at runtime.
- `SnapshotInbox` – FIFO of authoritative `FrameSnapshot`s pushed by the networking
  layer (`enqueue_snapshot` / `enqueue_sim_snapshot` helpers).
- `RenderTimeline` – snapshot ring plus render cursor; exposes sampling methods and
  metrics for HUD/logging.
- `RenderDelayState` / `RenderStallState` – track jitter/arrival gaps and update the
  target delay window automatically.
- `RenderHeadState` – records `apply_head` (latest ingested tick) and `render_head`
  (current cursor) so UI systems can gate themselves on snapshot availability.

## Components & Systems

- `RenderProxy { net_id }` – tags a Bevy entity with the network identifier so the
  timeline can look up matching snapshot samples.
- `RenderTransform`, `RenderScalarChannels`, `RenderAnimState` + optional `InterpConfig`
  opt an entity into transform/scalar/animation interpolation with per-channel policies.
- Core systems (run in `RenderSchedule`):
  1. `ingest_snapshots_system` – drains the inbox and pushes snapshots into the timeline.
  2. `adjust_render_delay_system` – nudges the delay target based on jitter EMA and
     updates `RenderSettings`.
  3. `advance_render_time_system` – chases the delayed playback cursor, applying
     bounded catch-up speed boosts.
  4. `reconcile_entities_system` – zeros out stale render channels when a snapshot
     stops referencing an entity.
  5. `apply_render_*` systems – sample transforms/scalars/anims and write them to Bevy
     components.
  6. `render_debug_metrics_system` (feature gated) – logs timeline metrics when
     `RenderDebugSettings::log_metrics` is enabled.

## Integration Tips

1. Add `FrontideRenderPlugin` to your Bevy `App` **after** the fixed sim plugins.
2. Push authoritative snapshots into the `SnapshotInbox` via `enqueue_snapshot` or
   `enqueue_sim_snapshot` when the networking layer emits `NetSnapshotReady`.
3. Tag any sim entities that should be smoothed with `RenderProxy` plus the relevant
   render components (`RenderTransform`, `RenderScalarChannels`, etc.).
4. For UI/HUD code that reads interpolated values every render frame, move the systems
   into `RenderSchedule` and add a run condition that checks `RenderHeadState.apply_head`
   to avoid running before the first snapshot arrives.
5. Optionally expose `RenderSettings` or `RenderDebugSettings` via input hotkeys to
   toggle between raw vs. smoothed rendering during development.

See `frontide/examples/tower_defense` for a full integration, including render-mode
hotkeys, HUD indicators, and render-delay debugging output.
