use frontide_examples_goldens::parse_tech_scenario;

#[test]
fn tech_queue_linear_hash_matches() {
    let scenario = parse_tech_scenario(include_str!("../data/tech_queue_linear.ron"))
        .expect("parse tech scenario");
    if let Err(err) = scenario.verify() {
        panic!("tech_queue_linear mismatch: {err:?}");
    }
}

#[test]
fn tech_queue_diamond_hash_matches() {
    let scenario = parse_tech_scenario(include_str!("../data/tech_queue_diamond_rollback.ron"))
        .expect("parse tech scenario");
    if let Err(err) = scenario.verify() {
        panic!("tech_queue_diamond_rollback mismatch: {err:?}");
    }
}
