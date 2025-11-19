use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{anyhow, bail, Context, Result};
use bevy_math::IVec2;
use frontide_core::SimNum;
use frontide_examples_goldens::{
    parse_fog_scenario, parse_influence_scenario, parse_tech_scenario, parse_terrain_scenario,
    CombineKindDef, DecayDef, DiffusionDef, EmitterDef, FalloffKind, FogConfigDef, FogScenario,
    InfluenceScenario, SensorDef,
};
use frontide_fow::{step_fog, FoWConfig, FogOfWarState, FogTileState};
use frontide_influence::{
    CombineOp, DecayOp, DiffusionKernel, DiffusionOp, Falloff, InfluenceEmitter, InfluenceGrid,
};
use frontide_io::{FoWGrid, NavCell, NavGrid};
use frontide_path::{find_path_with_cache, Footprint, GridPos, PathCache, PathResult};
use frontide_replay::hash_with_u64;

const DATA_DIR: &str = "data";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Suite {
    Fog,
    Influence,
    Terrain,
    Tech,
}

fn main() -> Result<()> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_help();
        return Ok(());
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let data_dir = manifest_dir.join(DATA_DIR);

    let list_only = take_flag(&mut args, "--list");
    let run_visual = take_flag(&mut args, "--visual");
    let run_stress = take_flag(&mut args, "--stress");

    let suites = collect_suites(&mut args)?;

    if !args.is_empty() {
        bail!("unexpected arguments: {:?}", args);
    }

    if list_only {
        list_scenarios(&data_dir)?;
        if !run_visual && !run_stress && suites.is_empty() {
            return Ok(());
        }
    }

    let mut failures = Vec::new();
    let mut executed = false;

    let suites_to_run = if suites.is_empty() {
        vec![Suite::Fog, Suite::Influence, Suite::Terrain, Suite::Tech]
    } else {
        suites.into_iter().collect()
    };

    for suite in suites_to_run {
        executed = true;
        if let Err(err) = run_suite(&data_dir, suite) {
            failures.push(format!("{suite:?}: {err:#}"));
        }
    }

    if run_visual {
        executed = true;
        if let Err(err) = run_visual_hashes(&data_dir) {
            failures.push(format!("visual: {err:#}"));
        }
    }

    if run_stress {
        executed = true;
        if let Err(err) = run_stress_suites() {
            failures.push(format!("stress: {err:#}"));
        }
    }

    if !executed {
        // default to running everything when no flags were provided
        if let Err(err) = run_suite(&data_dir, Suite::Fog) {
            failures.push(format!("Fog: {err:#}"));
        }
        if let Err(err) = run_suite(&data_dir, Suite::Influence) {
            failures.push(format!("Influence: {err:#}"));
        }
        if let Err(err) = run_suite(&data_dir, Suite::Terrain) {
            failures.push(format!("Terrain: {err:#}"));
        }
        if let Err(err) = run_suite(&data_dir, Suite::Tech) {
            failures.push(format!("Tech: {err:#}"));
        }
        if let Err(err) = run_visual_hashes(&data_dir) {
            failures.push(format!("visual: {err:#}"));
        }
        if let Err(err) = run_stress_suites() {
            failures.push(format!("stress: {err:#}"));
        }
    }

    if failures.is_empty() {
        println!("all goldens passed");
        Ok(())
    } else {
        eprintln!("golden runner found {} failure(s):", failures.len());
        for failure in failures {
            eprintln!("  - {failure}");
        }
        Err(anyhow!("golden suites reported failures"))
    }
}

fn print_help() {
    println!(
        "frontide_examples_goldens runner

USAGE:
    cargo run -p frontide_examples_goldens -- [OPTIONS]

OPTIONS:
    --list             List discovered golden scenario files
    --suite <name>     Run a specific suite (fog, influence, terrain, tech).
                       Can be supplied multiple times.
    --visual           Produce deterministic visual hashes for FoW and influence suites
    --stress           Run stress simulations (pathfinding and influence diffusion)
    --help, -h         Show this help message

Without any flags the runner executes all suites, visual hashes, and stress simulations."
    );
}

fn take_flag(args: &mut Vec<String>, flag: &str) -> bool {
    if let Some(idx) = args.iter().position(|arg| arg == flag) {
        args.remove(idx);
        true
    } else {
        false
    }
}

