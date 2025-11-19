use std::collections::HashMap;

use bevy::{ecs::schedule::common_conditions::resource_exists, prelude::*};
use frontide_fow::{FogOfWarState, FogTileState};

#[derive(Clone, Copy)]
pub enum MinimapAnchor {
    BottomRight,
    BottomLeft,
    TopRight,
    TopLeft,
}

impl Default for MinimapAnchor {
    fn default() -> Self {
        Self::BottomRight
    }
}

#[derive(Resource, Clone)]
pub struct MinimapConfig {
    pub world_min: Vec2,
    pub world_max: Vec2,
    pub tile_size: f32,
    pub map_width: u32,
    pub map_height: u32,
    pub perspective: Option<usize>,
    pub size: Vec2,
    pub anchor: MinimapAnchor,
    pub background_color: Color,
    pub border_color: Color,
}

impl Default for MinimapConfig {
    fn default() -> Self {
        Self {
            world_min: Vec2::new(0.0, 0.0),
            world_max: Vec2::new(1.0, 1.0),
            tile_size: 1.0,
            map_width: 1,
            map_height: 1,
            perspective: Some(0),
            size: Vec2::new(180.0, 180.0),
            anchor: MinimapAnchor::BottomRight,
            background_color: Color::srgba(0.05, 0.07, 0.12, 0.85),
            border_color: Color::srgba(0.3, 0.4, 0.6, 0.95),
        }
    }
}

#[derive(Resource, Clone, Copy, Debug)]
pub struct MinimapRoot(pub Entity);

#[derive(Resource, Default)]
struct MinimapState {
    markers: HashMap<Entity, Entity>,
}

#[derive(Component)]
struct MinimapMarker;

#[derive(Component, Clone, Copy)]
pub struct MinimapTracked {
    pub color: Color,
    pub size: f32,
    pub show_when_hidden: bool,
}

impl MinimapTracked {
    pub fn new(color: Color, size: f32) -> Self {
        Self {
            color,
            size,
            show_when_hidden: false,
        }
    }

    pub fn show_when_hidden(mut self, enabled: bool) -> Self {
        self.show_when_hidden = enabled;
        self
    }
}

pub struct FrontideMinimapPlugin;

impl Plugin for FrontideMinimapPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MinimapState>()
            .add_systems(
                Update,
                spawn_minimap_root.run_if(resource_exists::<MinimapConfig>),
            )
            .add_systems(Update, sync_minimap_markers);
    }
}

fn spawn_minimap_root(
    mut commands: Commands,
    config: Res<MinimapConfig>,
    existing: Option<Res<MinimapRoot>>,
) {
    if existing.is_some() {
        return;
    }

    let mut style = Style {
        position_type: PositionType::Absolute,
        width: Val::Px(config.size.x),
        height: Val::Px(config.size.y),
        border: UiRect::all(Val::Px(1.0)),
        ..default()
    };

    const MARGIN: f32 = 16.0;
    match config.anchor {
        MinimapAnchor::BottomRight => {
            style.right = Val::Px(MARGIN);
            style.bottom = Val::Px(MARGIN);
        }
        MinimapAnchor::BottomLeft => {
            style.left = Val::Px(MARGIN);
            style.bottom = Val::Px(MARGIN);
        }
        MinimapAnchor::TopRight => {
            style.right = Val::Px(MARGIN);
            style.top = Val::Px(MARGIN);
        }
        MinimapAnchor::TopLeft => {
            style.left = Val::Px(MARGIN);
            style.top = Val::Px(MARGIN);
        }
    }

    let root = commands
        .spawn(NodeBundle {
            style,
            background_color: BackgroundColor(config.background_color),
            border_color: BorderColor(config.border_color),
            ..default()
        })
        .id();

    commands.insert_resource(MinimapRoot(root));
}

fn sync_minimap_markers(
    mut commands: Commands,
    config: Option<Res<MinimapConfig>>,
    root: Option<Res<MinimapRoot>>,
    mut state: ResMut<MinimapState>,
    tracked_query: Query<(Entity, &GlobalTransform, &MinimapTracked)>,
    mut marker_query: Query<(&mut Style, &mut BackgroundColor), With<MinimapMarker>>,
    fog: Option<Res<FogOfWarState>>,
) {
    let config = match config {
        Some(config) => config,
        None => return,
    };
    let root = match root {
        Some(root) => root.0,
        None => return,
    };

    let mut observed: HashMap<Entity, ()> = HashMap::new();

    let world_size = config.world_max - config.world_min;
    let width = world_size.x.max(f32::EPSILON);
    let height = world_size.y.max(f32::EPSILON);

    for (entity, transform, tracked) in tracked_query.iter() {
        observed.insert(entity, ());

        let marker_entity = if let Some(existing) = state.markers.get(&entity) {
            *existing
        } else {
            let marker = commands
                .spawn((
                    NodeBundle {
                        style: Style {
                            position_type: PositionType::Absolute,
                            width: Val::Px(tracked.size),
                            height: Val::Px(tracked.size),
                            ..default()
                        },
                        background_color: BackgroundColor(tracked.color),
                        ..default()
                    },
                    MinimapMarker,
                ))
                .id();
            commands.entity(root).add_child(marker);
            state.markers.insert(entity, marker);
            marker
        };

        if let Ok((mut style, mut background)) = marker_query.get_mut(marker_entity) {
            let world_pos = transform.translation().truncate();
            let normalized_x = ((world_pos.x - config.world_min.x) / width).clamp(0.0, 1.0);
            let normalized_y = ((world_pos.y - config.world_min.y) / height).clamp(0.0, 1.0);

            let pixel_x = normalized_x * config.size.x;
            let pixel_y = normalized_y * config.size.y;

            style.left = Val::Px(pixel_x - tracked.size * 0.5);
            style.bottom = Val::Px(pixel_y - tracked.size * 0.5);
            style.width = Val::Px(tracked.size);
            style.height = Val::Px(tracked.size);

            let mut color = tracked.color;
            if let (Some(fog_state), Some(perspective)) = (fog.as_ref(), config.perspective) {
                let tile_size = config.tile_size.max(f32::EPSILON);
                let mut tile_x = ((world_pos.x - config.world_min.x) / tile_size).floor() as i32;
                let mut tile_y = ((world_pos.y - config.world_min.y) / tile_size).floor() as i32;
                tile_x = tile_x.clamp(0, config.map_width as i32 - 1);
                tile_y = tile_y.clamp(0, config.map_height as i32 - 1);
                let state = fog_state.tile_state(perspective, tile_x as u32, tile_y as u32);
                match state {
                    FogTileState::Visible => {}
                    FogTileState::Memory => {
                        color = adjust_alpha(color, 0.5);
                    }
                    FogTileState::Hidden => {
                        if tracked.show_when_hidden {
                            color = adjust_alpha(color, 0.2);
                        } else {
                            color = adjust_alpha(color, 0.0);
                        }
                    }
                }
            }

            background.0 = color;
        }
    }

    let mut to_remove = Vec::new();
    for (tracked, marker) in state.markers.iter() {
        if !observed.contains_key(tracked) {
            commands.entity(*marker).despawn_recursive();
            to_remove.push(*tracked);
        }
    }

    for entity in to_remove {
        state.markers.remove(&entity);
    }
}

fn adjust_alpha(color: Color, alpha: f32) -> Color {
    let srgb = color.to_srgba();
    Color::srgba(srgb.red, srgb.green, srgb.blue, alpha)
}
