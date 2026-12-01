//! Internal diagnostic, never an installer or shipping app. Explicit root only;
//! no services, database, network, cache flushing or existing install is used.
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};
use xampp_toolbox::{
    file_inventory::FileInventory,
    jobs::{self, JobControl},
};

#[test]
#[ignore = "explicit scratch root; generates 200,032 mixed files and about 2.2 GiB across two trees"]
fn mixed_file_copy_resync_and_full_hash_timings() {
    assert!(
        !xampp_toolbox::file_inventory::quick_htdocs_promote_check_requested(),
        "full checking required"
    );
    let root = PathBuf::from(
        std::env::var_os("XAMPP_TOOLBOX_HASH_PERF_ROOT")
            .expect("set a new diagnostic scratch root"),
    );
    assert!(root.is_absolute(), "scratch root must be absolute");
    assert!(
        !root.exists(),
        "scratch root must not exist; never reuse an install"
    );
    let small: usize = std::env::var("XAMPP_TOOLBOX_HASH_PERF_FILES")
        .unwrap_or_else(|_| "200000".into())
        .parse()
        .unwrap();
    assert!((1..=200_000).contains(&small));
    std::fs::create_dir_all(&root).unwrap();
    let source = root.join("source/htdocs");
    let copy = root.join("copy/htdocs");
    std::fs::create_dir_all(&source).unwrap();
    let started = Instant::now();
    let sizes = [128usize, 512, 1024, 4096, 16384];
    let payload: Vec<u8> = (0..8 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    let mut bytes = 0u64;
    for i in 0..small {
        let dir = source.join(format!("project-{:03}/vendor/package", i / 1000));
        if i % 1000 == 0 {
            std::fs::create_dir_all(&dir).unwrap();
        }
        let size = sizes[i % sizes.len()];
        std::fs::write(dir.join(format!("file-{i:06}.txt")), &payload[..size]).unwrap();
        bytes += size as u64;
        if i % 10000 == 0 {
            println!("Generated {i} of {small} small files");
        }
    }
    for i in 0..32 {
        std::fs::write(source.join(format!("archive-{i:02}.dat")), &payload).unwrap();
        bytes += payload.len() as u64;
    }
    let generation_seconds = started.elapsed().as_secs_f64();
    let total_files = small + 32;
    println!("Generated {total_files} files, {bytes} bytes in {generation_seconds:.3}s");
    let started = Instant::now();
    let initial_copy =
        jobs::robocopy_mirror(&source, &copy, &root.join("initial-copy.log")).unwrap();
    jobs::require_robocopy_integrity(&initial_copy, "diagnostic initial copy").unwrap();
    let copy_seconds = started.elapsed().as_secs_f64();
    // Change a small portion before resync, as sites can write during preparation.
    for i in 0..100.min(small) {
        let path = source.join(format!(
            "project-{:03}/vendor/package/file-{i:06}.txt",
            i / 1000
        ));
        std::fs::write(path, &payload[..sizes[i % sizes.len()] + 1]).unwrap();
        bytes += 1;
    }
    let started = Instant::now();
    let resync = jobs::robocopy_mirror(&source, &copy, &root.join("resync.log")).unwrap();
    jobs::require_robocopy_integrity(&resync, "diagnostic resync").unwrap();
    let resync_seconds = started.elapsed().as_secs_f64();
    let mut checks = Vec::new();
    for round in 1..=2 {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let started = Instant::now();
        let ctrl = JobControl::new(Some(Arc::new(move |message| {
            println!("{message}");
            sink.lock().unwrap().push(
                serde_json::json!({"seconds": started.elapsed().as_secs_f64(), "message": message}),
            );
        })));
        let differences = jobs::with_job(ctrl, || {
            FileInventory::htdocs_missing_from_preview(&source, &copy, 64, total_files)
        })
        .unwrap();
        assert!(differences.is_empty(), "resynced trees must match");
        let events = events.lock().unwrap();
        for pass in [1, 2] {
            assert!(events.iter().any(|event| event["message"]
                .as_str()
                .unwrap()
                .starts_with(&format!("Pass {pass} of 2 done: {total_files} files"))));
        }
        let timing = serde_json::json!({"round": round, "seconds": started.elapsed().as_secs_f64(), "events": *events});
        println!("CHECK {timing}");
        checks.push(timing);
        // Keep partial evidence if a later round is interrupted.
        let report = serde_json::json!({
            "schema_version": 1, "created_at": chrono::Utc::now(), "diagnostic_only": true,
            "profile": if cfg!(debug_assertions) { "debug" } else { "optimized" },
            "files_per_tree": total_files, "bytes_per_tree": bytes,
            "cache_context": "Files just generated/copied; cache uncontrolled. Round 2 repeats round 1. No cold-cache claim.",
            "services_or_database_used": false, "generation_seconds": generation_seconds,
            "initial_copy_seconds": copy_seconds, "resync_seconds": resync_seconds, "checks": checks,
        });
        std::fs::write(
            root.join("timings.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
    }
    println!("Diagnostic passed; retained evidence: {}", root.display());
}