fn collect_suites(args: &mut Vec<String>) -> Result<BTreeSet<Suite>> {
    let mut suites = BTreeSet::new();
    while let Some(pos) = args.iter().position(|arg| arg == "--suite") {
        args.remove(pos);
        if pos >= args.len() {
            bail!("--suite requires an argument");
        }
        let value = args.remove(pos);
        let suite = match value.as_str() {
            "fog" => Suite::Fog,
            "influence" => Suite::Influence,
            "terrain" => Suite::Terrain,
            "tech" => Suite::Tech,
            other => bail!("unknown suite '{other}'"),
        };
        suites.insert(suite);
    }
    Ok(suites)
}

fn list_scenarios(data_dir: &Path) -> Result<()> {
    let mut files = collect_scenario_files(data_dir)?;
    files.sort();
    println!("Available golden scenarios:");
    for path in files {
        if let Some(kind) = scenario_kind(&path) {
            let name = path.file_name().unwrap().to_string_lossy();
            println!("  [{kind:?}] {name}");
        }
    }
    Ok(())
}

fn run_suite(data_dir: &Path, suite: Suite) -> Result<()> {
    let mut files = collect_scenario_files(data_dir)?;
    files.sort();
    let mut failures = Vec::new();
    let mut executed = 0;
    for path in files {
        if scenario_kind(&path) == Some(suite) {
            executed += 1;
            match run_scenario_file(&path, suite) {
                Ok(_) => {
                    println!(
                        "[{suite:?}] {} … ok",
                        path.file_name().unwrap().to_string_lossy()
                    );
                }
                Err(err) => {
                    eprintln!(
                        "[{suite:?}] {} … FAILED: {err:#}",
                        path.file_name().unwrap().to_string_lossy()
                    );
                    failures.push(format!("{}: {err:#}", path.display()));
                }
            }
        }
    }

    if executed == 0 {
        println!("[{suite:?}] no scenarios found");
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(anyhow!(
            "{} scenario(s) failed: {}",
            failures.len(),
            failures.join(", ")
        ))
    }
}

fn run_scenario_file(path: &Path, suite: Suite) -> Result<()> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("reading scenario '{}'", path.display()))?;
    match suite {
        Suite::Fog => {
            let scenario = parse_fog_scenario(&content)?;
            scenario.verify()
        }
        Suite::Influence => {
            let scenario = parse_influence_scenario(&content)?;
            scenario.verify()
        }
        Suite::Terrain => {
            let scenario = parse_terrain_scenario(&content)?;
            scenario.verify()
        }
        Suite::Tech => {
            let scenario = parse_tech_scenario(&content)?;
            scenario.verify()
        }
    }
}

