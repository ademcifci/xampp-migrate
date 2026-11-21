//! Exercise the real target builder, persisted probes and health comparison.
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};
use xampp_toolbox::health::{self, DbProbe, HealthSnapshot, HttpProbeTarget};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "health-target-regressions-{:016x}",
            rand::random::<u64>()
        ));
        fs::create_dir_all(root.join("apache/conf/extra")).unwrap();
        fs::create_dir_all(root.join("htdocs/shop")).unwrap();
        fs::create_dir_all(root.join("work/cutover-wizard")).unwrap();
        fs::write(root.join("htdocs/shop/index.php"), "fixture").unwrap();
        Self(root)
    }
    fn work(&self) -> PathBuf {
        self.0.join("work")
    }
    fn probes(&self, probes: serde_json::Value) {
        fs::write(
            health::health_probes_path(&self.work()),
            serde_json::to_vec(&serde_json::json!({"probes": probes})).unwrap(),
        )
        .unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn http_server(responses: Vec<(u16, &'static str)>) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        for (status, body) in responses {
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(10))
                    }
                    Err(e) => panic!("expected fixture request: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            write!(stream, "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    (port, server)
}

fn snapshot(targets: &[HttpProbeTarget]) -> HealthSnapshot {
    HealthSnapshot {
        taken_at: chrono::Utc::now(),
        http: health::probe_http(targets),
        db: DbProbe {
            host: None,
            port: 3306,
            responding: true,
            detail: "fixture".into(),
        },
        weak_http_baseline: false,
        apache_listen_endpoints: vec![],
        mariadb_endpoint_note: None,
    }
}

#[test]
fn automatic_targets_keep_every_explicit_body_requirement_and_compare_them_separately() {
    let fixture = Fixture::new();
    let (port, server) = http_server(vec![
        (200, "READY database-ok"),
        (200, "READY database-ok"),
        (200, "READY"),
        (200, "READY"),
    ]);
    fs::write(
        fixture.0.join("apache/conf/httpd.conf"),
        format!("Listen {port}\n"),
    )
    .unwrap();
    let url = format!("http://127.0.0.1:{port}/shop/");
    fixture.probes(serde_json::json!([
        {"url":url,"body_contains":"READY"},
        {"url":url,"body_contains":"database-ok"},
        {"url":url,"host_header":"shop.test","body_contains":"OTHER_HOST"},
        {"url":format!("http://127.0.0.1:{port}/"),"body_contains":"ROOT"}
    ]));
    let targets = health::health_targets(&fixture.0, &fixture.work()).unwrap();
    let selected: Vec<_> = targets
        .iter()
        .filter(|t| t.url == url && t.host_header.is_none())
        .cloned()
        .collect();
    assert_eq!(selected.len(), 2);
    assert!(selected.iter().all(|t| t.body_contains.is_some()));
    assert!(targets
        .iter()
        .any(|t| t.host_header.as_deref() == Some("shop.test")
            && t.body_contains.as_deref() == Some("OTHER_HOST")));
    assert!(targets
        .iter()
        .any(|t| t.url == format!("http://127.0.0.1:{port}/")
            && t.body_contains.as_deref() == Some("ROOT")));
    let before: HealthSnapshot =
        serde_json::from_slice(&serde_json::to_vec(&snapshot(&selected)).unwrap()).unwrap();
    let after = snapshot(&selected);
    server.join().unwrap();
    let regressions = health::regressions_http(&before, &after);
    assert_eq!(regressions.len(), 1, "{regressions:?}");
    assert!(regressions[0].contains("body no longer contains"));
}

#[test]
fn an_application_on_another_http_port_cannot_pass_by_checking_the_primary_host() {
    let fixture = Fixture::new();
    let primary = TcpListener::bind("127.0.0.1:0").unwrap();
    let primary_port = primary.local_addr().unwrap().port();
    let (port, server) = http_server(vec![(200, "working"), (500, "broken")]);
    fs::write(
        fixture.0.join("apache/conf/httpd.conf"),
        format!("Listen {primary_port}\nListen {port}\nInclude conf/extra/sites.conf\n"),
    )
    .unwrap();
    fs::write(
        fixture.0.join("apache/conf/extra/sites.conf"),
        format!("<VirtualHost *:{port}>\nServerName app.test\n</VirtualHost>\n"),
    )
    .unwrap();
    let targets: Vec<_> = health::health_targets(&fixture.0, &fixture.work())
        .unwrap()
        .into_iter()
        .filter(|t| t.host_header.as_deref() == Some("app.test"))
        .collect();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].url, format!("http://127.0.0.1:{port}/"));
    let before = snapshot(&targets);
    let after = snapshot(&targets);
    server.join().unwrap();
    let regressions = health::regressions_http(&before, &after);
    assert_eq!(regressions.len(), 1, "{regressions:?}");
    assert!(regressions[0].contains("HTTP 500"));
}

#[test]
fn editing_urls_removes_omitted_checks_and_keeps_all_metadata_for_retained_urls() {
    let fixture = Fixture::new();
    let keep = "http://127.0.0.1/shop/".to_string();
    fixture.probes(serde_json::json!([
        {"url":keep,"host_header":"one.test","body_contains":"ONE"},
        {"url":keep,"host_header":"two.test","body_contains":"TWO"},
        {"url":"http://127.0.0.1/retired/"}
    ]));
    health::save_extra_health_urls(&fixture.work(), &[keep.clone(), keep.clone()]).unwrap();
    let saved = health::load_health_probe_specs(&fixture.work());
    assert_eq!(saved.len(), 2);
    assert!(saved
        .iter()
        .all(|s| s.url == keep && s.host_header.is_some() && s.body_contains.is_some()));
    health::add_extra_health_urls(&fixture.work(), &[]).unwrap();
    assert_eq!(health::load_health_probe_specs(&fixture.work()), saved);
    health::add_extra_health_urls(&fixture.work(), &["http://127.0.0.1/new/".into()]).unwrap();
    assert_eq!(health::load_health_probe_specs(&fixture.work()).len(), 3);
    health::save_extra_health_urls(&fixture.work(), &[]).unwrap();
    assert!(health::load_health_probe_specs(&fixture.work()).is_empty());
}

