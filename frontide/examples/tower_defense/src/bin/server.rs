fn main() {
    if let Err(err) = frontide_examples_tower_defense::server::run() {
        eprintln!("tower defense server error: {err}");
        std::process::exit(1);
    }
}
