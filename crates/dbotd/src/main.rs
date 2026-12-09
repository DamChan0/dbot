//! `dbotd [--fake]`: the engine daemon in the foreground (same as `dbot daemon`).

const USAGE: &str = "usage: dbotd [--fake]\n\
Runs the Dbot engine in the foreground (same as `dbot daemon`).\n\
  --fake   scripted fake workers and lead instead of real agents\n";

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
    let mut cfg = match dbotd::config::load(&paths.config) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("dbotd: {e}");
            std::process::exit(1);
        }
    };
    if fake {
        cfg.use_fake();
    }
    if let Err(e) = dbotd::actor::run_blocking(cfg, paths) {
        eprintln!("dbotd: {e}");
        std::process::exit(1);
    }
}
