use crate::map::{MapData, ResourceCell};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavCell {
    Blocked,
    Footprint(u8),
}

impl NavCell {
    pub fn from_passability(value: u8) -> Self {
        match value {
            0 => NavCell::Blocked,
            1 => NavCell::Footprint(1),
            2 => NavCell::Footprint(2),
            3..=u8::MAX => NavCell::Footprint(3),
        }
    }

    pub fn allows(&self, footprint_level: u8) -> bool {
        match self {
            NavCell::Blocked => false,
            NavCell::Footprint(level) => *level >= footprint_level,
        }
    }

    pub fn footprint_level(&self) -> Option<u8> {
        match self {
            NavCell::Blocked => None,
            NavCell::Footprint(level) => Some(*level),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavGrid {
    width: u32,
    height: u32,
    tiles: Vec<NavCell>,
}

impl NavGrid {
    pub fn new(width: u32, height: u32, tiles: Vec<NavCell>) -> Self {
        Self {
            width,
            height,
            tiles,
        }
    }

    pub fn tiles(&self) -> &[NavCell] {
        &self.tiles
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn get(&self, x: u32, y: u32) -> Option<NavCell> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y * self.width + x) as usize;
        self.tiles.get(idx).copied()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoWGrid {
    width: u32,
    height: u32,
    /// Fog weight per tile (0 = clear, higher = denser fog).
    weights: Vec<u8>,
    /// Ramp tag mask (1 = ramp tile).
    ramp_mask: Vec<u8>,
    /// Cliff tag mask (1 = cliff tile).
    cliff_mask: Vec<u8>,
}

impl FoWGrid {
    pub fn new(width: u32, height: u32, weights: Vec<u8>) -> Self {
        let tile_count = (width * height) as usize;
        Self::with_tags(
            width,
            height,
            weights,
            vec![0; tile_count],
            vec![0; tile_count],
        )
    }

    pub fn with_tags(
        width: u32,
        height: u32,
        weights: Vec<u8>,
        ramp_mask: Vec<u8>,
        cliff_mask: Vec<u8>,
    ) -> Self {
        let tile_count = (width * height) as usize;
        assert_eq!(weights.len(), tile_count, "FoWGrid weights length mismatch");
        assert_eq!(
            ramp_mask.len(),
            tile_count,
            "FoWGrid ramp mask length mismatch"
        );
        assert_eq!(
            cliff_mask.len(),
            tile_count,
            "FoWGrid cliff mask length mismatch"
        );
        Self {
            width,
            height,
            weights,
            ramp_mask,
            cliff_mask,
        }
    }

    pub fn weights(&self) -> &[u8] {
        &self.weights
    }

    pub fn ramp_mask(&self) -> &[u8] {
        &self.ramp_mask
    }

    pub fn cliff_mask(&self) -> &[u8] {
        &self.cliff_mask
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn get(&self, x: u32, y: u32) -> Option<u8> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y * self.width + x) as usize;
        self.weights.get(idx).copied()
    }
}

const RAMP_DIFF_MAX: i32 = 2;
const CLIFF_DIFF_MIN: i32 = 5;

fn compute_ramp_mask(width: u32, height: u32, heights: &[u8]) -> Vec<u8> {
    let mut mask = vec![0u8; (width * height) as usize];
    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) as usize;
            let base = heights[idx] as i32;
            let mut is_ramp = false;
            for (dx, dy) in [(1i32, 0), (-1, 0), (0, 1), (0, -1)] {
                let nx = x as i32 + dx;
                let ny = y as i32 + dy;
                if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 {
                    continue;
                }
                let neighbor_idx = (ny as u32 * width + nx as u32) as usize;
                let diff = (heights[neighbor_idx] as i32 - base).abs();
                if diff > 0 && diff <= RAMP_DIFF_MAX {
                    is_ramp = true;
                    break;
                }
            }
            if is_ramp {
                mask[idx] = 1;
            }
        }
    }
    mask
}

