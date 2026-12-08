//! `dbotd [--fake]`: the engine daemon in the foreground (same as `dbot daemon`).

fn main() {
    let paths = dbotd::paths::Paths::from_env();
    let mut cfg = dbotd::config::load(&paths.config);
    if std::env::args().any(|a| a == "--fake") {
        cfg.use_fake();
    }
    if let Err(e) = dbotd::actor::run_blocking(cfg, paths) {
        eprintln!("dbotd: {e}");
        std::process::exit(1);
    }
}
