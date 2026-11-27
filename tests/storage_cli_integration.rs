#![allow(clippy::disallowed_methods)]
//! CLI recovery discovery and approval refusal use only disposable files, no DB or service.
use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct WorkDir(PathBuf);
impl WorkDir {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("xampp-storage-cli-{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for WorkDir {
    fn drop(&mut self) {
        let path = self.0.canonicalize().unwrap();
        assert_eq!(
            path.parent(),
            Some(std::env::temp_dir().canonicalize().unwrap().as_path())
        );
        assert!(path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("xampp-storage-cli-"));
        std::fs::remove_dir_all(path).unwrap();
    }
}

fn storage_command(work: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xampp-toolbox"))
        .arg("--work-root")
        .arg(work)
        .arg("phpmyadmin")
        .args(args)
        .env_remove("XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES")
        .env("XAMPP_TOOLBOX_DB_PASSWORD", "storage-cli-test-secret")
        .output()
        .unwrap()
}

#[test]
fn storage_status_reports_absence_and_corrupt_evidence_without_install_discovery() {
    let dir = WorkDir::new();
    let absent = storage_command(dir.path(), &["storage-status"]);
    assert!(
        absent.status.success(),
        "{}",
        String::from_utf8_lossy(&absent.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&absent.stdout).trim(), "null");
    let journal = dir.path().join("phpmyadmin-storage-repair.json");
    std::fs::write(&journal, b"interrupted journal write").unwrap();
    let corrupt = storage_command(dir.path(), &["storage-status"]);
    assert!(!corrupt.status.success());
    let error = String::from_utf8_lossy(&corrupt.stderr);
    assert!(
        error.contains("storage repair journal is unreadable"),
        "{error}"
    );
    assert!(!error.contains("storage-cli-test-secret"));
    assert_eq!(
        std::fs::read(journal).unwrap(),
        b"interrupted journal write"
    );
}

#[test]
fn storage_repair_without_approval_refuses_before_install_or_database_access() {
    let dir = WorkDir::new();
    let refused = storage_command(
        dir.path(),
        &[
            "storage-repair",
            "5.2.3",
            "--confirm-root",
            "nonexistent-install",
            "--allow-offline-repair",
        ],
    );
    assert!(!refused.status.success());
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(error.contains("re-run with --approve"), "{error}");
    assert!(!error.contains("storage-cli-test-secret"));
    assert!(!dir.path().join("phpmyadmin-storage-repair.json").exists());
}

#[test]
fn the_cli_wizard_never_binds_a_session_to_an_auto_detected_install() {
    let dir = WorkDir::new();
    let refused = Command::new(env!("CARGO_BIN_EXE_xampp-toolbox"))
        .arg("--work-root")
        .arg(dir.path())
        .args(["cutover", "wizard", "start", "--staged-version", "9.9.9"])
        .env_remove("XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(error.contains("--xampp-root"), "{error}");
    assert!(!dir.path().join("cutover-wizard-session.json").exists());
}
