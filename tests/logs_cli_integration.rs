#![allow(clippy::disallowed_methods)]
//! Offline CLI tests use text fixtures only, with no servers or database data.
use std::{
    path::PathBuf,
    process::{Command, Output},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::current_dir()
            .unwrap()
            .join(".local-work")
            .join(format!("xt-logs-cli-{:016x}", rand::random::<u64>()));
        for relative in [
            "install/apache",
            "install/mysql",
            "install/php",
            "install/htdocs",
            "work",
        ] {
            std::fs::create_dir_all(path.join(relative)).unwrap();
        }
        Self(path)
    }
    fn php(&self, content: &str, external: bool) -> PathBuf {
        let path = self.0.join(if external {
            "external.log"
        } else {
            "install/php/errors.log"
        });
        std::fs::write(&path, content).unwrap();
        std::fs::write(
            self.0.join("install/php/php.ini"),
            format!("[PHP]\nlog_errors=On\nerror_log=\"{}\"\n", path.display()),
        )
        .unwrap();
        path
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_xampp-toolbox"))
            .arg("--xampp-root")
            .arg(self.0.join("install"))
            .arg("--work-root")
            .arg(self.0.join("work"))
            .arg("logs")
            .args(args)
            .output()
            .unwrap()
    }
    fn json(&self, args: &[&str], success: bool) -> serde_json::Value {
        let output = self.run(args);
        assert_eq!(
            output.status.success(),
            success,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stdout)))
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn list_is_machine_readable_and_show_streams_every_filtered_page() {
    let f = Fixture::new();
    let lines: String = (0..450)
        .map(|i| {
            format!(
                "[28-Nov-2026 12:00:00 UTC] PHP Warning: fixture-{i} {}\n",
                if i % 2 == 0 { "even" } else { "odd" }
            )
        })
        .collect();
    f.php(&lines, false);
    let list = f.json(&["list", "--json"], true);
    assert_eq!(list["sources"].as_array().unwrap().len(), 10);
    assert_eq!(list["configured_paths_only"], true);
    assert!(!list.to_string().contains("fixture-"));
    let result = f.json(
        &[
            "show", "php", "--json", "--level", "warning", "--grep", "EVEN",
        ],
        true,
    );
    assert_eq!(result["matching_entries"], 225);
    assert_eq!(result["entries"].as_array().unwrap().len(), 225);
    assert_eq!(result["coverage"]["scanned_files"], 1);
    assert!(result["entries"]
        .as_array()
        .unwrap()
        .iter()
        .all(|entry| entry["message"].as_str().unwrap().contains("even")));
}

#[test]
fn empty_readable_logs_succeed_and_missing_logs_return_status_with_failure() {
    let f = Fixture::new();
    let path = f.php("", false);
    let result = f.json(&["show", "php-error", "--json"], true);
    assert_eq!(result["entries"].as_array().unwrap().len(), 0);
    std::fs::remove_file(path).unwrap();
    let missing = f.json(&["show", "php-error", "--json"], false);
    assert_eq!(missing["coverage"]["files"][0]["status"], "missing");
}

#[test]
fn external_approval_must_match_a_discovered_exact_file() {
    let f = Fixture::new();
    let path = f.php(
        "[28-Nov-2026 12:00:00 UTC] PHP Notice: external fixture\n",
        true,
    );
    let denied = f.json(&["show", "php-error", "--json"], false);
    assert_eq!(
        denied["coverage"]["files"][0]["status"],
        "approval_required"
    );
    let allowed = f.json(
        &[
            "show",
            "php-error",
            "--json",
            "--allow-external",
            path.to_str().unwrap(),
        ],
        true,
    );
    assert_eq!(allowed["entries"].as_array().unwrap().len(), 1);
    let arbitrary = f.0.join("not-a-log.ini");
    std::fs::write(&arbitrary, "private content").unwrap();
    let output = f.run(&[
        "show",
        "php-error",
        "--json",
        "--allow-external",
        arbitrary.to_str().unwrap(),
    ]);
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("private content"));
}

#[test]
fn invalid_filters_fail_and_log_content_is_redacted_without_diagnostic_echo() {
    let f = Fixture::new();
    f.php(
        "[28-Nov-2026 12:00:00 UTC] PHP Warning: message-only-sentinel password=fixture-password\n",
        false,
    );
    for args in [
        vec!["show", "bad-source", "--json"],
        vec!["show", "php", "--json", "--level", "bad-level"],
        vec!["show", "php", "--json", "--since", "yesterday"],
    ] {
        assert!(!f.run(&args).status.success());
    }
    let result = f.json(&["show", "php", "--json"], true);
    assert!(!result.to_string().contains("fixture-password"));
    let logs: String = std::fs::read_dir(f.0.join("work/logs"))
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    assert!(!logs.contains("message-only-sentinel"));
    assert!(!logs.contains("fixture-password"));
}
