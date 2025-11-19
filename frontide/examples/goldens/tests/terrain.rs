use frontide_examples_goldens::parse_terrain_scenario;

fn verify(label: &str, source: &'static str) {
    let scenario = parse_terrain_scenario(source).expect("parse terrain scenario");
    if let Err(err) = scenario.verify() {
        panic!("{label} mismatch: {err:?}");
    }
}

#[test]
fn terrain_path_slow_lane_hash_matches() {
    verify(
        "terrain_path_slow_lane",
        include_str!("../data/terrain_path_slow_lane.ron"),
    );
}
