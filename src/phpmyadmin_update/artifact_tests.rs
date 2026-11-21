use super::*;

#[test]
fn cached_baselines_are_separate_from_update_pins_and_refuse_corrupt_trust_records() {
    let f = Fixture::new();
    let (archive, pin) = f.zip(None, "5.2.3");
    let record = BaselineRecord {
        version: "5.2.3".into(),
        expected_sha256: pin.expected_sha256,
        archive_bytes: std::fs::metadata(&archive).unwrap().len(),
        verified_at: chrono::Utc::now(),
    };
    let path = work_path(
        &f.work,
        "phpmyadmin-baselines/phpMyAdmin-5.2.3.verified.json",
    )
    .unwrap();
    crate::safety_io::atomic_write(&path, &serde_json::to_vec(&record).unwrap()).unwrap();
    let report = baseline(&f.work, "5.2.3", true).unwrap();
    assert!(report
        .extracted_dir
        .starts_with(f.work.join("phpmyadmin-baselines")));
    assert!(load_pins(&f.work).unwrap().is_empty());
    assert!(baseline(&f.work, "5.2.1", true).is_err());
    std::fs::write(&path, b"broken trust record").unwrap();
    assert!(matches!(
        baseline(&f.work, "5.2.3", true),
        Err(MigrateError::GateBlocked(_))
    ));
}

#[test]
#[ignore = "downloads archived 5.2.1 for comparison only, into a disposable folder; no XAMPP process, service or database"]
fn official_archived_baseline_is_verified_without_creating_an_update_pin() {
    let f = Fixture::new();
    let report = baseline(&f.work, "5.2.1", false).unwrap();
    assert_eq!(report.version, "5.2.1");
    assert!(report.extracted_dir.join("index.php").is_file());
    let cached = baseline(&f.work, "5.2.1", true).unwrap();
    assert_eq!(report.extracted_dir, cached.extracted_dir);
    assert!(load_pins(&f.work).unwrap().is_empty());
}

#[test]
#[ignore = "downloads the current official release into a disposable work folder; no XAMPP process, service or database is used"]
fn official_release_can_be_pinned_downloaded_and_extracted() {
    let f = Fixture::new();
    let metadata = release::list(true).unwrap();
    let version = &metadata.releases[0].version;
    let pinned = pin(&f.work, version, true).unwrap();
    assert!(pinned.pinned);
    let report = download(&f.work, version).unwrap();
    let inventory: crate::file_inventory::FileInventory =
        serde_json::from_slice(&std::fs::read(&report.inventory_path).unwrap()).unwrap();
    inventory.verify(&report.extracted_dir).unwrap();
    assert!(report.extracted_dir.join("vendor/autoload.php").is_file());
    assert_eq!(load_pins(&f.work).unwrap()[0].release.version, *version);
}

