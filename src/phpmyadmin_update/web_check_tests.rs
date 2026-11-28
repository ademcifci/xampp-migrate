use super::*;
use crate::phpmyadmin_update::prepare::PreparedMarker;
use std::{
    collections::BTreeMap,
    io::Write,
    net::TcpListener,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
};

const FORM: &str = "<form action='index.php?route=/' id='login_form'><input name='pma_username'><input name='pma_password'></form><link rel='stylesheet' href='themes/pmahomme/theme.css?v=1&amp;x=2'><script src='js/vendor/test.js'></script>";
type Routes = BTreeMap<String, (u16, &'static str, String)>;

struct Server {
    base: reqwest::Url,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Server {
    fn new(routes: Routes) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base =
            reqwest::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let worker = std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(1)))
                            .unwrap();
                        stream
                            .set_write_timeout(Some(Duration::from_secs(1)))
                            .unwrap();
                        let mut bytes = Vec::new();
                        let mut buf = [0; 1024];
                        while bytes.len() < 8192 && !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                            let n = stream.read(&mut buf).unwrap_or(0);
                            if n == 0 {
                                break;
                            }
                            bytes.extend_from_slice(&buf[..n]);
                        }
                        let request = String::from_utf8_lossy(&bytes);
                        let path = request.split_whitespace().nth(1).unwrap_or("");
                        let fallback = (404, "text/html", "missing".to_owned());
                        let (status, mime, body) = routes.get(path).unwrap_or(&fallback);
                        let _ = write!(stream, "HTTP/1.1 {status} test\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                        let _ = stream.read(&mut buf);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        });
        Self {
            base,
            stop,
            worker: Some(worker),
        }
    }
    fn check(&self) -> Result<WebCheckReport> {
        check_pages(&self.base, "probe.php", "nonce", "8.2.12", "5.2.3")
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.worker.take().unwrap().join().unwrap();
    }
}
fn routes() -> Routes {
    BTreeMap::from([
        (
            "/probe.php".into(),
            (
                200,
                "application/json",
                r#"{"nonce":"nonce","version":"8.2.12","sapi":"apache2handler"}"#.into(),
            ),
        ),
        (
            "/phpmyadmin/".into(),
            (200, "text/html; charset=utf-8", FORM.into()),
        ),
        (
            "/phpmyadmin/themes/pmahomme/theme.css?v=1&x=2".into(),
            (200, "text/css", "body { color: black; }".into()),
        ),
        (
            "/phpmyadmin/js/vendor/test.js".into(),
            (200, "text/javascript", "window.test = true;".into()),
        ),
    ])
}

#[test]
fn renders_login_and_both_assets_without_claiming_configuration_or_login_validation() {
    let report = Server::new(routes()).check().unwrap();
    assert!(report.login_page_checked && report.stylesheet_checked && report.javascript_checked);
    assert!(
        !report.ready_to_switch
            && !report.login_checked
            && !report.storage_checked
            && !report.prepared_configuration_checked
    );
}

#[test]
fn missing_assets_redirects_http_errors_wrong_mime_and_php_errors_fail_closed() {
    for response in [
        (404, "text/javascript", "missing"),
        (302, "text/javascript", "redirect"),
        (200, "text/html", "<html>login</html>"),
        (
            200,
            "text/javascript",
            "<b>Warning</b>: secret-database-password",
        ),
        (
            200,
            "text/javascript",
            "PHP Fatal error: secret-database-password",
        ),
        (200, "text/javascript", ""),
    ] {
        let mut cases = routes();
        cases.insert(
            "/phpmyadmin/js/vendor/test.js".into(),
            (response.0, response.1, response.2.into()),
        );
        let error = Server::new(cases).check().err().unwrap().to_string();
        assert!(!error.contains("secret-database-password"));
    }
}

#[test]
fn unrelated_site_wrong_sapi_or_changed_php_cannot_pass_the_probe() {
    for body in [
        r#"{"nonce":"wrong","version":"8.2.12","sapi":"apache2handler"}"#,
        r#"{"nonce":"nonce","version":"8.3.0","sapi":"apache2handler"}"#,
        r#"{"nonce":"nonce","version":"8.2.12","sapi":"cli"}"#,
        "not JSON",
    ] {
        let mut cases = routes();
        cases.insert("/probe.php".into(), (200, "application/json", body.into()));
        assert!(Server::new(cases).check().is_err());
    }
}

#[test]
fn external_or_non_release_assets_are_refused_without_requesting_them() {
    let page = reqwest::Url::parse("http://127.0.0.1:8189/phpmyadmin/").unwrap();
    for href in [
        "https://example.invalid/x.css",
        "//example.invalid/x.css",
        "/other/theme.css",
        "../other.css",
        "/phpmyadmin/%2e%2e/x.css",
        "http://user:pass@127.0.0.1:8189/phpmyadmin/x.css",
    ] {
        assert!(asset_url(
            &format!("<link rel='stylesheet' href='{href}'>"),
            &page,
            "link",
            "href",
            "css"
        )
        .is_err());
    }
    assert!(!has_login_form("<form id='login_form'></form>"));
}

