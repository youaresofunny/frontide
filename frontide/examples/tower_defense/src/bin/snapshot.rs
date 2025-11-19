fn main() {
    if let Err(err) = frontide_examples_tower_defense::snapshot_tool::run_cli() {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
