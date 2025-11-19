//! FRONTIDE I/O utilities for deterministic map assets and derived bakes.

pub mod bake;
pub mod generator;
pub mod map;

pub use bake::{bake_layers, CoverCell, CoverGrid, FoWGrid, NavCell, NavGrid};
pub use generator::{generate_map, MapGeneratorConfig};
pub use map::{
    MapData, MapDecodeError, MapEncodeError, MapHeader, MapValidationError, ResourceCell,
    ResourceKind, MAP_MAGIC, MAP_VERSION,
};
