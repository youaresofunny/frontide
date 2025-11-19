use bevy::{
    prelude::*,
    render::{
        mesh::{Indices, Mesh},
        render_asset::RenderAssetUsages,
        render_resource::PrimitiveTopology,
    },
    sprite::{ColorMaterial, TextureAtlasLayout},
};

use crate::{
    components::{IsoTileAssets, TowerDefenseSprites},
    constants::{ISO_HALF_HEIGHT, ISO_HALF_WIDTH, TD_SPRITE_COLUMNS, TD_SPRITE_ROWS, TILE_PIXELS},
};

pub(crate) fn load_tower_defense_sprites(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut layouts: ResMut<Assets<TextureAtlasLayout>>,
) {
    let texture = asset_server.load("tower_defense_spritesheet.png");
    let layout = TextureAtlasLayout::from_grid(
        UVec2::splat(TILE_PIXELS as u32),
        TD_SPRITE_COLUMNS as u32,
        TD_SPRITE_ROWS as u32,
        None,
        None,
    );
    let layout_handle = layouts.add(layout);
    commands.insert_resource(TowerDefenseSprites {
        texture,
        layout: layout_handle,
    });
}

pub(crate) fn prepare_iso_tile_assets(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ColorMaterial>>,
) {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        vec![
            [0.0, ISO_HALF_HEIGHT, 0.0],
            [ISO_HALF_WIDTH, 0.0, 0.0],
            [0.0, -ISO_HALF_HEIGHT, 0.0],
            [-ISO_HALF_WIDTH, 0.0, 0.0],
        ],
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; 4]);
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_UV_0,
        vec![[0.5, 1.0], [1.0, 0.5], [0.5, 0.0], [0.0, 0.5]],
    );
    mesh.insert_indices(Indices::U32(vec![0, 1, 2, 0, 2, 3]));
    let mesh_handle = meshes.add(mesh);

    let background = materials.add(ColorMaterial::from(Color::srgba(0.04, 0.06, 0.09, 1.0)));
    let build = materials.add(ColorMaterial::from(Color::srgba(0.09, 0.14, 0.2, 0.96)));
    let road = materials.add(ColorMaterial::from(Color::srgba(0.16, 0.24, 0.32, 0.95)));
    let goal = materials.add(ColorMaterial::from(Color::srgba(0.85, 0.92, 1.0, 0.96)));

    commands.insert_resource(IsoTileAssets {
        mesh: mesh_handle,
        background,
        build,
        road,
        goal,
    });
}