fn collect_scenario_files(data_dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in
        fs::read_dir(data_dir).with_context(|| format!("reading {}", data_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("ron") {
            files.push(path);
        }
    }
    Ok(files)
}

fn scenario_kind(path: &Path) -> Option<Suite> {
    let stem = path.file_stem()?.to_str()?;
    if stem.starts_with("fow_") {
        Some(Suite::Fog)
    } else if stem.starts_with("grid_") {
        Some(Suite::Influence)
    } else if stem.starts_with("terrain_") {
        Some(Suite::Terrain)
    } else if stem.starts_with("tech_") {
        Some(Suite::Tech)
    } else {
        None
    }
}

fn run_visual_hashes(data_dir: &Path) -> Result<()> {
    println!("Generating visual hashes…");
    let mut files = collect_scenario_files(data_dir)?;
    files.sort();

    let mut entries = Vec::new();
    for path in files {
        match scenario_kind(&path) {
            Some(Suite::Fog) => {
                let text = fs::read_to_string(&path)?;
                let scenario = parse_fog_scenario(&text)?;
                let bytes = render_fog_visual(&scenario)?;
                let hash = hash_with_u64(|hasher| {
                    hasher.write_bytes(&bytes);
                });
                entries.push((
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    hash,
                ));
            }
            Some(Suite::Influence) => {
                let text = fs::read_to_string(&path)?;
                let scenario = parse_influence_scenario(&text)?;
                let bytes = render_influence_visual(&scenario)?;
                let hash = hash_with_u64(|hasher| {
                    hasher.write_bytes(&bytes);
                });
                entries.push((
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    hash,
                ));
            }
            _ => {}
        }
    }

    if entries.is_empty() {
        println!("  no FoW or influence scenarios found");
    } else {
        for (name, hash) in entries {
            println!("  {name}: {hash:#018x}");
        }
    }

    Ok(())
}

fn render_fog_visual(scenario: &FogScenario) -> Result<Vec<u8>> {
    let expected_len = (scenario.width * scenario.height) as usize;
    anyhow::ensure!(
        scenario.heights.len() == expected_len,
        "heights length {} != {}",
        scenario.heights.len(),
        expected_len
    );

    let mut world = bevy_ecs::world::World::default();
    let config = fog_config_from_def(scenario.config.unwrap_or_default());
    world.insert_resource(config);

    let grid = FoWGrid::new(scenario.width, scenario.height, scenario.weights.clone());
    world.insert_resource(FogOfWarState::from_layers(
        &grid,
        &scenario.heights,
        scenario.player_count,
    ));

    for sensor in &scenario.sensors {
        world.spawn(fog_sensor_from_def(sensor));
    }

    let ticks = scenario.ticks.max(1);
    for _ in 0..ticks {
        step_fog(&mut world);
    }

    let player = scenario.player.min(scenario.player_count.saturating_sub(1));
    let state = world.resource::<FogOfWarState>();
    let mut bytes = Vec::with_capacity(expected_len);
    for y in 0..scenario.height {
        for x in 0..scenario.width {
            let value = match state.tile_state(player, x, y) {
                FogTileState::Visible => 255,
                FogTileState::Memory => 170,
                FogTileState::Hidden => 0,
            };
            bytes.push(value);
        }
    }
    Ok(bytes)
}

fn render_influence_visual(scenario: &InfluenceScenario) -> Result<Vec<u8>> {
    let combine = combine_from_def(&scenario.combine);
    let mut grid = InfluenceGrid::new(scenario.width, scenario.height, combine);
    let emitters: Vec<InfluenceEmitter> = scenario.emitters.iter().map(emitter_from_def).collect();
    let decay = scenario.decay.map(decay_from_def);
    let diffusion = scenario.diffusion.map(diffusion_from_def);
    let ticks = scenario.ticks.max(1);

    for _ in 0..ticks {
        if let Some(decay_op) = decay {
            grid.apply_decay(decay_op);
        }
        for emitter in &emitters {
            let _ = grid.apply_emitter(emitter);
        }
        if let Some(diffusion_op) = diffusion {
            grid.apply_diffusion(diffusion_op);
        }
    }

    let mut bytes = Vec::with_capacity((scenario.width * scenario.height) as usize * 4);
    for value in grid.values() {
        bytes.extend_from_slice(&value.to_bits().to_le_bytes());
    }
    Ok(bytes)
}

fn run_stress_suites() -> Result<()> {
    println!("Running stress simulations…");
    let path_hash = run_path_stress()?;
    println!("  path_stress: {path_hash:#018x}");
    let influence_hash = run_influence_stress()?;
    println!("  influence_decay_stress: {influence_hash:#018x}");
    Ok(())
}

fn run_path_stress() -> Result<u64> {
    const WIDTH: u32 = 48;
    const HEIGHT: u32 = 32;

    let mut tiles = vec![NavCell::Footprint(1); (WIDTH * HEIGHT) as usize];

    for y in 4..HEIGHT - 4 {
        let idx = (y * WIDTH + (WIDTH / 2)) as usize;
        tiles[idx] = NavCell::Blocked;
    }

    for x in (6..WIDTH - 6).step_by(4) {
        tiles[(10 * WIDTH + x) as usize] = NavCell::Blocked;
        tiles[((HEIGHT - 11) * WIDTH + x) as usize] = NavCell::Blocked;
    }

    let grid = NavGrid::new(WIDTH, HEIGHT, tiles);
    let mut cache = PathCache::new(32);

    let mut results = Vec::new();
    for idx in 0..200 {
        let start_y = (idx % HEIGHT as usize) as u32;
        let goal_y = (HEIGHT - 1 - (idx % HEIGHT as usize) as u32).max(0);
        let start = GridPos::new(0, start_y);
        let goal = GridPos::new(WIDTH - 1, goal_y);
        let result = find_path_with_cache(&grid, start, goal, Footprint::Small, Some(&mut cache));
        match result {
            PathResult::Found { waypoints, cost } => {
                results.push(cost as u64);
                results.push(waypoints.len() as u64);
            }
            PathResult::Blocked => {
                results.push(u64::MAX);
            }
        }
    }

    Ok(hash_with_u64(|hasher| {
        hasher.write_u32(results.len() as u32);
        for value in results {
            hasher.write_u64(value);
        }
    }))
}

fn run_influence_stress() -> Result<u64> {
    const WIDTH: u32 = 40;
    const HEIGHT: u32 = 40;
    let combine = CombineOp::Sum {
        clamp_min: None,
        clamp_max: None,
    };
    let mut grid = InfluenceGrid::new(WIDTH, HEIGHT, combine);

    let emitters = [
        InfluenceEmitter {
            origin: IVec2::new(8, 8),
            radius: 6,
            strength: SimNum::from_num(4.0),
            falloff: Falloff::Linear,
        },
        InfluenceEmitter {
            origin: IVec2::new(32, 10),
            radius: 7,
            strength: SimNum::from_num(-3.5),
            falloff: Falloff::Constant,
        },
    ];

    let decay = DecayOp::exponential(0.96);
    let diffusion = DiffusionOp {
        kernel: DiffusionKernel::Plus,
        rate: SimNum::from_num(0.18),
    };

    for tick in 0..60 {
        grid.apply_decay(decay);
        grid.apply_diffusion(diffusion);
        for emitter in &emitters {
            let mut adjusted = emitter.clone();
            adjusted.origin.x += (tick % 3) as i32 - 1;
            let _ = grid.apply_emitter(&adjusted);
        }
    }

    Ok(hash_with_u64(|hasher| {
        hasher.write_u32(WIDTH);
        hasher.write_u32(HEIGHT);
        for value in grid.values() {
            hasher.write_i32(value.to_bits());
        }
    }))
}

fn fog_config_from_def(def: FogConfigDef) -> FoWConfig {
    let mut config = FoWConfig::default();
    if let Some(ray) = def.ray_max_len {
        config.ray_max_len = ray;
    }
    if let Some(threshold) = def.elev_adv_threshold {
        config.elev_adv_threshold = SimNum::from_num(threshold);
    }
    if let Some(ttl) = def.memory_ttl_ticks {
        config.memory_ttl_ticks = ttl;
    }
    config
}

fn fog_sensor_from_def(def: &SensorDef) -> frontide_fow::FogSensor {
    frontide_fow::FogSensor {
        owner: def.owner,
        radius: def.radius,
        max_weight: def.max_weight,
        height_tolerance: def.height_tolerance,
        origin: bevy_math::IVec2::new(def.origin.x, def.origin.y),
    }
}

fn combine_from_def(def: &CombineKindDef) -> CombineOp {
    match def {
        CombineKindDef::Sum {
            clamp_min,
            clamp_max,
        } => CombineOp::Sum {
            clamp_min: clamp_min.map(SimNum::from_num),
            clamp_max: clamp_max.map(SimNum::from_num),
        },
        CombineKindDef::Max => CombineOp::Max,
    }
}

fn decay_from_def(def: DecayDef) -> DecayOp {
    match def {
        DecayDef::Linear { step } => DecayOp::linear(SimNum::from_num(step)),
        DecayDef::Exponential { factor } => DecayOp::exponential(factor),
    }
}

fn diffusion_from_def(def: DiffusionDef) -> DiffusionOp {
    DiffusionOp {
        kernel: DiffusionKernel::Plus,
        rate: SimNum::from_num(def.rate),
    }
}

fn falloff_from_kind(kind: FalloffKind) -> Falloff {
    match kind {
        FalloffKind::Constant => Falloff::Constant,
        FalloffKind::Linear => Falloff::Linear,
    }
}

fn emitter_from_def(def: &EmitterDef) -> InfluenceEmitter {
    InfluenceEmitter {
        origin: IVec2::new(def.origin.x, def.origin.y),
        radius: def.radius,
        strength: SimNum::from_num(def.strength),
        falloff: falloff_from_kind(def.falloff),
    }
}
