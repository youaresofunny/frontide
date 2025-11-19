use frontide_core::rng::{DeterministicRng, RngStreamId};

use crate::map::{MapData, MapHeader, ResourceCell, ResourceKind, MAP_VERSION};

/// Simple deterministic map generator used by tests and CLI tools.
///
/// The output is intentionally small in scope: it lays out a handful of Voronoi
/// regions for base positions, synthesizes gentle elevation gradients, drops a
/// hazard ring for terrain interest, and seeds repeatable resource deposits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapGeneratorConfig {
    pub width: u32,
    pub height: u32,
    pub site_count: usize,
    pub deposits_per_site: u8,
}

impl MapGeneratorConfig {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            site_count: 3,
            deposits_per_site: 4,
        }
    }

    pub fn with_site_count(mut self, site_count: usize) -> Self {
        self.site_count = site_count.max(1);
        self
    }

    pub fn with_deposits_per_site(mut self, deposits_per_site: u8) -> Self {
        self.deposits_per_site = deposits_per_site.max(1);
        self
    }
}

#[derive(Clone, Copy)]
struct Site {
    x: i32,
    y: i32,
}

const RESOURCE_SEQUENCE: [ResourceKind; 3] =
    [ResourceKind::Bio, ResourceKind::Alloy, ResourceKind::Ether];

/// Generate a deterministic map for the supplied configuration and seed.
pub fn generate_map(seed: u64, config: MapGeneratorConfig) -> MapData {
    let width = config.width.max(8);
    let height = config.height.max(8);
    let cell_count = (width * height) as usize;

    let mut rng = DeterministicRng::new(seed);

    let mut sites = Vec::with_capacity(config.site_count);
    for _ in 0..config.site_count {
        let x = rng.gen_range_i32(RngStreamId::Map, 0..=(width as i32 - 1));
        let y = rng.gen_range_i32(RngStreamId::Map, 0..=(height as i32 - 1));
        sites.push(Site { x, y });
    }

    let mut height_layer = vec![0u8; cell_count];
    let mut passability_layer = vec![0u8; cell_count];
    let mut resource_layer = vec![ResourceCell::Empty; cell_count];
    let mut hazard_layer = vec![0u8; cell_count];

    // Thresholds expressed relative to the shortest map axis.
    let min_axis = width.min(height);
    let near_threshold = (min_axis / 6).max(4) as i32;
    let mid_threshold = (min_axis / 3).max(near_threshold as u32 + 4) as i32;
    let mountainous_threshold = (min_axis * 3 / 5).max(mid_threshold as u32 + 2) as i32;
    let hazard_ring = (min_axis / 2).max(near_threshold as u32 + 6) as i32;

    for y in 0..height as i32 {
        for x in 0..width as i32 {
            let idx = (y as u32 * width + x as u32) as usize;
            let (closest_site, min_dist) = closest_site(&sites, x, y);

            height_layer[idx] = sample_height(min_dist);
            passability_layer[idx] = classify_passability(
                min_dist,
                near_threshold,
                mid_threshold,
                mountainous_threshold,
            );
            hazard_layer[idx] = classify_hazard(min_dist, hazard_ring);

            // Slightly raise passability along edges of Voronoi regions to encourage lanes.
            if let Some(second_dist) = second_closest_distance(&sites, x, y, closest_site) {
                if second_dist - min_dist <= 2 {
                    passability_layer[idx] = passability_layer[idx].max(2);
                }
            }
        }
    }

    scatter_deposits(
        &mut rng,
        width,
        height,
        &sites,
        config.deposits_per_site,
        near_threshold,
        &mut resource_layer,
        &mut passability_layer,
        &mut hazard_layer,
    );

    MapData::new(
        MapHeader::new(MAP_VERSION, seed, width, height),
        height_layer,
        passability_layer,
        resource_layer,
        hazard_layer,
    )
    .expect("generated layers align with map size")
}

fn closest_site(sites: &[Site], x: i32, y: i32) -> (usize, i32) {
    let mut best_idx = 0;
    let mut best_distance = i32::MAX;
    for (idx, site) in sites.iter().enumerate() {
        let distance = manhattan_distance(x, y, site.x, site.y);
        if distance < best_distance {
            best_distance = distance;
            best_idx = idx;
        }
    }
    (best_idx, best_distance)
}

fn second_closest_distance(sites: &[Site], x: i32, y: i32, closest_idx: usize) -> Option<i32> {
    let mut best_distance = i32::MAX;
    for (idx, site) in sites.iter().enumerate() {
        if idx == closest_idx {
            continue;
        }
        let distance = manhattan_distance(x, y, site.x, site.y);
        if distance < best_distance {
            best_distance = distance;
        }
    }
    if best_distance == i32::MAX {
        None
    } else {
        Some(best_distance)
    }
}

