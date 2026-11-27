// Build script, not shipped code: it can't use the crate's timeout helper.
#![allow(clippy::disallowed_methods)]
use std::process::Command;

/// Embeds the exact commit a release was built from, so a version number
/// alone (e.g. "0.13.12") can never be ambiguous between two different
/// builds of the same bumped version from two different checkouts — the
/// exact confusion that hid the fix in one access-denied investigation.
fn main() {
    let sha = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    let dirty = Command::new("git")
        .args(["status", "--porcelain"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| !o.stdout.is_empty())
        .unwrap_or(false);

    println!(
        "cargo:rustc-env=XAMPP_TOOLBOX_GIT_SHA={}{}",
        sha,
        if dirty { "-dirty" } else { "" }
    );
    // Deliberately no `cargo:rerun-if-changed`: this must rerun on every
    // build. `.git/HEAD` only changes on a branch switch, not a same-branch
    // commit (that updates `.git/refs/heads/<branch>` instead) — watching
    // only HEAD let this script go stale after its first run, silently
    // embedding the commit from that first build in every build after it.
}
