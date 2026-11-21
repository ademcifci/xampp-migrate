//! Disposable Apache authorization proof. Reads only an extracted vendor Apache;
//! never uses an installed configuration, service, hosts file or production port.
#![cfg(windows)]

use std::path::Path;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};
use xampp_toolbox::local_sites::conf::{sites_conf, Ports, Site};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn fwd(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[test]
#[ignore = "requires XAMPP_TOOLBOX_TEST_VENDOR_ROOT pointing to an extracted vendor XAMPP"]
fn nested_private_sites_stay_private_through_public_domains_and_aliases() {
    let vendor = std::path::PathBuf::from(
        std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT").expect("vendor fixture required"),
    );
    let apache = vendor.join("apache");
    let base =
        std::env::temp_dir().join(format!("xt-pass22-apache-{:016x}", rand::random::<u64>()));
    let htdocs = base.join("htdocs");
    let parent = htdocs.join("workspace");
    let private = parent.join("private-shop");
    let changed = htdocs.join("changed");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::create_dir_all(&changed).unwrap();
    std::fs::write(
        private.join(".htaccess"),
        "Require all granted\n<Files \"secret.txt\">\nRequire all denied\n</Files>\n",
    )
    .unwrap();
    std::fs::write(private.join("probe.txt"), "private fixture").unwrap();
    std::fs::write(private.join("secret.txt"), "project denied fixture").unwrap();
    std::fs::write(parent.join("public.txt"), "public fixture").unwrap();
    std::fs::write(changed.join("public.txt"), "changed public fixture").unwrap();
    xampp_toolbox::htdocs_links::make_junction(&changed.join("shortcut"), &private).unwrap();
    let issued =
        xampp_toolbox::local_https::cert::issue(&["localhost".into()], "nested site fixture")
            .unwrap();
    std::fs::write(base.join("server.crt"), issued.server_pem).unwrap();
    std::fs::write(base.join("server.key"), issued.server_key_pem).unwrap();
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    // Site order, editing the public root, and local-client access are all exercised.
    for (reverse, edited, emulate_network) in [
        (false, false, true),
        (true, false, true),
        (true, true, true),
        (false, false, false),
    ] {
        let a = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let b = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (http, https) = (
            a.local_addr().unwrap().port(),
            b.local_addr().unwrap().port(),
        );
        let mut sites = vec![
            Site {
                domain: "private.test".into(),
                folder: private.clone(),
                https: true,
                path_prefixes: vec![],
                local_only: true,
                added_at: chrono::Utc::now(),
            },
            Site {
                domain: "workspace.test".into(),
                folder: if edited {
                    changed.clone()
                } else {
                    parent.clone()
                },
                https: true,
                path_prefixes: vec!["/legacy/".into()],
                local_only: false,
                added_at: chrono::Utc::now(),
            },
        ];
        if reverse {
            sites.reverse();
        }
        let cert = xampp_toolbox::local_sites::conf::CertFiles {
            crt: fwd(&base.join("server.crt")),
            key: fwd(&base.join("server.key")),
        };
        let mut generated = sites_conf(
            &sites,
            &Ports {
                http,
                https: Some(https),
            },
            Some(&cert),
            &htdocs,
            true,
        )
        .unwrap();
        if emulate_network {
            generated = generated.replace("Require local", "Require ip 192.0.2.1");
        }
        let modules = ["authz_core", "authz_host", "mime", "dir", "alias", "ssl"]
            .iter()
            .map(|m| {
                format!(
                    "LoadModule {m}_module \"{}/modules/mod_{m}.so\"\n",
                    fwd(&apache)
                )
            })
            .collect::<String>();
        let conf = format!("ServerRoot \"{}\"\nServerName localhost\nListen 127.0.0.1:{http}\nListen 127.0.0.1:{https}\nPidFile \"{}/httpd.pid\"\nErrorLog \"{}/error.log\"\n{modules}TypesConfig \"{}/conf/mime.types\"\nDocumentRoot \"{}\"\n<Directory \"{}\">\nOptions FollowSymLinks\nAllowOverride All\nRequire all granted\n</Directory>\n{generated}",fwd(&apache),fwd(&base),fwd(&base),fwd(&apache),fwd(&htdocs),fwd(&htdocs));
        let config = base.join("httpd.conf");
        std::fs::write(&config, conf).unwrap();
        drop((a, b));
        let mut server = Server(
            std::process::Command::new(apache.join("bin/httpd.exe"))
                .args(["-X", "-f"])
                .arg(&config)
                .current_dir(&base)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if client
                .get(format!("http://127.0.0.1:{http}/"))
                .send()
                .is_ok()
            {
                break;
            }
            assert!(
                server.0.try_wait().unwrap().is_none(),
                "Apache exited: {}",
                std::fs::read_to_string(base.join("error.log")).unwrap_or_default()
            );
            assert!(Instant::now() < deadline, "Apache did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        let nested = if edited { "shortcut" } else { "private-shop" };
        for (scheme, port) in [("http", http), ("https", https)] {
            for (host, path) in [
                ("private.test", "/probe.txt".into()),
                ("workspace.test", format!("/{nested}/probe.txt")),
                ("workspace.test", format!("/legacy/{nested}/probe.txt")),
            ] {
                let response = client
                    .get(format!("{scheme}://127.0.0.1:{port}{path}"))
                    .header("Host", host)
                    .send()
                    .unwrap();
                assert_eq!(
                    response.status().as_u16(),
                    if emulate_network { 403 } else { 200 },
                    "{scheme} {host}{path}"
                );
            }
            let public = client
                .get(format!("{scheme}://127.0.0.1:{port}/public.txt"))
                .header("Host", "workspace.test")
                .send()
                .unwrap();
            assert_eq!(
                public.status().as_u16(),
                200,
                "unrelated parent content stays public"
            );
            let denied = client
                .get(format!("{scheme}://127.0.0.1:{port}/{nested}/secret.txt"))
                .header("Host", "workspace.test")
                .send()
                .unwrap();
            assert_eq!(denied.status().as_u16(), 403, "project denial survives");
        }
        let response = client
            .get(format!(
                "http://127.0.0.1:{http}/workspace/private-shop/probe.txt"
            ))
            .header("Host", "localhost")
            .send()
            .unwrap();
        assert_eq!(
            response.status().as_u16(),
            if emulate_network { 403 } else { 200 }
        );
        drop(server);
    }
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
#[ignore = "requires XAMPP_TOOLBOX_TEST_VENDOR_ROOT pointing to an extracted vendor XAMPP"]
fn htaccess_grants_cannot_override_local_only_on_vhost_or_htdocs_routes() {
    let vendor = std::path::PathBuf::from(
        std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT").expect("vendor fixture required"),
    );
    let apache = vendor.join("apache");
    let base =
        std::env::temp_dir().join(format!("xt-pass19-apache-{:016x}", rand::random::<u64>()));
    let htdocs = base.join("htdocs");
    let shop = htdocs.join("shop");
    std::fs::create_dir_all(shop.join("plugin")).unwrap();
    std::fs::write(
        shop.join(".htaccess"),
        "Require all granted\n<Files \"private.txt\">\nRequire all denied\n</Files>\n",
    )
    .unwrap();
    std::fs::write(
        shop.join("plugin/.htaccess"),
        "<FilesMatch \"txt$\">\nRequire all granted\n</FilesMatch>\n",
    )
    .unwrap();
    for name in ["index.html", "probe.txt", "plugin/probe.txt", "private.txt"] {
        std::fs::write(shop.join(name), "fixture").unwrap();
    }
    std::fs::create_dir_all(htdocs.join("group")).unwrap();
    std::fs::create_dir_all(htdocs.join("unrelated")).unwrap();
    std::fs::write(htdocs.join("unrelated/probe.txt"), "public control").unwrap();
    xampp_toolbox::htdocs_links::make_junction(&htdocs.join("direct"), &shop).unwrap();
    xampp_toolbox::htdocs_links::make_junction(&htdocs.join("group/nested"), &shop).unwrap();
    xampp_toolbox::htdocs_links::make_junction(&htdocs.join("child"), &shop.join("plugin"))
        .unwrap();
    xampp_toolbox::htdocs_links::make_junction(
        &htdocs.join("mixed"),
        &std::path::PathBuf::from(shop.to_string_lossy().to_uppercase()),
    )
    .unwrap();
    let shared = base.join("shared");
    let longer = base.join("longer");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::create_dir_all(&longer).unwrap();
    xampp_toolbox::htdocs_links::make_junction(&shared.join("shortcut"), &shop).unwrap();
    xampp_toolbox::htdocs_links::make_junction(&longer.join("next"), &shared).unwrap();
    xampp_toolbox::htdocs_links::make_junction(&htdocs.join("shared"), &shared).unwrap();
    xampp_toolbox::htdocs_links::make_junction(&htdocs.join("longer"), &longer).unwrap();
    // Cyclic layouts are refused before a configuration can be installed.
    xampp_toolbox::htdocs_links::make_junction(&shared.join("cycle"), &htdocs).unwrap();
    let restricted = Site {
        domain: "shop.test".into(),
        folder: shop.clone(),
        https: false,
        path_prefixes: vec![],
        local_only: true,
        added_at: chrono::Utc::now(),
    };
    assert!(sites_conf(
        &[restricted],
        &Ports {
            http: 80,
            https: None
        },
        None,
        &htdocs,
        true
    )
    .unwrap_err()
    .to_string()
    .contains("cycle"));
    std::fs::remove_dir(shared.join("cycle")).unwrap();
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    for (local_only, emulate_network) in [(true, true), (true, false), (false, false)] {
        let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = reservation.local_addr().unwrap().port();
        let site = Site {
            domain: "shop.test".into(),
            folder: shop.clone(),
            https: false,
            path_prefixes: vec![],
            local_only,
            added_at: chrono::Utc::now(),
        };
        let mut generated = sites_conf(
            &[site],
            &Ports {
                http: port,
                https: None,
            },
            None,
            &htdocs,
            true,
        )
        .unwrap();
        if emulate_network {
            // Deny this loopback request at exactly the same authorization
            // positions that Require local denies an actual LAN request.
            generated = generated.replace("Require local", "Require ip 192.0.2.1");
        }
        let modules = ["authz_core", "authz_host", "mime", "dir"]
            .iter()
            .map(|m| {
                format!(
                    "LoadModule {m}_module \"{}/modules/mod_{m}.so\"\n",
                    fwd(&apache)
                )
            })
            .collect::<String>();
        let conf = format!("ServerRoot \"{}\"\nServerName localhost\nListen 127.0.0.1:{port}\nPidFile \"{}/httpd.pid\"\nErrorLog \"{}/error.log\"\n{modules}TypesConfig \"{}/conf/mime.types\"\nDocumentRoot \"{}\"\n<Directory \"{}\">\nOptions FollowSymLinks\nAllowOverride All\nRequire all granted\n</Directory>\n{generated}", fwd(&apache), fwd(&base), fwd(&base), fwd(&apache), fwd(&htdocs), fwd(&htdocs));
        let config = base.join("httpd.conf");
        std::fs::write(&config, conf).unwrap();
        drop(reservation);
        let mut server = Server(
            std::process::Command::new(apache.join("bin/httpd.exe"))
                .args(["-X", "-f"])
                .arg(fwd(&config))
                .current_dir(&base)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if client
                .get(format!("http://127.0.0.1:{port}/"))
                .send()
                .is_ok()
            {
                break;
            }
            assert!(
                server.0.try_wait().unwrap().is_none(),
                "Apache exited: {}",
                std::fs::read_to_string(base.join("error.log")).unwrap_or_default()
            );
            assert!(Instant::now() < deadline, "Apache did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        for (host, paths) in [
            ("shop.test", vec!["/probe.txt", "/plugin/probe.txt"]),
            (
                "localhost",
                vec![
                    "/shop",
                    "/shop/probe.txt",
                    "/SHOP/probe.txt",
                    "/shop/plugin/probe.txt",
                    "/direct/probe.txt",
                    "/group/nested/probe.txt",
                    "/GROUP/NESTED/probe.txt",
                    "/child/probe.txt",
                    "/mixed/probe.txt",
                    "/shared/shortcut/plugin/probe.txt",
                    "/longer/next/shortcut/probe.txt",
                ],
            ),
        ] {
            for path in paths {
                let response = client
                    .get(format!("http://127.0.0.1:{port}{path}"))
                    .header("Host", host)
                    .send()
                    .unwrap();
                if emulate_network {
                    assert_eq!(response.status().as_u16(), 403, "{host}{path}");
                } else {
                    assert!(
                        response.status().is_success() || response.status().is_redirection(),
                        "{host}{path}: {}",
                        response.status()
                    );
                }
            }
        }
        let public = client
            .get(format!("http://127.0.0.1:{port}/unrelated/probe.txt"))
            .header("Host", "localhost")
            .send()
            .unwrap();
        assert_eq!(
            public.status().as_u16(),
            200,
            "unrelated content stays public"
        );
        let denied = client
            .get(format!("http://127.0.0.1:{port}/private.txt"))
            .header("Host", "shop.test")
            .send()
            .unwrap();
        assert_eq!(
            denied.status().as_u16(),
            403,
            "project's own denial survives"
        );
        drop(server);
    }
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
#[ignore = "requires XAMPP_TOOLBOX_TEST_VENDOR_ROOT pointing to an extracted vendor XAMPP"]
fn http_to_local_https_detects_php_errors_in_the_destination() {
    use xampp_toolbox::health::{
        probe_http, regressions_http, DbProbe, HealthSnapshot, HttpProbeTarget,
    };
    let vendor = std::path::PathBuf::from(
        std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT").expect("vendor fixture required"),
    );
    let apache = vendor.join("apache");
    let base = std::env::temp_dir().join(format!("xt-pass21-https-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&base).unwrap();
    let issued =
        xampp_toolbox::local_https::cert::issue(&["localhost".into()], "health fixture").unwrap();
    std::fs::write(base.join("server.crt"), issued.server_pem).unwrap();
    std::fs::write(base.join("server.key"), issued.server_key_pem).unwrap();
    let http = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let https = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = http.local_addr().unwrap().port();
    let tls_port = https.local_addr().unwrap().port();
    let modules = ["authz_core", "authz_host", "alias", "ssl"]
        .iter()
        .map(|m| {
            format!(
                "LoadModule {m}_module \"{}/modules/mod_{m}.so\"\n",
                fwd(&apache)
            )
        })
        .collect::<String>();
    let conf = format!("ServerRoot \"{}\"\nServerName localhost\nListen 127.0.0.1:{port}\nListen 127.0.0.1:{tls_port}\nPidFile \"{}/httpd.pid\"\nErrorLog \"{}/error.log\"\n{modules}<Directory \"{}\">\nRequire all granted\n</Directory>\n<VirtualHost *:{port}>\nRedirect / https://127.0.0.1:{tls_port}/\n</VirtualHost>\n<VirtualHost *:{tls_port}>\nDocumentRoot \"{}\"\nSSLEngine on\nSSLCertificateFile \"{}/server.crt\"\nSSLCertificateKeyFile \"{}/server.key\"\n</VirtualHost>\n", fwd(&apache), fwd(&base), fwd(&base), fwd(&base), fwd(&base), fwd(&base), fwd(&base));
    let config = base.join("httpd.conf");
    std::fs::write(&config, conf).unwrap();
    std::fs::write(base.join("page.txt"), "healthy").unwrap();
    drop(http);
    drop(https);
    let mut server = Server(
        std::process::Command::new(apache.join("bin/httpd.exe"))
            .args(["-X", "-f"])
            .arg(fwd(&config))
            .current_dir(&base)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let target = HttpProbeTarget {
        url: format!("http://127.0.0.1:{port}/page.txt"),
        host_header: None,
        body_contains: None,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let before = loop {
        let probe = probe_http(std::slice::from_ref(&target)).remove(0);
        if probe.redirect_status == Some(200) {
            break probe;
        }
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "Apache exited: {}",
            std::fs::read_to_string(base.join("error.log")).unwrap_or_default()
        );
        assert!(Instant::now() < deadline, "Apache did not start: {probe:?}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(before.php_error, Some(false));
    let snapshot = |probe| HealthSnapshot {
        taken_at: chrono::Utc::now(),
        http: vec![probe],
        db: DbProbe {
            host: None,
            port: 3306,
            responding: true,
            detail: String::new(),
        },
        weak_http_baseline: false,
        apache_listen_endpoints: vec![],
        mariadb_endpoint_note: None,
    };
    let baseline = snapshot(before);
    assert!(regressions_http(
        &baseline,
        &snapshot(probe_http(std::slice::from_ref(&target)).remove(0))
    )
    .is_empty());
    for body in [
        "<b>Fatal error</b>: Uncaught Error",
        "<b>Parse error</b>: syntax error",
    ] {
        std::fs::write(base.join("page.txt"), body).unwrap();
        let after = probe_http(std::slice::from_ref(&target)).remove(0);
        assert_eq!(after.redirect_status, Some(200));
        assert_eq!(after.php_error, Some(true));
        assert_eq!(regressions_http(&baseline, &snapshot(after)).len(), 1);
    }
    drop(server);
    std::fs::remove_dir_all(base).unwrap();
}
