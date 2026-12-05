//! Exercises `stage` end to end against a fake ZIP fixture built in-process
//! (no network download, no real XAMPP build) — the kind of integration
//! coverage flagged as missing in docs/archive/AUDIT.md ("None against temp dirs,
//! fake ZIPs, or mocked sc/robocopy").

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use xampp_toolbox::hash::sha256_file;
use xampp_toolbox::release::{pin_release, XamppRelease};
use xampp_toolbox::stage::{run_stage, StageOptions};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("xampp-toolbox-it-{tag}-{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Builds a ZIP with the minimal layout `run_stage` checks for
/// (`xampp/php/php.exe`) plus a couple of other entries, so extraction and
/// the post-extraction layout check both have something real to verify.
fn write_fake_xampp_zip(path: &Path) {
    let file = File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options: zip::write::FileOptions<'_, '_, ()> =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);

    zip.add_directory("xampp/", options).unwrap();
    zip.add_directory("xampp/php/", options).unwrap();
    zip.start_file("xampp/php/php.exe", options).unwrap();
    zip.write_all(b"fake php binary").unwrap();
    zip.add_directory("xampp/htdocs/", options).unwrap();
    zip.start_file("xampp/htdocs/index.php", options).unwrap();
    zip.write_all(b"<?php echo 'hi'; ?>").unwrap();

    zip.finish().unwrap();
}

fn pin_fake_release(work_root: &Path, version: &str, zip_path: &Path) {
    let sha256 = sha256_file(zip_path).unwrap();
    pin_release(
        work_root,
        XamppRelease {
            version: version.to_string(),
            zip_name: format!("xampp-windows-x64-{version}-0-VS16.zip"),
            download_url: format!("https://downloads.sourceforge.net/project/xampp/XAMPP%20Windows/{version}/xampp-windows-x64-{version}-0-VS16.zip"),
            expected_sha256: sha256,
            zip_size_bytes: None,
        },
    )
    .unwrap();
}

#[test]
fn stages_a_pinned_fixture_zip_end_to_end() {
    let work_root = temp_dir("stage-ok");
    let zip_path = work_root.join("fixture.zip");
    write_fake_xampp_zip(&zip_path);
    pin_fake_release(&work_root, "9.9.9", &zip_path);

    let report = run_stage(StageOptions {
        work_root: work_root.clone(),
        version: "9.9.9".to_string(),
        archive_path: Some(zip_path),
        backup_path: None,
        skip_backup_check: true,
        allow_partial_backup: false,
        force: false,
        production_root: None,
    })
    .expect("staging a correctly-pinned fixture should succeed");

    assert!(report.xampp_root.join("php").join("php.exe").is_file());
    assert!(report.xampp_root.join("htdocs").join("index.php").is_file());
    assert_eq!(report.version, "9.9.9");

    let _ = std::fs::remove_dir_all(&work_root);
}

#[test]
fn rejects_an_archive_that_does_not_match_the_pinned_hash() {
    let work_root = temp_dir("stage-hash-mismatch");
    let zip_path = work_root.join("fixture.zip");
    write_fake_xampp_zip(&zip_path);

    // Pin a hash that does NOT match the real fixture file.
    pin_release(
        &work_root,
        XamppRelease {
            version: "9.9.8".to_string(),
            zip_name: "xampp-windows-x64-9.9.8-0-VS16.zip".to_string(),
            download_url: "https://downloads.sourceforge.net/project/xampp/XAMPP%20Windows/9.9.8/xampp-windows-x64-9.9.8-0-VS16.zip".to_string(),
            expected_sha256: "0".repeat(64),
            zip_size_bytes: None,
        },
    )
    .unwrap();

    let err = run_stage(StageOptions {
        work_root: work_root.clone(),
        version: "9.9.8".to_string(),
        archive_path: Some(zip_path),
        backup_path: None,
        skip_backup_check: true,
        allow_partial_backup: false,
        force: false,
        production_root: None,
    })
    .expect_err("a hash mismatch must be rejected, not silently extracted");

    assert!(err.to_string().contains("SHA256 mismatch"), "{err}");
    // Must fail closed: nothing should have been extracted.
    assert!(!work_root.join("staged").join("xampp-9.9.8").exists());

    let _ = std::fs::remove_dir_all(&work_root);
}

#[test]
fn refuses_to_restage_without_force_then_succeeds_with_it() {
    let work_root = temp_dir("stage-force");
    let zip_path = work_root.join("fixture.zip");
    write_fake_xampp_zip(&zip_path);
    pin_fake_release(&work_root, "9.9.7", &zip_path);

    let opts = |force: bool| StageOptions {
        work_root: work_root.clone(),
        version: "9.9.7".to_string(),
        archive_path: Some(zip_path.clone()),
        backup_path: None,
        skip_backup_check: true,
        allow_partial_backup: false,
        force,
        production_root: None,
    };

    run_stage(opts(false)).expect("first stage should succeed");

    let err = run_stage(opts(false)).expect_err("second stage without --force should refuse");
    assert!(err.to_string().contains("--force"), "{err}");

    run_stage(opts(true)).expect("stage with --force should remove and re-extract");

    let _ = std::fs::remove_dir_all(&work_root);
}

#[test]
fn an_unfinished_stage_is_replaced_without_force_and_a_finished_one_is_kept() {
    let work_root = temp_dir("stage-unfinished");
    let zip_path = work_root.join("fixture.zip");
    write_fake_xampp_zip(&zip_path);
    pin_fake_release(&work_root, "9.9.6", &zip_path);
    let opts = |force: bool| StageOptions {
        work_root: work_root.clone(),
        version: "9.9.6".to_string(),
        archive_path: Some(zip_path.clone()),
        backup_path: None,
        skip_backup_check: true,
        allow_partial_backup: false,
        force,
        production_root: None,
    };

    let report = run_stage(opts(false)).expect("first stage should succeed");
    let marker = report.stage_root.join(xampp_toolbox::stage::STAGE_MARKER);
    assert!(marker.is_file(), "a finished extraction carries its marker");
    assert!(xampp_toolbox::stage::stage_is_complete(&report.xampp_root));

    // A kill mid-extraction leaves the tree but never the marker.
    std::fs::remove_file(&marker).unwrap();
    std::fs::write(report.xampp_root.join("leftover.txt"), "half-extracted").unwrap();
    assert!(!xampp_toolbox::stage::stage_is_complete(&report.xampp_root));
    let again = run_stage(opts(false)).expect("an unfinished tree is replaced without --force");
    assert!(again
        .warnings
        .iter()
        .any(|w| w.contains("unfinished staged tree")));
    assert!(marker.is_file());
    assert!(!report.xampp_root.join("leftover.txt").exists());

    let _ = std::fs::remove_dir_all(&work_root);
}
