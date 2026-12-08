fn main() {
    let paths = dbotd::paths::Paths::from_env();
    let _cfg = dbotd::config::load(&paths.config);
}