fn compute_cliff_mask(width: u32, height: u32, heights: &[u8]) -> Vec<u8> {
    let mut mask = vec![0u8; (width * height) as usize];
    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) as usize;
            let base = heights[idx] as i32;
            let mut is_cliff = false;
            for (dx, dy) in [(1i32, 0), (-1, 0), (0, 1), (0, -1)] {
                let nx = x as i32 + dx;
                let ny = y as i32 + dy;
                if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 {
                    continue;
                }
                let neighbor_idx = (ny as u32 * width + nx as u32) as usize;
                let diff = (heights[neighbor_idx] as i32 - base).abs();
                if diff >= CLIFF_DIFF_MIN {
                    is_cliff = true;
                    break;
                }
            }
            if is_cliff {
                mask[idx] = 1;
            }
        }
    }
    mask
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverCell {
    Open,
    Resource,
    Hazard,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverGrid {
    width: u32,
    height: u32,
    tiles: Vec<CoverCell>,
}

impl CoverGrid {
    pub fn new(width: u32, height: u32, tiles: Vec<CoverCell>) -> Self {
        Self {
            width,
            height,
            tiles,
        }
    }

    pub fn tiles(&self) -> &[CoverCell] {
        &self.tiles
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn get(&self, x: u32, y: u32) -> Option<CoverCell> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y * self.width + x) as usize;
        self.tiles.get(idx).copied()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BakeOutput {
    pub nav: NavGrid,
    pub fow: FoWGrid,
    pub cover: CoverGrid,
}

pub fn bake_layers(map: &MapData) -> BakeOutput {
    let width = map.header.width;
    let height = map.header.height;
    let cell_count = map.header.cell_count();

    let nav_tiles = map
        .passability
        .iter()
        .map(|value| NavCell::from_passability(*value))
        .collect();

    let mut fow_weights = Vec::with_capacity(cell_count);
    for (idx, height_sample) in map.height.iter().enumerate() {
        let hazard = map.hazards[idx];
        let modifier = if hazard > 0 { 8 } else { 0 };
        let weight = height_sample.saturating_add(modifier);
        fow_weights.push(weight);
    }
    let ramp_mask = compute_ramp_mask(width, height, &map.height);
    let cliff_mask = compute_cliff_mask(width, height, &map.height);

    let cover_tiles = map
        .resources
        .iter()
        .zip(map.hazards.iter())
        .map(|(resource, hazard)| match (resource, hazard) {
            (_, h) if *h > 0 => CoverCell::Hazard,
            (ResourceCell::Deposit { .. }, _) => CoverCell::Resource,
            _ => CoverCell::Open,
        })
        .collect();

    BakeOutput {
        nav: NavGrid::new(width, height, nav_tiles),
        fow: FoWGrid::with_tags(width, height, fow_weights, ramp_mask, cliff_mask),
        cover: CoverGrid::new(width, height, cover_tiles),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::{MapData, MapHeader, ResourceCell, ResourceKind, MAP_VERSION};

    fn sample_map() -> MapData {
        MapData::new(
            MapHeader::new(MAP_VERSION, 7, 2, 2),
            vec![1, 2, 3, 4],
            vec![1, 0, 1, 1],
            vec![
                ResourceCell::Empty,
                ResourceCell::Deposit {
                    kind: ResourceKind::Bio,
                    amount: 10,
                },
                ResourceCell::Empty,
                ResourceCell::Empty,
            ],
            vec![0, 0, 5, 0],
        )
        .unwrap()
    }

    #[test]
    fn bake_outputs_have_expected_lengths() {
        let map = sample_map();
        let baked = bake_layers(&map);
        assert_eq!(baked.nav.tiles().len(), 4);
        assert_eq!(baked.fow.weights().len(), 4);
        assert_eq!(baked.fow.ramp_mask().len(), 4);
        assert_eq!(baked.fow.cliff_mask().len(), 4);
        assert_eq!(baked.cover.tiles().len(), 4);
        assert_eq!(baked.nav.tiles()[1], NavCell::Blocked);
        assert_eq!(baked.cover.tiles()[2], CoverCell::Hazard);
    }

    #[test]
    fn hazard_increases_fog_weight() {
        let mut map = sample_map();
        map.hazards[0] = 5;
        let baked = bake_layers(&map);
        assert!(baked.fow.weights()[0] > map.height[0]);
    }
}
