use frontide_examples_goldens::{parse_combat_los_scenario, parse_projectile_sweep_scenario};

fn verify(label: &str, source: &'static str) {
    let scenario = parse_combat_los_scenario(source).expect("parse combat LOS scenario");
    if let Err(err) = scenario.verify() {
        panic!("{label} mismatch: {err:?}");
    }
}

#[test]
fn combat_los_blocker_hash_matches() {
    verify(
        "combat_los_blocker",
        include_str!("../data/combat_los_blocker.ron"),
    );
}

#[test]
fn combat_projectile_sweep_hash_matches() {
    let scenario =
        parse_projectile_sweep_scenario(include_str!("../data/combat_projectile_sweep.ron"))
            .expect("parse projectile sweep scenario");
    if let Err(err) = scenario.verify() {
        panic!("combat_projectile_sweep mismatch: {err:?}");
    }
}
