use super::*;

#[test]
#[ignore = "downloads official baseline/current archives and prepares files against a synthetic install only; no HTTP server or database"]
fn official_archives_prepare_against_a_disposable_install_without_changing_source_files() {
    let f = Fixture::new();
    let metadata = super::super::release::list(true).unwrap();
    let php = ComponentVersion::parse("8.2.12").unwrap();
    let version = &metadata
        .releases
        .iter()
        .find(|r| range_contains(&r.php_versions, &php) == Some(true))
        .unwrap()
        .version;
    artifact::pin(&f.work, version, true).unwrap();
    let pin = artifact::load_pins(&f.work)
        .unwrap()
        .into_iter()
        .find(|p| &p.release.version == version)
        .unwrap();
    let raw = artifact::download(&f.work, version).unwrap();
    let baseline = artifact::baseline(&f.work, "5.2.1", false).unwrap();
    let config = std::fs::read(f.root.join("phpMyAdmin/config.inc.php")).unwrap();
    // This is exclusively the fixture's own synthetic install, created above.
    std::fs::remove_dir_all(f.root.join("phpMyAdmin")).unwrap();
    crate::php_update::prepare::copy_tree(&baseline.extracted_dir, &f.root.join("phpMyAdmin"))
        .unwrap();
    std::fs::write(f.root.join("phpMyAdmin/config.inc.php"), config).unwrap();
    let source = FileInventory::capture(&f.root).unwrap();
    let options = PrepareOptions {
        version,
        ..f.options(false)
    };
    let report = build(&f.root, "8.2.12", &pin, &raw, Some(&baseline), &options).unwrap();
    source.verify(&f.root).unwrap();
    assert!(report.files_prepared && report.baseline_verified && !report.ready_to_switch);
    assert!(report.local_patches.is_empty());
    let marker: PreparedMarker =
        serde_json::from_slice(&std::fs::read(report.marker_path).unwrap()).unwrap();
    marker.verify_files_and_source().unwrap();
    assert_eq!(report.validation_eligible, marker.validation_eligible);
    println!(
        "Verified old/new storage SQL: changed={:?}; new table definitions={:?}",
        report.storage_sql_changed, report.added_storage_tables
    );
}

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    work: PathBuf,
    raw: artifact::DownloadReport,
    baseline: artifact::DownloadReport,
    pin: artifact::PinnedRelease,
}

