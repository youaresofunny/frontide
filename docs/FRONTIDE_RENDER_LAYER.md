# FRONTIDE Render Layer & Client Smoothness

This doc combines the former `client_smoothness` and `frontide_render_layer` roadmaps so the render
pipeline and NSNM smoothing efforts share a single source of truth. Use it when tuning the render
timeline, interpolation policies, HUD echo, or FRL example integrations.

## NSNM Client Smoothness Task List


Goal: keep the NSNM 20 Hz deterministic sim untouched while the client renderer feels fluid by layering a small render delay, interpolation, UI echo, and bounded catch-up.

## Architecture

- [x] Split sim vs. render schedules (fixed 20 Hz vs. per-frame) with a shared snapshot ring.
- [x] Maintain render delay (`RENDER_DELAY_TICKS` default 2; clamp 1‒4 based on jitter EMA).
- [x] Track `apply_head`/`render_head` ticks and enforce the render world never advances past `apply_head-1`.

> `FrontideRenderPlugin` now inserts a dedicated `RenderSchedule` after `Update` while `FixedSimSchedule`
> keeps deterministic gameplay. Example HUD systems (health bars, etc.) moved into this render pass
> and gate on `RenderHeadState` so they only run once the snapshot ring is populated.
> `RenderSettings` exposes `delay_ms`, `min_delay_ms`, and `max_delay_ms`; the delay controller re-reads
> those clamps every frame so jitter-driven adjustments cannot shrink past the configured window.
> `RenderHeadState` tracks both the latest ingested tick (`apply_head`) and the render cursor (`render_head`),
> and the timeline clamps its cursor to `apply_head-1` so the renderer never overtakes the authoritative head.

## Snapshot Ring & Interpolation

- [x] Capture authoritative snapshots each tick (transform, velocity, anim flags, key gameplay bits).
- [x] Store at least 32 snapshots in a ring with timestamps.
- [x] Implement render-frame interpolation (lerp/nlerp/Hermite) between tick `k` and `k+1`.
- [x] Clamp `t` and hold last sample if future frame missing; integrate idle animation drift.

> `RenderTimeline::compute_transform` and `compute_scalar` now fall back to `InterpMode::Hold` when a
> future frame is missing, so the render cursor never extrapolates past the snapshot ring. When that
> happens, animation states locally advance their normalized time at a slow idle rate to keep VFX
> alive until the next authoritative frame arrives.

## Dynamic Render Delay & Catch-up

- [x] Compute inter-arrival variance for `AuthFrame` stream (EMA).
- [x] Adjust render delay up when jitter spikes, decay back over time.
- [x] Implement temporary sim speed-up (≤1.5×) when delay exceeds threshold, capped in duration.

> `frontide_render::RenderDelayState` now lives next to the timeline, records authoritative frame
> arrivals, and nudges the render delay (50–200 ms clamp) toward a jitter-informed target each frame.
> `RenderTimeline::advance_render_time` keeps a render cursor that chases the delayed target; when
> actual delay exceeds `RenderSettings::catchup_threshold_ms`, it briefly increases playback speed
> (up to `catchup_max_speed`, default 1.5×) until the buffer shrinks.

## Visual-Only Prediction & UI Echo

- [x] Immediate command echo: UI/voice, path preview, build ghosts, AoE decals.
- [x] Weapon muzzle flash prefire stub that transitions to authoritative projectile.
- [x] Fade-out logic when authoritative order rejected.

> Tower Defense now flashes a HUD line for pending spend and injects alerts like “Queued Arrow at
> (4, -2)” the instant a build/upgrade/sell command is scheduled, while the existing build ghost
> keeps the path preview visible until the server confirms.
> Towers also emit a short-lived muzzle flash sprite when `tower_target_and_fire` spawns a projectile,
> driven by a `MuzzleFlashEvent` so the render layer shows anticipation before the authoritative hit
> lands. When the authority rejects a build command (insufficient credits / tile occupied), a
> `BuildRejectedEvent` now spawns a red fade-out decal over the tile so players see the denial instead
> of the ghost simply disappearing.

## Stall Handling

- [x] Gap detector: if frame gap >250 ms, raise subtle HUD network indicator.
- [x] Keep camera inertia and idle bobbing active during stalls.

