//! `dbotd [--fake]`: the engine daemon in the foreground (same as `dbot daemon`).

fn main() {
    let paths = dbotd::paths::Paths::from_env();
    let mut cfg = match dbotd::config::load(&paths.config) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("dbotd: {e}");
            std::process::exit(1);
        }
    };
    if std::env::args().any(|a| a == "--fake") {
        cfg.use_fake();
    }
    if let Err(e) = dbotd::actor::run_blocking(cfg, paths) {
        eprintln!("dbotd: {e}");
        std::process::exit(1);
    }
}