fn manhattan_distance(ax: i32, ay: i32, bx: i32, by: i32) -> i32 {
    (ax - bx).abs() + (ay - by).abs()
}

fn sample_height(distance: i32) -> u8 {
    let gradient = (distance.min(80) * 3 + 16) as u16;
    gradient.min(255) as u8
}

fn classify_passability(distance: i32, near: i32, mid: i32, mountainous: i32) -> u8 {
    if distance <= near {
        1
    } else if distance <= mid {
        2
    } else if distance <= mountainous {
        3
    } else {
        0
    }
}

fn classify_hazard(distance: i32, hazard_ring: i32) -> u8 {
    if distance >= hazard_ring && distance < hazard_ring + 3 {
        (distance - hazard_ring + 1) as u8
    } else {
        0
    }
}

fn scatter_deposits(
    rng: &mut DeterministicRng,
    width: u32,
    height: u32,
    sites: &[Site],
    deposits_per_site: u8,
    placement_radius: i32,
    resources: &mut [ResourceCell],
    passability: &mut [u8],
    hazards: &mut [u8],
) {
    let radius = placement_radius.max(4);
    let deposit_count = deposits_per_site.max(1) as usize;
    for (idx, site) in sites.iter().enumerate() {
        let resource_kind = RESOURCE_SEQUENCE[idx % RESOURCE_SEQUENCE.len()];
        for _ in 0..deposit_count {
            let dx = rng.gen_range_i32(RngStreamId::Map, -radius..=radius);
            let dy = rng.gen_range_i32(RngStreamId::Map, -radius..=radius);
            let px = (site.x + dx).clamp(0, width as i32 - 1);
            let py = (site.y + dy).clamp(0, height as i32 - 1);
            let cell_index = (py as u32 * width + px as u32) as usize;

            let amount = 150 + (rng.next_u64(RngStreamId::Map) % 60) as u16;
            resources[cell_index] = ResourceCell::Deposit {
                kind: resource_kind,
                amount,
            };
            passability[cell_index] = passability[cell_index].max(1);
            hazards[cell_index] = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blake3::Hasher;

    #[test]
    fn generation_is_stable_for_seed() {
        let config = MapGeneratorConfig::new(48, 32);
        let map_a = generate_map(7, config);
        let map_b = generate_map(7, config);
        assert_eq!(map_a.height, map_b.height);
        assert_eq!(map_a.passability, map_b.passability);
        assert_eq!(map_a.resources, map_b.resources);
        assert_eq!(map_a.hazards, map_b.hazards);
    }

    #[test]
    fn differing_seeds_produce_different_layouts() {
        let config = MapGeneratorConfig::new(48, 32);
        let map_a = generate_map(3, config);
        let map_b = generate_map(11, config);
        assert_ne!(map_a.height, map_b.height);
        assert_ne!(map_a.resources, map_b.resources);
    }

    #[test]
    fn encoded_maps_roundtrip() {
        let config = MapGeneratorConfig::new(64, 64).with_deposits_per_site(6);
        let map = generate_map(5, config);
        let encoded = map.encode().expect("encode generated map");
        let decoded = MapData::decode(&encoded).expect("decode generated map");
        assert_eq!(decoded, map);
    }

    #[test]
    fn canonical_alpha_seed_regression() {
        const EXPECTED_HASH: &str =
            "950a9866b8321533e559203fb2f928a89f229bdca44271aca18d94a44501d324";
        let config = MapGeneratorConfig::new(96, 96)
            .with_site_count(4)
            .with_deposits_per_site(5);
        let map = generate_map(0xa57c_e4d9_1b5a_77cf, config);
        let encoded = map.encode().expect("encode canonical alpha map");
        let mut hasher = Hasher::new();
        hasher.update(&encoded);
        let hash = hasher.finalize().to_hex().to_string();
        assert_eq!(hash, EXPECTED_HASH);
    }

    #[test]
    fn canonical_beta_seed_regression() {
        const EXPECTED_HASH: &str =
            "c5a96330b0d7ae45039e955f874be5deb249980f50810ff53049121f2ab809ed";
        let config = MapGeneratorConfig::new(128, 96)
            .with_site_count(5)
            .with_deposits_per_site(6);
        let map = generate_map(0x5eed_f00d_cafe_babe, config);
        let encoded = map.encode().expect("encode canonical beta map");
        let mut hasher = Hasher::new();
        hasher.update(&encoded);
        let hash = hasher.finalize().to_hex().to_string();
        assert_eq!(hash, EXPECTED_HASH);
    }
}
