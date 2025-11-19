pub(crate) const TILE_PIXELS: f32 = 72.0;
pub(crate) const MAX_X: i32 = 28;
pub(crate) const MAX_Y: i32 = 8;
pub(crate) const INITIAL_RNG_SEED: u64 = 0xfeed_cafedead_beef;
pub(crate) const SIM_TICKS_PER_SECOND: i32 = 40;
pub(crate) const INTERMISSION_TICKS: u32 = (SIM_TICKS_PER_SECOND as u32 * 21) / 2;
pub(crate) const STARTING_CREDITS: i32 = 60;
pub(crate) const BASE_MAX_HP: i32 = 15;
pub(crate) const CAMERA_PAN_SPEED: f32 = 720.0;
pub(crate) const INTEREST_DIVISOR: i32 = 8;

pub(crate) const TD_SPRITE_COLUMNS: usize = 4;
pub(crate) const TD_SPRITE_ROWS: usize = 6;
pub(crate) const TD_ROW_PROJECTILES: usize = 4;
const fn atlas_index(row: usize, col: usize) -> usize {
    row * TD_SPRITE_COLUMNS + col
}

pub(crate) const PROJECTILE_ARROW_INDEX: usize = atlas_index(TD_ROW_PROJECTILES, 0);
pub(crate) const PROJECTILE_CANNON_INDEX: usize = atlas_index(TD_ROW_PROJECTILES, 1);
pub(crate) const PROJECTILE_FROST_INDEX: usize = atlas_index(TD_ROW_PROJECTILES, 2);
pub(crate) const PROJECTILE_NOVA_INDEX: usize = atlas_index(TD_ROW_PROJECTILES, 3);

pub(crate) const ISO_TILE_WIDTH: f32 = TILE_PIXELS;
pub(crate) const ISO_TILE_HEIGHT: f32 = TILE_PIXELS * 0.5;
pub(crate) const ISO_HALF_WIDTH: f32 = ISO_TILE_WIDTH * 0.5;
pub(crate) const ISO_HALF_HEIGHT: f32 = ISO_TILE_HEIGHT * 0.5;
pub(crate) const CAMERA_Z: f32 = 950.0;
pub(crate) const CAMERA_ZOOM_LEVELS: [f32; 3] = [1.2, 1.0, 0.82];
pub(crate) const INTRO_FLYOVER_SEGMENT_TICKS: u32 = (SIM_TICKS_PER_SECOND as u32 * 3) / 2;

pub(crate) const FROST_SLOW_STATUS_ID: &str = "td.slow";
pub(crate) const CREEP_GRAPH_ID: &str = "tower-defense-creep";
pub(crate) const CREEP_STATE_MARCHING: &str = "marching";
pub(crate) const CREEP_STATE_LEAKING: &str = "leaking";
pub(crate) const CREEP_STATE_DEFEATED: &str = "defeated";
pub(crate) const CREEP_GUARD_LEAKED: &str = "td:creep_leaked";
pub(crate) const CREEP_GUARD_DEAD: &str = "td:creep_dead";