#[test]
fn oversized_body_and_cancelled_requests_are_rejected() {
    let mut cases = routes();
    cases.insert(
        "/phpmyadmin/".into(),
        (200, "text/html", "a".repeat(2 * 1024 * 1024 + 1)),
    );
    assert!(Server::new(cases).check().is_err());
    let ctrl = crate::jobs::JobControl::default();
    ctrl.cancel_flag().store(true, Ordering::SeqCst);
    crate::jobs::with_job(ctrl, || {
        assert!(matches!(
            Server::new(routes()).check(),
            Err(MigrateError::Cancelled)
        ))
    });
}

#[test]
fn isolated_configuration_contains_no_production_credentials_or_paths() {
    let config = isolated_config();
    let parsed = super::super::config::Config::parse(&config).unwrap();
    assert_eq!(parsed.text(true, "auth_type"), Some("cookie"));
    assert_eq!(parsed.port(), Some(1));
    assert_eq!(parsed.secret_bytes(false, "blowfish_secret"), Some(32));
    for key in ["user", "password", "controluser", "controlpass", "pmadb"] {
        assert!(parsed.value(true, key).is_none());
    }
    let ini = isolated_ini(
        Path::new("C:/fixture/php"),
        Path::new("C:/work/test"),
        &[
            "mysqli".into(),
            "php_mbstring.dll".into(),
            "../../custom.dll".into(),
        ],
    );
    assert!(ini.contains("extension=mysqli\n") && ini.contains("extension=mbstring\n"));
    assert!(!ini.contains("custom") && !ini.contains("auto_prepend_file"));
    assert!(ini.contains("session.save_path=\"C:/work/test/tmp\""));
}

#[test]
fn running_child_is_reaped_when_cancelled_or_startup_times_out() {
    for cancel in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let mut child = ChildGuard(
            crate::platform::command("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Start-Sleep -Seconds 20",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let ctrl = crate::jobs::JobControl::default();
        if cancel {
            ctrl.cancel_flag().store(true, Ordering::SeqCst);
        }
        let result = crate::jobs::with_job(ctrl, || {
            wait_for_listener(&mut child.0, port, Duration::ZERO)
        });
        assert!(result.is_err());
        if cancel {
            assert!(matches!(result, Err(MigrateError::Cancelled)));
        }
        child.stop().unwrap();
        assert!(child.0.try_wait().unwrap().is_some());
    }
}

#[test]
fn preparation_identity_and_drift_and_production_or_busy_ports_are_blocked() {
    let base = std::env::temp_dir().join(format!(
        "xampp-pma-web-gates-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir(&base).unwrap();
    let _cleanup = Scratch(base.clone(), true);
    let root = base.join("install");
    let prepared = base.join("work/prepared");
    std::fs::create_dir_all(root.join("phpMyAdmin")).unwrap();
    std::fs::create_dir_all(root.join("apache/conf")).unwrap();
    std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
    std::fs::create_dir_all(&prepared).unwrap();
    std::fs::write(root.join("apache/conf/httpd.conf"), "Listen 8189\n").unwrap();
    std::fs::write(root.join("mysql/bin/my.ini"), "[mysqld]\nport=3319\n").unwrap();
    std::fs::write(root.join("phpMyAdmin/config.inc.php"), "original").unwrap();
    std::fs::write(prepared.join("index.php"), "release").unwrap();
    let marker = PreparedMarker {
        schema_version: 1,
        xampp_root: root.clone(),
        prepared_dir: prepared.clone(),
        from_version: "5.2.1".into(),
        target_version: "5.2.3".into(),
        archive_sha256: "a".repeat(64),
        source_files: FileInventory::capture(&root.join("phpMyAdmin")).unwrap(),
        prepared_files: FileInventory::capture(&prepared).unwrap(),
        ready_to_switch: false,
        website_php: "8.2.12".into(),
        unsupported_php_confirmed: false,
        validation_eligible: true,
    };
    marker.verify_identity(&root, &prepared, "5.2.3").unwrap();
    marker.verify_files_and_source().unwrap();
    assert!(marker.verify_identity(&root, &prepared, "5.2.4").is_err());
    assert!(marker.verify_identity(&root, &base, "5.2.3").is_err());
    assert!(marker.verify_identity(&base, &prepared, "5.2.3").is_err());
    for port in [80, 443, 8189, 3319] {
        assert!(validate_port(&root, port).is_err());
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    assert!(validate_port(&root, listener.local_addr().unwrap().port()).is_err());
    std::fs::write(root.join("phpMyAdmin/config.inc.php"), "changed").unwrap();
    assert!(marker.verify_files_and_source().is_err());
    std::fs::create_dir(base.join("logs")).unwrap();
    std::fs::write(base.join("logs/error.log"), "[notice] server started").unwrap();
    check_logs(&base).unwrap();
    crate::diagnostics::register_secrets(&["secret-database-password".into()]);
    std::fs::write(base.join("logs/php_error_log"), "secret-database-password").unwrap();
    let error = crate::failure_logs::append_paths_error(
        check_logs(&base).err().unwrap(),
        &[base.join("logs/php_error_log")],
    )
    .to_string();
    assert!(!error.contains("secret-database-password"));
}