fn write(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

impl Fixture {
    fn new() -> Self {
        let base =
            std::env::temp_dir().join(format!("xampp-pma-prepare-{:016x}", rand::random::<u64>()));
        let root = base.join("install");
        let work = base.join("work");
        let mut releases = Vec::new();
        for (folder, version, flavor) in [("old", "5.2.1", "old"), ("new", "5.2.3", "new")] {
            let dir = work.join(folder);
            write(
                &dir,
                "package.json",
                &format!(r#"{{"version":"{version}"}}"#),
            );
            for file in [
                "index.php",
                "vendor/autoload.php",
                "libraries/test.php",
                "themes/pmahomme/theme.json",
            ] {
                write(&dir, file, flavor);
            }
            write(
                &dir,
                "sql/create_tables.sql",
                if flavor == "old" {
                    "CREATE TABLE `pma__bookmark` (id INT);"
                } else {
                    "CREATE TABLE `pma__bookmark` (id INT); CREATE TABLE IF NOT EXISTS `pma__new` (id INT);"
                },
            );
            write(
                &dir,
                if flavor == "old" {
                    "old-code.php"
                } else {
                    "new-vendor-file.php"
                },
                flavor,
            );
            let inventory_path = work.join(format!("{folder}.files.json"));
            FileInventory::capture(&dir)
                .unwrap()
                .save(&inventory_path)
                .unwrap();
            releases.push(artifact::DownloadReport {
                version: version.into(),
                archive_path: work.join(format!("{folder}.zip")),
                extracted_dir: dir,
                inventory_path,
                baseline_cli_stubs: BTreeSet::new(),
            });
        }
        let raw = releases.pop().unwrap();
        let baseline = releases.pop().unwrap();
        crate::php_update::prepare::copy_tree(&baseline.extracted_dir, &root.join("phpMyAdmin"))
            .unwrap();
        write(&root, "phpMyAdmin/config.inc.php", "<?php\n$cfg['Servers'][1]['auth_type'] = 'cookie';\n$cfg['Servers'][1]['password'] = 'SECRET_DB';\n$cfg['blowfish_secret'] = 'SECRET_COOKIE';\n?>\n");
        write(&root, "phpMyAdmin/index.php", "local patch");
        write(&root, "phpMyAdmin/custom.php", "custom data");
        write(&root, "phpMyAdmin/new-vendor-file.php", "local collision");
        write(&root, "phpMyAdmin/tmp/twig/cache.php", "old compiled cache");
        write(
            &root,
            "phpMyAdmin/themes/custom/theme.json",
            r#"{"supports":["5.2"]}"#,
        );
        write(&root, "phpMyAdmin/themes/custom/style.css", "custom theme");
        write(
            &root,
            "phpMyAdmin/themes/unsupported/theme.json",
            r#"{"supports":["5.1"]}"#,
        );
        for folder in ["php", "mysql", "htdocs"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        write(
            &root,
            "apache/conf/extra/httpd-xampp.conf",
            &format!(
                "Alias /phpmyadmin \"{}/phpMyAdmin/\"\n",
                root.to_string_lossy().replace('\\', "/")
            ),
        );
        let pin = artifact::PinnedRelease {
            release: super::super::release::Release {
                version: "5.2.3".into(),
                php_versions: ">=7.2,<8.4".into(),
                mysql_versions: ">=5.5".into(),
                date: "2025-10-08".into(),
            },
            zip_name: "phpMyAdmin-5.2.3-all-languages.zip".into(),
            download_url:
                "https://files.phpmyadmin.net/phpMyAdmin/5.2.3/phpMyAdmin-5.2.3-all-languages.zip"
                    .into(),
            expected_sha256: "a".repeat(64),
            archive_bytes: 100,
            pinned_at: chrono::Utc::now(),
        };
        write(
            &root,
            "apache/conf/httpd.conf",
            "Include conf/extra/httpd-xampp.conf\n",
        );
        Self {
            base,
            root,
            work,
            raw,
            baseline,
            pin,
        }
    }
    fn options(&self, fix_cookie_secret: bool) -> PrepareOptions<'_> {
        PrepareOptions {
            xampp_root: Some(&self.root),
            work_root: &self.work,
            version: "5.2.3",
            offline: true,
            fix_cookie_secret,
            allow_unsupported_php: false,
            fix_cookie_auth: false,
            fix_retired_settings: false,
        }
    }
    fn build(&self, fix: bool) -> PrepareReport {
        build(
            &self.root,
            "8.2.12",
            &self.pin,
            &self.raw,
            Some(&self.baseline),
            &self.options(fix),
        )
        .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

#[test]
fn prepares_new_vendor_files_and_custom_items_without_transplanting_patches_or_cache() {
    let f = Fixture::new();
    let before = FileInventory::capture(&f.root).unwrap();
    let report = f.build(false);
    assert!(
        report.files_prepared
            && !report.ready_to_switch
            && !report.web_checked
            && !report.storage_checked
    );
    let dir = &report.prepared_dir;
    assert_eq!(
        std::fs::read_to_string(dir.join("index.php")).unwrap(),
        "new"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("new-vendor-file.php")).unwrap(),
        "new"
    );
    assert!(!dir.join("old-code.php").exists());
    assert!(!dir.join("tmp/twig").exists());
    assert!(dir.join("themes/custom/style.css").is_file());
    assert!(!dir.join("themes/unsupported").exists());
    assert!(report.local_patches.contains(&"index.php".into()));
    assert!(report.collisions.contains(&"new-vendor-file.php".into()));
    assert!(report.carried_over.contains(&"custom.php".into()));
    assert!(report.added_storage_tables.contains(&"pma__new".into()));
    assert_eq!(report.storage_sql_changed, Some(true));
    assert_eq!(
        std::fs::read(dir.join("config.inc.php")).unwrap(),
        std::fs::read(f.root.join("phpMyAdmin/config.inc.php")).unwrap()
    );
    before.verify(&f.root).unwrap();
    let marker: PreparedMarker =
        serde_json::from_slice(&std::fs::read(&report.marker_path).unwrap()).unwrap();
    marker.verify_files_and_source().unwrap();
    assert!(!serde_json::to_string(&report).unwrap().contains("SECRET_"));
    assert!(!serde_json::to_string(&marker).unwrap().contains("SECRET_"));
}

#[test]
fn cookie_secret_fix_is_opt_in_and_backed_up_outside_the_prepared_web_folder() {
    let f = Fixture::new();
    let original = std::fs::read(f.root.join("phpMyAdmin/config.inc.php")).unwrap();
    let report = f.build(true);
    let text = std::fs::read_to_string(report.prepared_dir.join("config.inc.php")).unwrap();
    assert_eq!(
        config::Config::parse(&text)
            .unwrap()
            .secret_bytes(false, "blowfish_secret"),
        Some(32)
    );
    assert!(text.contains("SECRET_DB"));
    assert!(!text.contains("SECRET_COOKIE"));
    assert_eq!(
        std::fs::read(
            f.work
                .join("phpmyadmin-prepared/phpMyAdmin-5.2.3.config-original.php")
        )
        .unwrap(),
        original
    );
    assert_eq!(
        std::fs::read(f.root.join("phpMyAdmin/config.inc.php")).unwrap(),
        original
    );
    assert_eq!(report.applied_fixes, ["cookie-secret"]);
    assert!(!report.prepared_dir.join("config-original.php").exists());
}

#[test]
fn manifest_detects_source_drift_and_prepared_corruption() {
    let f = Fixture::new();
    let report = f.build(false);
    let marker: PreparedMarker =
        serde_json::from_slice(&std::fs::read(report.marker_path).unwrap()).unwrap();
    let config = f.root.join("phpMyAdmin/config.inc.php");
    let original = std::fs::read(&config).unwrap();
    std::fs::write(&config, "changed").unwrap();
    assert!(marker.verify_files_and_source().is_err());
    std::fs::write(config, original).unwrap();
    std::fs::write(marker.prepared_dir.join("vendor/autoload.php"), "tampered").unwrap();
    assert!(marker.verify_files_and_source().is_err());
}

#[test]
fn vendor_modifications_or_missing_baselines_cannot_become_switch_ready() {
    let f = Fixture::new();
    write(
        &f.root,
        "phpMyAdmin/vendor/autoload.php",
        "Composer modification",
    );
    let report = f.build(false);
    assert!(!report.validation_eligible);
    assert!(report
        .findings
        .iter()
        .any(|finding| matches!(finding.level, inventory::Level::Blocker)
            && finding.message.contains("vendor")));
    let report = build(&f.root, "8.2.12", &f.pin, &f.raw, None, &f.options(false)).unwrap();
    assert!(!report.baseline_verified && !report.ready_to_switch && !report.validation_eligible);
    assert!(report
        .findings
        .iter()
        .any(|f| f.message.contains("only-in-old fallback")));
}

fn add_baseline_cli_stub(f: &mut Fixture, name: &str, archive_identified: bool) {
    let path = format!("vendor/bin/{name}");
    write(&f.baseline.extracted_dir, &path, "../autoload.php");
    FileInventory::capture(&f.baseline.extracted_dir)
        .unwrap()
        .save(&f.baseline.inventory_path)
        .unwrap();
    if archive_identified {
        f.baseline.baseline_cli_stubs.insert(path);
    }
}

#[test]
fn only_absent_archive_identified_cli_stubs_are_nonblocking_and_remain_visible_in_review() {
    let mut f = Fixture::new();
    for name in ["some-cli-tool", "another-command"] {
        add_baseline_cli_stub(&mut f, name, true);
    }
    let before = FileInventory::capture(&f.root).unwrap();
    let report = f.build(false);
    assert!(report.validation_eligible);
    assert!(!report.ready_to_switch);
    assert_eq!(
        report.omitted_cli_helpers,
        vec!["vendor/bin/another-command", "vendor/bin/some-cli-tool"]
    );
    assert!(report.locally_removed.is_empty());
    assert!(!report
        .findings
        .iter()
        .any(|f| matches!(f.level, inventory::Level::Blocker)));
    let marker: PreparedMarker =
        serde_json::from_slice(&std::fs::read(&report.marker_path).unwrap()).unwrap();
    assert!(marker.validation_eligible);
    before.verify(&f.root).unwrap();
}

#[test]
fn cli_omission_handling_never_exempts_runtime_files_changed_stubs_or_regular_cli_files() {
    for scenario in ["missing runtime", "changed stub", "regular CLI"] {
        let mut f = Fixture::new();
        write(
            &f.baseline.extracted_dir,
            "vendor/runtime-library.php",
            "runtime library",
        );
        write(
            &f.root,
            "phpMyAdmin/vendor/runtime-library.php",
            "runtime library",
        );
        add_baseline_cli_stub(&mut f, "any-command", scenario != "regular CLI");
        if scenario == "missing runtime" {
            std::fs::remove_file(f.root.join("phpMyAdmin/vendor/runtime-library.php")).unwrap();
        }
        if scenario == "changed stub" {
            write(
                &f.root,
                "phpMyAdmin/vendor/bin/any-command",
                "modified code",
            );
        }
        let before = FileInventory::capture(&f.root).unwrap();
        let report = f.build(false);
        assert!(!report.validation_eligible, "{scenario}");
        assert!(
            report
                .findings
                .iter()
                .any(|f| matches!(f.level, inventory::Level::Blocker)
                    && f.message.contains("vendor")),
            "{scenario}"
        );
        before.verify(&f.root).unwrap();
    }
}

#[test]
#[ignore = "downloads official 4.9.2 and 5.2.3; prepares an isolated synthetic install with omitted archive CLI stubs; no XAMPP programs/services/HTTP/database"]
fn official_492_without_cli_helpers_prepares_for_523_without_runtime_integrity_blockers() {
    let f = Fixture::new();
    artifact::pin(&f.work, "5.2.3", true).unwrap();
    let pin = artifact::load_pins(&f.work)
        .unwrap()
        .into_iter()
        .find(|p| p.release.version == "5.2.3")
        .unwrap();
    let raw = artifact::download(&f.work, "5.2.3").unwrap();
    let baseline = artifact::baseline(&f.work, "4.9.2", false).unwrap();
    assert_eq!(baseline.baseline_cli_stubs.len(), 3);
    // Only this fixture-owned directory is replaced; no real install is used.
    std::fs::remove_dir_all(f.root.join("phpMyAdmin")).unwrap();
    crate::php_update::prepare::copy_tree(&baseline.extracted_dir, &f.root.join("phpMyAdmin"))
        .unwrap();
    for path in &baseline.baseline_cli_stubs {
        std::fs::remove_file(f.root.join("phpMyAdmin").join(path)).unwrap();
    }
    write(&f.root, "phpMyAdmin/config.inc.php", "<?php\n$cfg['Servers'][1]['auth_type'] = 'cookie';\n$cfg['blowfish_secret'] = '01234567890123456789012345678901';\n");
    let before = FileInventory::capture(&f.root).unwrap();
    let report = build(
        &f.root,
        "8.3.36",
        &pin,
        &raw,
        Some(&baseline),
        &f.options(false),
    )
    .unwrap();
    assert!(
        report.validation_eligible,
        "{:?}",
        report
            .findings
            .iter()
            .filter(|f| matches!(f.level, inventory::Level::Blocker))
            .map(|f| &f.message)
            .collect::<Vec<_>>()
    );
    assert_eq!(report.omitted_cli_helpers.len(), 3);
    assert!(report.locally_removed.is_empty());
    assert!(report.local_patches.is_empty());
    assert!(!report.ready_to_switch);
    before.verify(&f.root).unwrap();
}

#[test]
fn downgrade_unsupported_php_and_corrupt_raw_trees_are_gated_before_replacing_a_copy() {
    let mut f = Fixture::new();
    f.pin.release.version = "5.2.0".into();
    assert!(build(
        &f.root,
        "8.2.12",
        &f.pin,
        &f.raw,
        Some(&f.baseline),
        &f.options(false)
    )
    .is_err());
    f.pin.release.version = "5.2.3".into();
    assert!(build(
        &f.root,
        "8.4.0",
        &f.pin,
        &f.raw,
        Some(&f.baseline),
        &f.options(false)
    )
    .is_err());
    let mut options = f.options(false);
    options.allow_unsupported_php = true;
    let report = build(
        &f.root,
        "8.4.0",
        &f.pin,
        &f.raw,
        Some(&f.baseline),
        &options,
    )
    .unwrap();
    assert!(report.unsupported_php_confirmed && !report.ready_to_switch);
    write(&f.raw.extracted_dir, "index.php", "corrupt raw files");
    assert!(build(
        &f.root,
        "8.2.12",
        &f.pin,
        &f.raw,
        Some(&f.baseline),
        &f.options(false)
    )
    .is_err());
    assert_eq!(
        std::fs::read_to_string(report.prepared_dir.join("index.php")).unwrap(),
        "new"
    );
}

#[test]
fn cancelled_preparation_publishes_neither_files_nor_a_ready_marker() {
    let f = Fixture::new();
    let control = crate::jobs::JobControl::default();
    control
        .cancel_flag()
        .store(true, std::sync::atomic::Ordering::SeqCst);
    crate::jobs::with_job(control, || {
        assert!(matches!(
            build(
                &f.root,
                "8.2.12",
                &f.pin,
                &f.raw,
                Some(&f.baseline),
                &f.options(false)
            ),
            Err(MigrateError::Cancelled)
        ));
    });
    assert!(!f.work.join("phpmyadmin-prepared").exists());
}

#[cfg(windows)]
#[test]
fn configuration_outputs_are_private_for_every_preparation_fix() {
    use crate::safety_io::tests::{assert_private, grant_users_read};

    for fix in ["none", "cookie-secret", "cookie-auth", "retired-settings"] {
        let f = Fixture::new();
        grant_users_read(&f.work);
        grant_users_read(&f.root);
        let source = f.root.join("phpMyAdmin/config.inc.php");
        crate::safety_io::restrict_to_owner_and_admins(&source).unwrap();
        let source_acl = crate::safety_io::tests::dacl_sddl(&source);
        let original = std::fs::read(&source).unwrap();
        // The retired-setting fix reads vendor defaults, which belong in
        // the inventory just as they do in a real archive.
        write(&f.raw.extracted_dir, "libraries/config.default.php",
            "<?php\n$cfg['Servers'][$i]['auth_type'] = 'cookie';\n$cfg['Servers'][$i]['password'] = '';\n$cfg['blowfish_secret'] = '';\n");
        FileInventory::capture(&f.raw.extracted_dir)
            .unwrap()
            .save(&f.raw.inventory_path)
            .unwrap();
        let options = PrepareOptions {
            fix_cookie_secret: fix == "cookie-secret",
            fix_cookie_auth: fix == "cookie-auth",
            fix_retired_settings: fix == "retired-settings",
            ..f.options(false)
        };
        let report = build(
            &f.root,
            "8.2.12",
            &f.pin,
            &f.raw,
            Some(&f.baseline),
            &options,
        )
        .unwrap();
        assert_private(&report.prepared_dir);
        assert_private(&report.prepared_dir.join("config.inc.php"));
        let backup = f
            .work
            .join("phpmyadmin-prepared/phpMyAdmin-5.2.3.config-original.php");
        if fix == "none" {
            assert!(!backup.exists());
        } else {
            assert_private(&backup);
            assert_eq!(std::fs::read(backup).unwrap(), original);
        }
        assert_eq!(std::fs::read(&source).unwrap(), original);
        assert_eq!(crate::safety_io::tests::dacl_sddl(&source), source_acl);
        let marker: PreparedMarker =
            serde_json::from_slice(&std::fs::read(report.marker_path).unwrap()).unwrap();
        marker.verify_files_and_source().unwrap();
        // The switch's shared copier uses the install's destination
        // permissions, rather than transplanting the private work-file DACL.
        // Thus work privacy does not remove an Apache account's existing
        // inherited access to the installed tree.
        let incoming = f.root.join("phpMyAdmin-incoming-acl-test");
        crate::component_swap::copy_verified(
            &marker.prepared_dir,
            &incoming,
            &marker.prepared_files,
        )
        .unwrap();
        assert!(
            crate::safety_io::tests::dacl_sddl(&incoming.join("config.inc.php")).contains(";;;BU)")
        );
    }
}

#[cfg(windows)]
#[test]
fn existing_explicitly_readable_configs_are_secured_even_when_preparation_fails() {
    use crate::safety_io::tests::{assert_private, dacl_sddl, grant_users_read};

    let f = Fixture::new();
    grant_users_read(&f.work);
    let report = f.build(true);
    let config = report.prepared_dir.join("config.inc.php");
    let backup = f
        .work
        .join("phpmyadmin-prepared/phpMyAdmin-5.2.3.config-original.php");
    let original_config = std::fs::read(&config).unwrap();
    let original_backup = std::fs::read(&backup).unwrap();
    for path in [&config, &backup] {
        let output = std::process::Command::new("icacls")
            .arg(path)
            .args(["/grant", "*S-1-5-32-545:R"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(dacl_sddl(path).contains(";;;BU)"));
    }
    // Fail after writing the new scratch config, before publication.
    let sql = f.raw.extracted_dir.join("sql/create_tables.sql");
    std::fs::write(sql, [0xff, 0xfe]).unwrap();
    FileInventory::capture(&f.raw.extracted_dir)
        .unwrap()
        .save(&f.raw.inventory_path)
        .unwrap();
    // No optional fixes: the pre-existing original-config backup must still
    // be protected, without rewriting or deleting its useful contents.
    assert!(build(
        &f.root,
        "8.2.12",
        &f.pin,
        &f.raw,
        Some(&f.baseline),
        &f.options(false),
    )
    .is_err());
    assert_private(&config);
    assert_private(&backup);
    assert_eq!(std::fs::read(config).unwrap(), original_config);
    assert_eq!(std::fs::read(backup).unwrap(), original_backup);
    assert!(!std::fs::read_dir(f.work.join("phpmyadmin-prepared"))
        .unwrap()
        .any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".prepare-")));
}

#[test]
fn an_unusable_private_preparation_directory_refuses_before_copying_secrets() {
    let f = Fixture::new();
    let before = FileInventory::capture(&f.root).unwrap();
    write(
        &f.work,
        "phpmyadmin-prepared",
        "a file blocks directory creation",
    );
    assert!(build(
        &f.root,
        "8.2.12",
        &f.pin,
        &f.raw,
        Some(&f.baseline),
        &f.options(true),
    )
    .is_err());
    before.verify(&f.root).unwrap();
    assert_eq!(
        std::fs::read_to_string(f.work.join("phpmyadmin-prepared")).unwrap(),
        "a file blocks directory creation"
    );
}
