use frontide_examples_goldens::parse_influence_scenario;

fn verify(label: &str, source: &'static str) {
    let scenario = parse_influence_scenario(source).expect("parse influence scenario");
    if let Err(err) = scenario.verify() {
        panic!("{label} mismatch: {err:?}");
    }
}

#[test]
fn grid_raster_small_hash_matches() {
    verify(
        "grid_raster_small",
        include_str!("../data/grid_raster_small.ron"),
    );
}

#[test]
fn grid_raster_sum_hash_matches() {
    verify(
        "grid_raster_sum_500ticks",
        include_str!("../data/grid_raster_sum_500ticks.ron"),
    );
}

#[test]
fn grid_raster_max_hash_matches() {
    verify(
        "grid_raster_max_500ticks",
        include_str!("../data/grid_raster_max_500ticks.ron"),
    );
}

#[test]
fn grid_decay_diffusion_mix_hash_matches() {
    verify(
        "grid_decay_diffusion_mix_1000ticks",
        include_str!("../data/grid_decay_diffusion_mix_1000ticks.ron"),
    );
}
