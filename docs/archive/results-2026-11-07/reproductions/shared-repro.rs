use std::path::Path;

fn main() {
    let work = Path::new(".local-work/audit-2026-11-07/repro-logs");
    let fake_secret = "audit-fixture-ENV-SECRET-61083";
    std::env::set_var("XAMPP_TOOLBOX_DB_PASSWORD", fake_secret);
    let status = xampp_toolbox::diagnostics::init(work, "audit-fixture");
    assert!(status.error.is_none(), "{:?}", status.error);
    xampp_toolbox::diagnostics::record("fixture", "fixture", fake_secret);
    let contents = std::fs::read_to_string(&status.path).unwrap();
    println!("environment secret appears verbatim: {}", contents.contains(fake_secret));
    assert!(contents.contains(fake_secret), "candidate did not reproduce");
    println!("IPv6 loopback probe accepted: {}", xampp_toolbox::health::validate_health_probe_url("http://[::1]/").is_ok());
    assert!(xampp_toolbox::health::validate_health_probe_url("http://[::1]/").is_err());
    let source = Path::new(".local-work/audit-2026-11-07/nested-content-fixture/source");
    let preview = Path::new(".local-work/audit-2026-11-07/nested-content-fixture/preview");
    std::fs::create_dir_all(source.join("MercuryMail/MAIL/alice")).unwrap();
    std::fs::create_dir_all(preview.join("MercuryMail")).unwrap();
    std::fs::write(source.join("MercuryMail/MAIL/alice/only-message.txt"), "audit fixture payload").unwrap();
    let differences = xampp_toolbox::config_diff::compare(source, preview);
    println!("production-only nested content reported: {:?}", differences.content_only_in_current);
    assert!(differences.content_only_in_current.is_empty());
    let mysql = preview.join("mysql");
    let data = preview.join("data");
    let tmp = preview.join("tmp");
    let ini = xampp_toolbox::mariadb_update::ini::retarget("[mysqld]\n", source, &xampp_toolbox::mariadb_update::ini::Target {
        mysql_dir: &mysql, data_dir: &data, tmp_dir: &tmp, port: 3307
    }).unwrap();
    let port = xampp_toolbox::mariadb_update::ini::server_option(&ini, "port");
    println!("retargeted portless server has explicit port: {port:?}");
    assert!(port.is_none());
    let htdocs = source.join("htdocs");
    std::fs::create_dir_all(htdocs.join("shop")).unwrap();
    std::fs::write(htdocs.join("shop/wp-config.php"), "<?php\ndefine('DB_NAME', 'shop');\ndefine('DB_USER', 'shop');\ndefine('DB_HOST', 'localhost');\n").unwrap();
    let scan = xampp_toolbox::wordpress::scan_wordpress_sites(&htdocs, &preview, &["shop".into()]).unwrap();
    println!("ordinary excluded top-level WordPress site status: {:?}", scan.sites[0].status);
    assert!(matches!(scan.sites[0].status, xampp_toolbox::wordpress::WordPressSiteStatus::Nested));
}
