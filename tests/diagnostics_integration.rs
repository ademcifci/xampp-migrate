#![allow(clippy::disallowed_methods)]
//! Only offline commands against a disposable work directory; no XAMPP probes.
use std::process::Command;

#[test]
fn separate_cli_sessions_preserve_success_and_failure_diagnostics_without_env_passwords() {
    let dir = std::env::temp_dir().join(format!(
        "xampp-diagnostic-cli-{:016x}",
        rand::random::<u64>()
    ));
    let secret = "diagnostic-test-only-secret";
    let failed = Command::new(env!("CARGO_BIN_EXE_xampp-toolbox"))
        .args([
            "--work-root",
            dir.to_str().unwrap(),
            "phpmyadmin",
            "download",
            "9.9.9",
        ])
        .env("XAMPP_TOOLBOX_DB_PASSWORD", secret)
        .output()
        .unwrap();
    assert!(!failed.status.success());
    let success = Command::new(env!("CARGO_BIN_EXE_xampp-toolbox"))
        .args(["--work-root", dir.to_str().unwrap(), "phases"])
        .output()
        .unwrap();
    assert!(success.status.success());
    let logs: Vec<_> = std::fs::read_dir(dir.join("logs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(logs.len(), 2);
    let contents: String = logs
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect();
    assert!(
        contents.contains("pin this exact phpMyAdmin version"),
        "Expected the real offline download blocker in the log: {contents}"
    );
    assert!(contents.contains("\"event\":\"failed\""));
    assert!(contents.contains("\"event\":\"completed\""));
    assert!(!contents.contains(secret));
    for line in contents.lines() {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
    std::fs::remove_dir_all(dir).unwrap();
}
