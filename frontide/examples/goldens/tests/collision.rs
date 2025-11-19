use frontide_examples_goldens::parse_collision_lane_scenario;

fn verify(label: &str, source: &'static str) {
    let scenario = parse_collision_lane_scenario(source).expect("parse collision lane scenario");
    if let Err(err) = scenario.verify() {
        panic!("{label} mismatch: {err:?}");
    }
}

#[test]
fn collision_lane_stack_hash_matches() {
    verify(
        "collision_lane_stack",
        include_str!("../data/collision_lane_stack.ron"),
    );
}
