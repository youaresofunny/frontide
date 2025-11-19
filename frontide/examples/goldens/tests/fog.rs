use frontide_examples_goldens::{parse_fog_scenario, FogScenario};

fn load_scenario() -> FogScenario {
    let source = include_str!("../data/fow_ramp_small.ron");
    parse_fog_scenario(source).expect("parse fog scenario")
}

#[test]
fn fog_ramp_small_hash_matches() {
    let scenario = load_scenario();
    if let Err(err) = scenario.verify() {
        panic!("fog_ramp_small mismatch: {err:?}");
    }
}