#[test]
fn an_invalid_replacement_does_not_modify_the_saved_checks() {
    let fixture = Fixture::new();
    let path = health::health_probes_path(&fixture.work());
    fixture.probes(serde_json::json!([{"url":"http://127.0.0.1/keep/","body_contains":"READY"}]));
    let before = fs::read(&path).unwrap();
    assert!(health::save_extra_health_urls(&fixture.work(), &["file:///invalid".into()]).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    fs::write(&path, "damaged").unwrap();
    assert!(health::save_extra_health_urls(&fixture.work(), &[]).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"damaged");
}

#[test]
fn named_host_redirects_keep_routing_and_detect_a_failure_behind_a_healthy_default_host() {
    for port_mode in ["implicit", "explicit", "default"] {
        for location in ["/app/", "app/", "?app=1", "absolute"] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let destination = if location == "absolute" {
                format!("http://shop.test:{port}/app/")
            } else {
                location.to_owned()
            };
            let server = thread::spawn(move || {
                for n in 0..4 {
                    let deadline = Instant::now() + Duration::from_secs(15);
                    let mut stream = loop {
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(e)
                                if e.kind() == std::io::ErrorKind::WouldBlock
                                    && Instant::now() < deadline =>
                            {
                                thread::sleep(Duration::from_millis(10))
                            }
                            Err(e) => panic!("expected redirect request: {e}"),
                        }
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut request = Vec::new();
                    let mut block = [0; 2048];
                    while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                        let read = stream.read(&mut block).unwrap();
                        assert!(read > 0);
                        request.extend_from_slice(&block[..read]);
                    }
                    let request = String::from_utf8(request).unwrap();
                    let host = request
                        .lines()
                        .find_map(|line| {
                            line.split_once(':')
                                .filter(|(key, _)| key.eq_ignore_ascii_case("host"))
                                .map(|(_, value)| value.trim().to_owned())
                        })
                        .unwrap();
                    let named = host.split(':').next() == Some("shop.test");
                    // The default host remains healthy even after the named
                    // application fails. The original bug silently checked it.
                    let (status, extra) = if n % 2 == 0 {
                        assert!(named, "initial request: {host}");
                        (302, format!("Location: {destination}\r\n"))
                    } else if named {
                        let expected = if port_mode == "default" && location != "absolute" {
                            "shop.test".to_owned()
                        } else {
                            format!("shop.test:{port}")
                        };
                        assert_eq!(host, expected);
                        if n == 1 {
                            (200, String::new())
                        } else {
                            (500, String::new())
                        }
                    } else {
                        (200, String::new())
                    };
                    write!(stream, "HTTP/1.1 {status} Fixture\r\n{extra}Content-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
                }
            });
            let targets = [HttpProbeTarget {
                url: format!("http://127.0.0.1:{port}/"),
                host_header: Some(match port_mode {
                    "explicit" => format!("shop.test:{port}"),
                    "default" => "shop.test:80".into(),
                    _ => "shop.test".into(),
                }),
                body_contains: None,
            }];
            let before = snapshot(&targets);
            let after = snapshot(&targets);
            server.join().unwrap();
            assert_eq!(before.http[0].redirect_status, Some(200));
            assert_eq!(
                after.http[0].redirect_status,
                Some(500),
                "{location}, port={port_mode}: {after:?}"
            );
            let regressions = health::regressions_http(&before, &after);
            assert_eq!(regressions.len(), 1, "{regressions:?}");
            assert!(regressions[0].contains("HTTP 500"));
        }
    }
}

#[test]
fn operational_health_targets_refuse_damaged_configuration_and_keep_valid_requirements() {
    let fixture = Fixture::new();
    let path = health::health_probes_path(&fixture.work());
    assert!(
        health::health_targets(&fixture.0, &fixture.work()).is_ok(),
        "missing file is supported"
    );
    fixture.probes(serde_json::json!([{"url":"http://127.0.0.1/shop/","body_contains":"READY"}]));
    let targets = health::health_targets(&fixture.0, &fixture.work()).unwrap();
    assert!(targets
        .iter()
        .any(|t| t.body_contains.as_deref() == Some("READY")));
    fs::write(&path, "{\"probes\":[").unwrap();
    let error = health::health_targets(&fixture.0, &fixture.work())
        .unwrap_err()
        .to_string();
    assert!(error.contains("isn't valid"), "{error}");
    assert!(health::capture(&fixture.0, &fixture.work()).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{\"probes\":[");
}

#[cfg(windows)]
#[test]
fn operational_health_targets_refuse_an_existing_file_that_cannot_be_read() {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = Fixture::new();
    fixture.probes(serde_json::json!([{"url":"http://127.0.0.1/shop/","body_contains":"READY"}]));
    let path = health::health_probes_path(&fixture.work());
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    let error = health::health_targets(&fixture.0, &fixture.work())
        .unwrap_err()
        .to_string();
    assert!(error.contains("can't be read"), "{error}");
    drop(held);
    assert!(health::health_targets(&fixture.0, &fixture.work())
        .unwrap()
        .iter()
        .any(|t| t.body_contains.as_deref() == Some("READY")));
}