struct Fixture {
    work: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let work =
            std::env::temp_dir().join(format!("xampp-pma-artifact-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(work.join("phpmyadmin-downloads")).unwrap();
        Self { work }
    }
    fn metadata() -> Release {
        Release {
            version: "5.2.3".into(),
            php_versions: ">=7.2,<8.4".into(),
            mysql_versions: ">=5.5".into(),
            date: "2025-10-08".into(),
        }
    }
    fn zip(&self, extra: Option<&str>, package_version: &str) -> (PathBuf, PinnedRelease) {
        let version = "5.2.3";
        let path = self
            .work
            .join("phpmyadmin-downloads")
            .join(archive_name(version).unwrap());
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let opts: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
        let root = "phpMyAdmin-5.2.3-all-languages";
        for (file, bytes) in [
            ("index.php", "<?php".to_string()),
            (
                "package.json",
                format!(r#"{{"version":"{package_version}"}}"#),
            ),
            ("vendor/autoload.php", "<?php".into()),
            (
                "sql/create_tables.sql",
                "CREATE TABLE pma__test (id INT);".into(),
            ),
            ("libraries/test.php", "<?php".into()),
        ] {
            zip.start_file(format!("{root}/{file}"), opts).unwrap();
            zip.write_all(bytes.as_bytes()).unwrap();
        }
        if let Some(name) = extra {
            zip.start_file(name, opts).unwrap();
            zip.write_all(b"unsafe entry").unwrap();
        }
        zip.finish().unwrap();
        let hash = crate::hash::sha256_file(&path).unwrap();
        let checksum = format!("{hash}  {}\n", archive_name(version).unwrap());
        let html = format!(
            r#"<a href="{}" data-sha256="{hash}">zip</a>"#,
            archive_url(version).unwrap()
        );
        let mut pin = candidate(Self::metadata(), &checksum, &html).unwrap();
        pin.archive_bytes = std::fs::metadata(&path).unwrap().len();
        (path, pin)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

#[test]
fn published_hashes_are_bound_to_the_exact_archive_and_must_agree() {
    let name = archive_name("5.2.3").unwrap();
    let url = archive_url("5.2.3").unwrap();
    let hash = "a".repeat(64);
    let checksum = format!("{hash} *{name}");
    let html = format!("<a download\n data-sha256='{hash}'\n href='{url}'>zip</a>");
    assert!(candidate(Fixture::metadata(), &checksum, &html).is_ok());
    assert!(candidate(
        Fixture::metadata(),
        &checksum,
        &html.replace(&hash, &"b".repeat(64))
    )
    .is_err());
    assert!(checksum_from_file(&format!("{hash} wrong.zip"), &name).is_err());
    assert!(checksum_from_file(&format!("{} {name}", "z".repeat(64)), &name).is_err());
    assert!(checksum_from_page(&html.replace(&url, &format!("{url}.asc")), &url).is_err());
    assert!(checksum_from_page(
        &format!("{html}{}", html.replace(&hash, &"b".repeat(64))),
        &url
    )
    .is_err());
    assert!(checksum_from_page(&format!("{html}{html}"), &url).is_ok());
    for version in ["../5.2.3", "5.2.3/other", "5.2.3-1", "05.2.3", "5.2.3RC1"] {
        assert!(archive_name(version).is_err());
    }
}

#[test]
fn only_explicit_approval_persists_a_verified_pin_and_existing_trust_is_immutable() {
    let f = Fixture::new();
    let (archive, pin) = f.zip(None, "5.2.3");
    assert!(
        !finish_pin(&f.work, pin.clone(), &archive, false)
            .unwrap()
            .pinned
    );
    assert!(load_pins(&f.work).unwrap().is_empty());
    assert!(
        finish_pin(&f.work, pin.clone(), &archive, true)
            .unwrap()
            .pinned
    );
    assert_eq!(load_pins(&f.work).unwrap().len(), 1);
    let mut changed = pin;
    changed.expected_sha256 = "b".repeat(64);
    assert!(save_pin(&f.work, changed).is_err());
    assert_eq!(load_pins(&f.work).unwrap().len(), 1);
}

#[test]
fn registry_corruption_and_unsafe_urls_do_not_become_download_instructions() {
    let f = Fixture::new();
    let (_, mut pin) = f.zip(None, "5.2.3");
    pin.download_url = "https://example.invalid/archive.zip".into();
    std::fs::write(
        f.work.join(PINS_FILE),
        serde_json::to_vec(&vec![pin]).unwrap(),
    )
    .unwrap();
    assert!(load_pins(&f.work).is_err());
    std::fs::write(f.work.join(PINS_FILE), b"broken registry").unwrap();
    assert!(load_pins(&f.work).is_err());
    assert!(download(&f.work, "5.2.3").is_err());
    assert_eq!(
        std::fs::read(f.work.join(PINS_FILE)).unwrap(),
        b"broken registry"
    );
}

#[test]
fn pinned_fixture_extracts_offline_with_a_full_file_inventory() {
    let f = Fixture::new();
    let (archive, pin) = f.zip(None, "5.2.3");
    finish_pin(&f.work, pin, &archive, true).unwrap();
    let report = download(&f.work, "5.2.3").unwrap();
    assert!(report.extracted_dir.join("index.php").is_file());
    assert!(!report
        .extracted_dir
        .join("phpMyAdmin-5.2.3-all-languages")
        .exists());
    let inv: crate::file_inventory::FileInventory =
        serde_json::from_slice(&std::fs::read(report.inventory_path).unwrap()).unwrap();
    inv.verify(&report.extracted_dir).unwrap();
    std::fs::write(report.extracted_dir.join("index.php"), "changed").unwrap();
    assert!(inv.verify(&report.extracted_dir).is_err());
    // A fresh verified extraction repairs only the raw work-folder tree.
    download(&f.work, "5.2.3").unwrap();
    assert_eq!(
        std::fs::read_to_string(report.extracted_dir.join("index.php")).unwrap(),
        "<?php"
    );
}

#[test]
fn cached_corruption_is_removed_without_extracting_or_silently_repinning() {
    let f = Fixture::new();
    let (archive, pin) = f.zip(None, "5.2.3");
    finish_pin(&f.work, pin, &archive, true).unwrap();
    let mut bytes = std::fs::read(&archive).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&archive, bytes).unwrap();
    assert!(download(&f.work, "5.2.3").is_err());
    assert!(!archive.exists());
    assert!(!f.work.join("phpmyadmin-staged").exists());
    assert_eq!(load_pins(&f.work).unwrap().len(), 1);
}

#[test]
fn unsafe_zip_entries_and_wrong_package_versions_preserve_existing_raw_tree() {
    let f = Fixture::new();
    let dest = f.work.join("phpmyadmin-staged/phpMyAdmin-5.2.3");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("keep.txt"), "previous raw files").unwrap();
    for entry in [
        "../escape.php",
        "phpMyAdmin-5.2.3-all-languages/../../escape.php",
        "C:/escape.php",
        "phpMyAdmin-5.2.3-all-languages/index.php:stream",
        "phpMyAdmin-5.2.3-all-languages/CON.php",
        "phpMyAdmin-5.2.3-all-languages/INDEX.PHP",
        "phpMyAdmin-5.2.3-all-languages/folder\\evil.php",
    ] {
        let (archive, pin) = f.zip(Some(entry), "5.2.3");
        assert!(
            extract_verified(&f.work, &pin, &archive).is_err(),
            "{entry}"
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("keep.txt")).unwrap(),
            "previous raw files"
        );
    }
    let (archive, pin) = f.zip(None, "9.9.9");
    assert!(extract_verified(&f.work, &pin, &archive).is_err());
    assert!(dest.join("keep.txt").is_file());
}

#[test]
fn cancellation_does_not_publish_a_pin_or_an_extracted_tree() {
    let f = Fixture::new();
    let (archive, pin) = f.zip(None, "5.2.3");
    let control = crate::jobs::JobControl::default();
    control
        .cancel_flag()
        .store(true, std::sync::atomic::Ordering::SeqCst);
    crate::jobs::with_job(control, || {
        assert!(matches!(
            finish_pin(&f.work, pin.clone(), &archive, true),
            Err(MigrateError::Cancelled)
        ));
        assert!(matches!(
            extract_verified(&f.work, &pin, &archive),
            Err(MigrateError::Cancelled)
        ));
    });
    assert!(load_pins(&f.work).unwrap().is_empty());
    assert!(!f.work.join("phpmyadmin-staged").exists());
}

#[test]
fn work_folders_inside_an_xampp_tree_are_refused() {
    let f = Fixture::new();
    for dir in ["apache", "php", "mysql", "htdocs"] {
        std::fs::create_dir_all(f.work.join(dir)).unwrap();
    }
    assert!(load_pins(&f.work.join("nested-work")).is_err());
}

#[test]
fn historical_composer_stubs_are_regular_baseline_files_and_never_allowed_in_upgrade_archives() {
    // Synthetic archives vary version, command and vendor package independently.
    // Only the separate ignored qualification claims to exercise a real release.
    for version in ["4.8.5", "4.9.2", "5.2.1", "5.2.3"] {
        for command in ["highlight-query", "lint-query", "another-cli-tool"] {
            let f = Fixture::new();
            let path = f.work.join("historical.zip");
            let root = format!("phpMyAdmin-{version}-all-languages");
            let package = format!(r#"{{"version":"{version}"}}"#);
            let vendor_file = format!("vendor/example/package/bin/{command}");
            let target = format!("../example/package/bin/{command}");
            let opts: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            for (file, body) in [
                ("index.php", "<?php"),
                ("package.json", package.as_str()),
                ("vendor/autoload.php", "<?php"),
                ("sql/create_tables.sql", "CREATE TABLE pma__test (id INT);"),
                ("libraries/test.php", "<?php"),
                (vendor_file.as_str(), "<?php echo 'fixture';"),
            ] {
                zip.start_file(format!("{root}/{file}"), opts).unwrap();
                zip.write_all(body.as_bytes()).unwrap();
            }
            zip.add_symlink(format!("{root}/vendor/bin/{command}"), &target, opts)
                .unwrap();
            zip.finish().unwrap();
            let hash = crate::hash::sha256_file(&path).unwrap();
            let bytes = std::fs::metadata(&path).unwrap().len();
            let report = extract_archive(
                &f.work,
                version,
                &hash,
                bytes,
                &path,
                "phpmyadmin-baselines",
            )
            .unwrap();
            let stub = report.extracted_dir.join("vendor/bin").join(command);
            assert_eq!(
                report.baseline_cli_stubs,
                BTreeSet::from([format!("vendor/bin/{command}")])
            );
            assert!(serde_json::to_value(&report)
                .unwrap()
                .get("baseline_cli_stubs")
                .is_none());
            assert!(std::fs::symlink_metadata(&stub)
                .unwrap()
                .file_type()
                .is_file());
            assert_eq!(std::fs::read_to_string(stub).unwrap(), target);
            let error = check_zip_layout(&path, version, false)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(version)
                    && error.contains(&format!("vendor/bin/{command}"))
                    && error.contains("symlinks are forbidden")
            );
            assert!(load_pins(&f.work).unwrap().is_empty());
        }
    }
}

#[test]
fn historical_stub_targets_cannot_escape_point_to_links_or_missing_files_or_other_locations() {
    for version in ["4.8.5", "4.9.2", "5.2.1", "5.2.3"] {
        let f = Fixture::new();
        let path = f.work.join("bad-stub.zip");
        let root = format!("phpMyAdmin-{version}-all-languages");
        let opts: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
        for (name, target) in [
            ("vendor/bin/tool", "../../../outside.php"),
            ("vendor/bin/tool", "/outside.php"),
            ("vendor/bin/tool", "C:/outside.php"),
            ("vendor/bin/tool", "..\\file.php"),
            ("vendor/bin/tool", "../missing.php"),
            ("vendor/bin/tool", "tool"),
            ("vendor/bin/tool", "other-link"),
            ("libraries/tool", "../real.php"),
        ] {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            zip.start_file(format!("{root}/real.php"), opts).unwrap();
            zip.write_all(b"fixture").unwrap();
            zip.add_symlink(
                format!("{root}/vendor/bin/other-link"),
                "../../real.php",
                opts,
            )
            .unwrap();
            zip.add_symlink(format!("{root}/{name}"), target, opts)
                .unwrap();
            zip.finish().unwrap();
            assert!(
                check_zip_layout(&path, version, true).is_err(),
                "{name} -> {target}"
            );
        }
    }
}

#[test]
#[ignore = "downloads official 4.9.2 into a disposable comparison baseline only; no XAMPP processes, services, HTTP or databases"]
fn official_492_baseline_qualifies_composer_stubs_without_creating_filesystem_links() {
    let f = Fixture::new();
    let report = baseline(&f.work, "4.9.2", false).unwrap();
    for name in ["highlight-query", "lint-query", "tokenize-query"] {
        let stub = report.extracted_dir.join("vendor/bin").join(name);
        assert!(std::fs::symlink_metadata(&stub)
            .unwrap()
            .file_type()
            .is_file());
        assert_eq!(
            std::fs::read_to_string(stub).unwrap(),
            format!("../phpmyadmin/sql-parser/bin/{name}")
        );
    }
    let inventory: crate::file_inventory::FileInventory =
        serde_json::from_slice(&std::fs::read(&report.inventory_path).unwrap()).unwrap();
    inventory.verify(&report.extracted_dir).unwrap();
    assert_eq!(
        baseline(&f.work, "4.9.2", true).unwrap().extracted_dir,
        report.extracted_dir
    );
    assert!(load_pins(&f.work).unwrap().is_empty());
}

#[test]
#[ignore = "downloads four official comparison archives into disposable folders only; no XAMPP processes, services, HTTP or databases"]
fn official_baseline_release_matrix_qualifies_multiple_archive_generations() {
    let f = Fixture::new();
    let mut roots = BTreeSet::new();
    for version in ["4.8.5", "4.9.11", "5.1.4", "5.2.3"] {
        println!("Qualifying official comparison baseline {version}");
        let report = baseline(&f.work, version, false).unwrap();
        assert_eq!(report.version, version);
        assert!(roots.insert(report.extracted_dir.clone()));
        let inventory: crate::file_inventory::FileInventory =
            serde_json::from_slice(&std::fs::read(&report.inventory_path).unwrap()).unwrap();
        inventory.verify(&report.extracted_dir).unwrap();
        for file in &inventory.files {
            assert!(
                std::fs::symlink_metadata(report.extracted_dir.join(&file.path))
                    .unwrap()
                    .file_type()
                    .is_file()
            );
        }
        assert!(load_pins(&f.work).unwrap().is_empty());
        println!(
            "Verified {version}: {} regular comparison files; no upgrade pin",
            inventory.files.len()
        );
    }
}

/// Pass 35 L1: antivirus holding the just-verified download must not fail
/// it; the rename waits, as `jobs::download` does.
#[cfg(windows)]
#[test]
fn a_verified_download_held_open_by_another_program_still_moves_into_place() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = std::env::temp_dir().join(format!("xampp-pma-move-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let (part, path) = (dir.join("phpMyAdmin.zip.part"), dir.join("phpMyAdmin.zip"));
    std::fs::write(&part, b"PK\x03\x04archive").unwrap();
    // Opened with no sharing at all, as a scanner can: the rename fails
    // with a sharing violation until it lets go.
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&part)
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(held);
    });
    move_into_place(&part, &path).unwrap();
    release.join().unwrap();
    assert!(!part.exists());
    assert_eq!(std::fs::read(&path).unwrap(), b"PK\x03\x04archive");
    let _ = std::fs::remove_dir_all(&dir);
}
