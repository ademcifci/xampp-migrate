use std::path::Path;

/// `src/wordpress_rollout.rs` embeds a local, gitignored seed file via
/// `include_str!` so this machine's actual site/database/user names never
/// land in tracked source (see its `RolloutCatalog::default`). `include_str!`
/// needs the file to exist at compile time, though, so a fresh clone without
/// it would otherwise fail to build. Seed an empty catalog here first so the
/// build always succeeds; on this machine the real file already exists and
/// is left untouched.
fn main() {
    let path = Path::new("src/wordpress-rollout-catalog.default.json");
    if !path.exists() {
        std::fs::write(path, "{\"sites\":{}}\n").expect("write default rollout catalog seed");
    }
    println!("cargo:rerun-if-changed={}", path.display());
}
