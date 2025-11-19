use bevy::prelude::*;

use crate::components::{IntroFlyover, IsoCameraState};

pub(crate) fn drive_intro_flyover(
    mut flyover: ResMut<IntroFlyover>,
    mut camera_state: ResMut<IsoCameraState>,
) {
    if !flyover.active {
        return;
    }
    if flyover.segments.len() < 2 {
        flyover.active = false;
        return;
    }

    if flyover.current_index >= flyover.segments.len() - 1 {
        flyover.active = false;
        if let Some(final_target) = flyover.segments.last().copied() {
            camera_state.snap_to(final_target);
        }
        return;
    }

    let start = flyover.segments[flyover.current_index];
    let end = flyover.segments[flyover.current_index + 1];
    let progress = flyover.tick_in_segment as f32 / flyover.ticks_per_segment as f32;
    let clamped = progress.clamp(0.0, 1.0);
    camera_state.target = start + (end - start) * clamped;

    flyover.tick_in_segment += 1;
    if flyover.tick_in_segment >= flyover.ticks_per_segment {
        flyover.tick_in_segment = 0;
        flyover.current_index += 1;
        camera_state.target = end;
        if flyover.current_index >= flyover.segments.len() - 1 {
            flyover.active = false;
            camera_state.snap_to(end);
        }
    }
}
