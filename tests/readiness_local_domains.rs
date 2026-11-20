//! Opt-in readiness probe. Copies vendor Apache programs into a disposable
//! loopback-only fixture; never edits source sites, system hosts, trust or services.
#![cfg(windows)]
use std::path::{Path, PathBuf};
use xampp_toolbox::{
    local_https::{self, TrustScope},
    local_sites::{self, AddOptions},
    php_update::test_instance::{ApacheControl, InstanceApache, TestInstance, MARKER_FILE},
};

struct Fixture {
    base: PathBuf,
    apache: Option<InstanceApache>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(apache) = &self.apache {
            let _ = apache.stop();
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}
fn fwd(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
fn get(domain: &str, scheme: &str, port: u16, path: &str, authority: &[u8]) -> String {
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .resolve(domain, ([127, 0, 0, 1], port).into())
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_der(authority).unwrap())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap();
    client
        .get(format!("{scheme}://{domain}:{port}{path}"))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .unwrap()
}

#[test]
#[ignore = "requires XAMPP_TOOLBOX_TEST_VENDOR_ROOT; runs copied Apache on disposable loopback ports, with scratch hosts and no trust changes"]
fn dashboard_aliases_and_domain_edits_work_over_real_http_and_https() {
    let vendor = PathBuf::from(
        std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT").expect("select a vendor XAMPP tree"),
    );
    assert!(vendor.join("apache/bin/httpd.exe").is_file());
    let base = std::env::temp_dir().join(format!(
        "xampp-domain-readiness-{:016x}",
        rand::random::<u64>()
    ));
    let root = base.join("install");
    let work = base.join("work");
    let hosts = base.join("scratch-hosts");
    let mut fixture = Fixture {
        base: base.clone(),
        apache: None,
    };
    let inputs = ["apache/bin", "apache/modules"];
    let before: Vec<_> = inputs
        .iter()
        .map(|p| xampp_toolbox::file_inventory::FileInventory::capture(&vendor.join(p)).unwrap())
        .collect();
    for path in inputs {
        xampp_toolbox::jobs::robocopy_mirror(
            &vendor.join(path),
            &root.join(path),
            &base.join(format!("copy-{}.log", path.replace('/', "-"))),
        )
        .unwrap();
    }
    for path in [
        "apache/conf/extra",
        "apache/logs",
        "php",
        "mysql",
        "htdocs/dashboard/stylesheets",
        "htdocs/changed/stylesheets",
        "cert",
    ] {
        std::fs::create_dir_all(root.join(path)).unwrap();
    }
    std::fs::create_dir_all(&work).unwrap();
    std::fs::copy(
        vendor.join("apache/conf/mime.types"),
        root.join("apache/conf/mime.types"),
    )
    .unwrap();
    let a = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let b = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (http, https) = (
        a.local_addr().unwrap().port(),
        b.local_addr().unwrap().port(),
    );
    let issued =
        local_https::cert::issue(&["localhost".into()], "disposable domain readiness").unwrap();
    std::fs::write(root.join("cert/server.crt"), issued.server_pem).unwrap();
    std::fs::write(root.join("cert/server.key"), issued.server_key_pem).unwrap();
    let mut conf = format!("ServerRoot \"{}\"\nListen 127.0.0.1:{http}\nServerName localhost\nPidFile logs/httpd.pid\nErrorLog logs/error.log\nLogLevel warn\n", fwd(&root.join("apache")));
    for module in [
        "authz_core",
        "authz_host",
        "alias",
        "dir",
        "mime",
        "log_config",
        "ssl",
    ] {
        conf.push_str(&format!(
            "LoadModule {module}_module modules/mod_{module}.so\n"
        ));
    }
    conf.push_str(&format!("DocumentRoot \"{}\"\n<Directory \"{}\">\nRequire all granted\nAllowOverride None\n</Directory>\nDirectoryIndex index.html\nTypesConfig conf/mime.types\nInclude conf/extra/httpd-ssl.conf\n", fwd(&root.join("htdocs")), fwd(&root.join("htdocs"))));
    std::fs::write(root.join("apache/conf/httpd.conf"), conf).unwrap();
    std::fs::write(root.join("apache/conf/extra/httpd-ssl.conf"), format!("Listen 127.0.0.1:{https}\n<VirtualHost *:{https}>\nServerName localhost\nDocumentRoot \"{}\"\nSSLEngine on\nSSLCertificateFile \"{}\"\nSSLCertificateKeyFile \"{}\"\n</VirtualHost>\n", fwd(&root.join("htdocs")), fwd(&root.join("cert/server.crt")), fwd(&root.join("cert/server.key")))).unwrap();
    let original_html =
        "<html><link href='/dashboard/stylesheets/all.css'><body>dashboard-fixture</body></html>";
    std::fs::write(root.join("htdocs/dashboard/index.html"), original_html).unwrap();
    std::fs::write(
        root.join("htdocs/dashboard/stylesheets/all.css"),
        "/* dashboard-asset */",
    )
    .unwrap();
    std::fs::write(root.join("htdocs/changed/index.html"), "changed-fixture").unwrap();
    std::fs::write(
        root.join("htdocs/changed/stylesheets/all.css"),
        "/* changed-asset */",
    )
    .unwrap();
    let initial_hosts = "127.0.0.1 localhost\n10.0.0.2 unrelated.test\n";
    std::fs::write(&hosts, initial_hosts).unwrap();
    std::fs::write(
        root.join(MARKER_FILE),
        serde_json::to_vec(&TestInstance {
            source: vendor.clone(),
            port: http,
            ssl_port: Some(https),
            created_at: chrono::Utc::now(),
        })
        .unwrap(),
    )
    .unwrap();
    drop((a, b));
    fixture.apache = InstanceApache::for_root(&root);
    let apache = fixture.apache.as_ref().unwrap();
    apache.config_test().unwrap();
    apache.start().unwrap();
    let folder = root.join("htdocs/dashboard");
    let check = local_sites::check(
        Some(&root),
        &work,
        "dashboard.test",
        &folder,
        true,
        Some(&hosts),
        false,
    )
    .unwrap();
    assert!(check.ok, "{:?}", check.findings);
    assert_eq!(check.path_suggestions[0].prefix, "/dashboard/");
    let options = |domain: &str, folder: PathBuf, https| AddOptions {
        xampp_root: Some(&root),
        work_root: &work,
        domain: domain.into(),
        folder,
        https,
        local_only: Some(false),
        scope: TrustScope::CurrentUser,
        allow_production_writes: false,
        allow_outside_htdocs: false,
        hosts_file: Some(hosts.clone()),
        skip_trust: true,
    };
    let added = local_sites::save(
        options("dashboard.test", folder.clone(), true),
        None,
        vec!["/dashboard/".into()],
    )
    .unwrap();
    assert_eq!(added.url, format!("https://dashboard.test:{https}/"));
    let authority = local_https::load_state(&work).unwrap().authority().unwrap();
    for (scheme, port) in [("http", http), ("https", https)] {
        assert!(get("dashboard.test", scheme, port, "/", &authority).contains("dashboard-fixture"));
        assert!(get(
            "dashboard.test",
            scheme,
            port,
            "/dashboard/stylesheets/all.css",
            &authority
        )
        .contains("dashboard-asset"));
    }
    let changed = root.join("htdocs/changed");
    local_sites::save(
        options("renamed.test", changed.clone(), true),
        Some("dashboard.test".into()),
        vec!["/legacy/".into()],
    )
    .unwrap();
    let authority = local_https::load_state(&work).unwrap().authority().unwrap();
    for (scheme, port) in [("http", http), ("https", https)] {
        assert_eq!(
            get("renamed.test", scheme, port, "/", &authority),
            "changed-fixture"
        );
        assert!(get(
            "renamed.test",
            scheme,
            port,
            "/legacy/stylesheets/all.css",
            &authority
        )
        .contains("changed-asset"));
    }
    let text = std::fs::read_to_string(&hosts).unwrap();
    assert!(!text.contains("dashboard.test"));
    assert!(text.contains("renamed.test") && text.contains("unrelated.test"));
    local_sites::save(
        options("renamed.test", changed, false),
        Some("renamed.test".into()),
        vec![],
    )
    .unwrap();
    let state = local_sites::checked_state(&work).unwrap().unwrap();
    assert_eq!(state.sites.len(), 1);
    assert!(!state.sites[0].https && state.sites[0].path_prefixes.is_empty());
    assert_eq!(
        get("renamed.test", "http", http, "/", &authority),
        "changed-fixture"
    );
    local_sites::remove(Some(&root), &work, "renamed.test", false, Some(&hosts)).unwrap();
    assert_eq!(std::fs::read_to_string(&hosts).unwrap(), initial_hosts);
    assert_eq!(
        std::fs::read_to_string(folder.join("index.html")).unwrap(),
        original_html
    );
    for (input, inventory) in inputs.iter().zip(before) {
        inventory
            .verify(&vendor.join(input))
            .expect("vendor input changed");
    }
    println!("Real HTTP/HTTPS root and aliases, name/folder edits, HTTPS disable, mapping removal and site removal passed; vendor inputs unchanged.");
}
