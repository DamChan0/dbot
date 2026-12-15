//! Standalone entry point for the foreground engine.

const USAGE: &str = "usage: dbotd\n\
Runs the Dbot engine in the foreground (same as `dbot daemon`).\n";

fn main() {
    let mut fake = false;
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--fake" => fake = true,
            "-h" | "--help" => {
                print!("{USAGE}");
                return;
            }
            _ => {
                eprint!("dbotd: unknown argument {a:?}\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    let paths = dbotd::paths::Paths::from_env();
    let cfg = match dbotd::config::load(&paths.config, fake) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("dbotd: {e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = dbotd::actor::run_blocking(cfg, paths) {
        eprintln!("dbotd: {e}");
        std::process::exit(1);
    }
}