> `frontide_render::RenderStallState` monitors the wall-clock gap between snapshots and exposes
> `is_stalled()` so the Tower Defense HUD can flip a gentle "Network: Stall" indicator whenever the
> stream pauses longer than `hard_resync_gap_ms` (default 250 ms). The Tower Defense camera now uses a
> damped spring (`integrate_camera_motion`) so pans have inertia, and an idle bobbing phase keeps the
> scene alive; when a stall is detected the bobbing amplitude increases to avoid a frozen feel.

## Optional Tiny Extrapolation

- [x] Guarded 10–20 ms positional extrapolation when entity is in “move” state and velocity known.
- [x] Ensure hermite blend removes artifacts when authoritative frame arrives; never extrapolate attacks/fog edges.

> Tower Defense snapshots now ship per-entity velocities plus a `moving` flag. The render timeline
> only extrapolates when that flag is set, capping to `RenderSettings::max_extrapolation_ms`
> (default 80 ms) so stationary towers never drift while creeps get a tiny dead-reckoning buffer.
> Hermite interpolation now blends between snapshots using the recorded velocities, eliminating
> pops when a fresh authoritative pose arrives after a short extrapolation run. Additional snapshot
> flags (`block_extrapolation`, `attacking`, `fow_edge`) ensure the timeline clamps to Hold whenever
> a unit is emerging from fog or in the middle of an attack animation.

## Animation, VFX, Camera Smoothing

- [x] Blend animation/VFX states with 100–200 ms windows driven by authoritative flags.
- [x] Critical damped camera spring to targets; selection box immediate draw.
- [x] Health bars/floating text lerp across snapshots.

> `InterpConfig::anim.crossfade_ms` now controls an automatic blend window (default 120 ms). The
> render layer keeps both the previous and new clips in `RenderAnimState`, gradually reducing
> `blend_weight` over the configured duration so visual FX driven from animation tags can fade
> cleanly. Tower Defense health bars now lerp toward the render-layer fraction in `update_health_bar_visuals`, using a per-root smoothed fraction, so the HUD transitions smoothly instead of snapping.
> The isometric camera now uses a critically damped spring that converges without overshoot and
> boosts its idle bob amplitude whenever `RenderStallState` reports a stall, keeping motion alive.
> Selection markers pull their position from the render timeline (falling back to authoritative
> transforms), so the highlight is drawn immediately yet stays perfectly aligned with interpolated
> towers.

## Testing & Telemetry

- [x] Visual continuity test under random loss/jitter (assert per-frame delta bounds, no pops).
- [x] Arrival jitter sweep verifying auto-delay hides stalls.
- [x] Camera stress test (rapid pan/zoom while packets delayed).
- [x] Extrapolation guard test (ensure no extrapolation for invalid states).
- [x] Telemetry: snapshot lag, render delay adjustments, catch-up duration counters.

> `frontide_render/tests/smoothness.rs` replays jittery streams and random packet loss, asserting
> per-frame delta bounds plus exercising the delay controller and extrapolation guards. Tower Defense
> camera tests verify the critically damped spring settles within 180 frames and responds to stall
> boosts. `RenderTimelineMetrics` now reports head lag ticks and catch-up frame/time counters, while
> `RenderDelayMetrics` exposes the number of delay adjustments plus the last target. These fields are
> logged via `RenderDebugSettings::log_metrics` so QA can monitor snapshot lag and auto-delay
> behaviour in the HUD/console.

## Integrations

- [x] Hook snapshot ring to NSNM client runtime (`poll_authoritative_frames`).
- [x] Expose render delay & jitter stats via HUD/console for QA tuning (via `RenderDebugSettings::log_metrics` metric logs).

## FRONTIDE Render Layer (FRL) — Task Plan


Goal: ship an engine-native render smoothing layer that consumes authoritative NSNM snapshots and delivers fluid visuals without breaking determinism.

## Crate layout

- `frontide_render_timeline`: timeline clock, render delay control, snapshot ring
- `frontide_render_interp`: interpolation/extrapolation policies (transform, scalar, anim)
- `frontide_render_bridge`: adapters from `frontide_sim_bridge` snapshots + entity mapping
- `frontide_render_debug`: optional HUD overlay, logging hooks

> Initially, these may live in a single crate (`frontide_render`); split once stable.

## Engine tasks

### 1. Timeline & Snapshot Ring

- [x] Implement `RenderTimeline` resource (delay ms, max extrapolation, jitter buffer, resync thresholds)
- [x] Create `SnapshotRing` storing a deque of `FrameSnapshot` keyed by `NetEntityId`
- [x] Wire ingestion path (`push_snapshot`) from `frontide_sim_bridge`
- [x] Expose metrics (ring fill %, delay ms, extrapolation time)

