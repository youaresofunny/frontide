use bevy::prelude::Vec2;
use frontide_core::{SimNum, SimVec2};

use crate::constants::{ISO_HALF_HEIGHT, ISO_HALF_WIDTH, MAX_X, MAX_Y};

pub(crate) fn iso_from_grid_coords(grid_x: f32, grid_y: f32) -> Vec2 {
    Vec2::new(
        (grid_x - grid_y) * ISO_HALF_WIDTH,
        (grid_x + grid_y) * ISO_HALF_HEIGHT,
    )
}

pub(crate) fn iso_from_tile(tile: (i32, i32)) -> Vec2 {
    iso_from_grid_coords(tile.0 as f32, tile.1 as f32)
}

pub(crate) fn iso_from_sim(position: SimVec2) -> Vec2 {
    iso_from_grid_coords(position.x.to_num::<f32>(), position.y.to_num::<f32>())
}

pub(crate) fn iso_to_grid(position: Vec2) -> Vec2 {
    let x = (position.x / ISO_HALF_WIDTH + position.y / ISO_HALF_HEIGHT) * 0.5;
    let y = (position.y / ISO_HALF_HEIGHT - position.x / ISO_HALF_WIDTH) * 0.5;
    Vec2::new(x, y)
}

pub(crate) fn snap_to_grid(position: Vec2) -> (i32, i32) {
    let grid = iso_to_grid(position);
    (grid.x.round() as i32, grid.y.round() as i32)
}

pub(crate) fn is_inside_bounds((x, y): (i32, i32)) -> bool {
    x >= 0 && x <= MAX_X && y >= -MAX_Y && y <= MAX_Y
}

pub(crate) fn projectile_travel_ticks(distance_sq: SimNum, speed: SimNum) -> u32 {
    if speed <= SimNum::from_num(0) {
        return 1;
    }
    let distance = distance_sq.sqrt();
    let ticks = distance / speed;
    ticks.ceil().to_num::<u32>().max(1)
}

pub(crate) fn build_lane_routes() -> Vec<Vec<(i32, i32)>> {
    vec![
        vec![
            (0, 1),
            (4, 1),
            (8, 2),
            (12, 1),
            (16, 2),
            (20, 1),
            (24, 1),
            (28, 1),
        ],
        vec![
            (0, 0),
            (4, 0),
            (8, 0),
            (12, 0),
            (16, 0),
            (20, 0),
            (24, 0),
            (28, 0),
        ],
        vec![
            (0, -1),
            (4, -1),
            (8, -2),
            (12, -1),
            (16, -2),
            (20, -1),
            (24, -1),
            (28, -1),
        ],
    ]
}

pub(crate) fn collect_path_tiles(points: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut tiles = Vec::new();
    for window in points.windows(2) {
        if let [start, end] = window {
            tiles.extend(segment_tiles(*start, *end));
        }
    }
    tiles
}

pub(crate) fn segment_tiles(start: (i32, i32), end: (i32, i32)) -> Vec<(i32, i32)> {
    let mut tiles = Vec::new();
    let mut current = start;
    tiles.push(current);
    while current != end {
        let dx = (end.0 - current.0).signum();
        let dy = (end.1 - current.1).signum();
        current = (current.0 + dx, current.1 + dy);
        tiles.push(current);
    }
    tiles
}
