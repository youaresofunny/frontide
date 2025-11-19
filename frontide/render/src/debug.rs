use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts, EguiPlugin};

use crate::systems::RenderDebugSettings;
use crate::timeline::RenderTimeline;

/// Plugin that draws a small egui overlay with render timeline diagnostics.
pub struct RenderDebugPlugin;

impl Plugin for RenderDebugPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(EguiPlugin)
            .add_systems(Update, render_debug_overlay_system);
    }
}

fn render_debug_overlay_system(
    mut egui_ctx: EguiContexts,
    settings: Res<RenderDebugSettings>,
    timeline: Res<RenderTimeline>,
) {
    if !settings.show_overlay {
        return;
    }

    let metrics = timeline.metrics();
    egui::Window::new("Render Timeline")
        .default_pos(egui::pos2(12.0, 12.0))
        .resizable(false)
        .show(egui_ctx.ctx_mut(), |ui| {
            ui.label(format!("Latest tick: {}", metrics.latest_tick));
            ui.label(format!("Latest secs: {:.3}", metrics.latest_time_secs));
            ui.label(format!("Render secs: {:.3}", metrics.render_time_secs));
            ui.separator();
            ui.label(format!(
                "Buffer span: {:.3}s (fill {:.0}%)",
                metrics.buffer_span_secs,
                metrics.buffer_fill_ratio * 100.0
            ));
            ui.label(format!(
                "History budget: {:.3}s  (frames: {})",
                metrics.history_budget_secs, metrics.frame_count
            ));
            ui.separator();
            ui.label(format!("Delay: {} ms", metrics.delay_ms));
            ui.label(format!(
                "Max extrapolation: {} ms",
                metrics.max_extrapolation_ms
            ));
        });
}