### 2. Interpolation / Extrapolation Policies

- [x] Define canonical snapshot channel types (`TransformSample`, scalar maps, animation state)
- [x] Provide policies:
  - [x] `TransformPolicy` (lerp, slerp, Hermite with velocity, teleport thresholds)
  - [x] `ScalarPolicy` (Step/Linear/Smoothstep, optional clamping)
  - [x] `AnimPolicy` (clip crossfade, desync tolerance)
- [x] Optional small extrapolation (≤20 ms) with guards

> `InterpConfig` exposes `transform`, `scalar_defaults`, and `anim` policies per entity. The
> animation policy now carries a configurable crossfade window so clip transitions can blend without
> adding bespoke easing logic to each example.

### 3. Bevy Integration Plugin

- [x] Create `FrontideRenderPlugin` configuring render timeline resources and systems
- [x] Components:
  - [x] `RenderProxy { net_id }`
  - [x] `RenderTransform` tag (drive `Transform`)
  - [x] `InterpConfig` per entity (policies per channel)
- [x] Systems (run in `RenderSchedule` after `Update`):
  - [x] `ingest_snapshots_system`
  - [x] `reconcile_entities_system` (spawn/despawn render proxies)
  - [x] `apply_interp_transforms_system`
  - [x] `apply_interp_scalars_system`
  - [x] `apply_anim_system`
  - [x] `debug_overlay_system` (feature-gated)
- [x] Create `SimBridgeSource` adapter consuming `frontide_sim_bridge` FIFO

> The plugin initializes a dedicated `RenderSchedule`, inserts it after Bevy `Update`, and runs the
> entire render-only pipeline there so simulation code stays in `FixedSimSchedule`. Networking hooks
> push snapshots through the `enqueue_sim_snapshot` helper, and `RenderHeadState` exposes both the
> authoritative head and the render cursor for HUD gating.

### 4. Debug & Telemetry

- [x] Feature `render_debug` with HUD overlay (egui) showing:
  - sim tick, render time, delay target
  - ring fill %, extrap ms, per-entity mode (interp/extrap)
- [x] `render_tracing` logs for delay adjustments / resyncs

> `RenderDebugSettings` toggles both the egui overlay (behind the `render_debug_overlay` feature) and
> structured log output. When `log_metrics` is enabled the plugin emits per-frame metrics that
> capture delay targets, jitter EMA, head lag, and catch-up durations so QA sessions can trace render
> behaviour deterministically.

### 5. Example Integration

- [x] Update `frontide/examples/tower_defense`:
  - [x] Add render plugin alongside NSNM runtime
  - [x] Tag units with proxy/interp components
  - [x] Add toggle between raw mode and FRL (e.g. F1/F2/F3)
- [x] Provide simple mapping for health bars, selection rings using scalar channels

> The tower defense client now drives render HUD systems from `RenderSchedule`, uses `RenderProxy`
> for creeps/towers, exposes `F1/F2` toggles between raw and smoothed rendering, and wires HUD
> elements (health bars, selection marker) to interpolated scalars and transforms.

### 6. Documentation & Tests

- [x] Document API in `docs/FRONTIDE_RENDER_LAYER.md` (implementation notes + usage)
- [x] Add README for `frontide_render`
- [x] Add automated tests:
  - [x] Jitter replay (assert transform deltas bounded)
  - [x] Gap handling (extrap capped, resync works)
  - [x] Teleport detection triggers snap
- [x] Ensure plugin compiles on Bevy 0.14, works without altering sim determinism

> `frontide/render/README.md` documents the plugin surface, and `tests/smoothness.rs` covers jitter
> bounds, delay adjustments, gap handling, extrapolation guards, and teleport snap detection. The
> crate is wired into the workspace CI/test flow alongside `render_replay.rs`.

## Acceptance Criteria

- Render delay defaults (≈120 ms) hide 40 ms jitter without pops
- Extrapolation limited to ≤80 ms then freezes; resyncs smoothly when data returns
- Switching FRL off/on does not desync sim or crash client
- Buffer fill remains stable (30–70%) under nominal conditions
- Example demo showcases smooth motion vs. raw mode

## Future Extensions (post-v1)

- `frontide_render_prediction`: visual-only dead reckoning + correction
- `frontide_render_fx`: spline trails, hit reactions driven from snapshot scalars
- `frontide_render_nav`: debugging overlays (paths, avoidance cones, FOW fringe)
