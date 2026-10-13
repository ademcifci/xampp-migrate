use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::Serialize;

use crate::error::{MigrateError, Result};
use crate::ports::is_port_free;
use crate::stage::staged_xampp_root;

#[derive(Debug, Clone, Serialize)]
pub struct SmokeResult {
    pub url: String,
    pub body_matches: bool,
}

pub fn apache_smoke_test(work_root: &Path, staged_version: &str) -> Result<SmokeResult> {
    let stage = staged_xampp_root(work_root, staged_version);
    let conf = stage.join("apache\\conf\\httpd.conf");
    let httpd = stage.join("apache\\bin\\httpd.exe");
    let apache_dir = stage.join("apache");

    let text = std::fs::read_to_string(&conf).map_err(MigrateError::from)?;
    if !text.contains("Listen 127.0.0.1:8080") {
        return Err(MigrateError::GateBlocked(
            "staged Apache must listen on 127.0.0.1:8080; run test isolate first".into(),
        ));
    }
    if !is_port_free(8080) {
        return Err(MigrateError::Other("port 8080 is already in use".into()));
    }

    let token = format!("xampp-migrate-smoke-{}", uuid_simple());
    let test_file = stage.join("htdocs").join(format!("{token}.txt"));
    std::fs::write(&test_file, &token)?;

    let mut child = Command::new(&httpd)
        .args([
            "-X",
            "-d",
            &apache_dir.to_string_lossy(),
            "-f",
            &conf.to_string_lossy(),
        ])
        .current_dir(httpd.parent().unwrap())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;

    let wait_result = wait_until_port_busy(8080, Duration::from_secs(30));
    let result = wait_result.and_then(|_| {
        let url = format!("http://127.0.0.1:8080/{token}.txt");
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| MigrateError::Other(e.to_string()))?;
        let body = client.get(&url).send().and_then(|r| r.text());
        let matches = body.map(|b| b.trim() == token).unwrap_or(false);
        Ok(SmokeResult {
            url,
            body_matches: matches,
        })
    });

    let _ = child.kill();
    let _ = child.wait();
    std::fs::remove_file(test_file).ok();

    result
}

fn wait_until_port_busy(port: u16, timeout: Duration) -> Result<()> {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if !is_port_free(port) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err(MigrateError::Other("Apache did not bind to 8080".into()))
}

fn uuid_simple() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{:x}", n)
}
