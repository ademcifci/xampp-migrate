//! Read-only, bounded sampling for the internal VM diagnostic, not a cutover check.
use super::ReadTimings;
use crate::jobs;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Instant,
};

const MAX_FILES: usize = 2048;
const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ENTRIES: usize = 1_000_000;
const MAX_LISTING_SECONDS: u64 = 120;

#[derive(Default, Serialize)]
struct Listing {
    seconds: f64,
    metadata_seconds: f64,
    entries: usize,
    files: usize,
    bytes: u64,
    skipped_links: usize,
    skipped_large: usize,
    stopped_at_limit: bool,
}

fn rank(path: &Path) -> u64 {
    // Stable across processes; spread the bounded sample across the whole tree.
    path.to_string_lossy()
        .bytes()
        .fold(0xcbf29ce484222325, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100000001b3)
        })
}

fn is_link(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn plain_root(root: &Path) -> io::Result<PathBuf> {
    if !root.is_absolute() {
        return Err(io::Error::other("tree root must be absolute"));
    }
    for ancestor in root.ancestors() {
        if is_link(&std::fs::symlink_metadata(ancestor)?) {
            return Err(io::Error::other(
                "tree root must not traverse a reparse point",
            ));
        }
    }
    let root = root.canonicalize()?;
    if !root.is_dir() {
        return Err(io::Error::other("tree root must be a directory"));
    }
    Ok(root)
}

fn sample(root: &Path) -> io::Result<(Vec<PathBuf>, Listing)> {
    sample_window(root, 0)
}

fn sample_window(root: &Path, skip: usize) -> io::Result<(Vec<PathBuf>, Listing)> {
    let started = Instant::now();
    let mut listing = Listing::default();
    let mut candidates = BTreeMap::new();
    let mut walk = walkdir::WalkDir::new(root).min_depth(1).into_iter();
    while let Some(entry) = walk.next() {
        jobs::check_cancelled().map_err(io::Error::other)?;
        if started.elapsed().as_secs() >= MAX_LISTING_SECONDS || listing.entries >= MAX_ENTRIES {
            listing.stopped_at_limit = true;
            break;
        }
        let entry = entry?;
        listing.entries += 1;
        if entry.depth() > 128 {
            return Err(io::Error::other("diagnostic listing limit exceeded"));
        }
        let metadata_started = Instant::now();
        let metadata = std::fs::symlink_metadata(entry.path())?;
        listing.metadata_seconds += metadata_started.elapsed().as_secs_f64();
        if is_link(&metadata) {
            listing.skipped_links += 1;
            if entry.file_type().is_dir() {
                walk.skip_current_dir();
            }
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        listing.files += 1;
        listing.bytes += metadata.len();
        if metadata.len() > MAX_FILE_BYTES {
            listing.skipped_large += 1;
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(io::Error::other)?
            .to_owned();
        candidates.insert((rank(&relative), relative), metadata.len());
        if candidates.len() > MAX_FILES + skip {
            candidates.pop_last();
        }
        if listing.files % 20_000 == 0 {
            println!(
                "Listing {}: {} files, {:.1}s",
                root.display(),
                listing.files,
                started.elapsed().as_secs_f64()
            );
        }
    }
    let mut bytes = 0;
    let selected = candidates
        .into_iter()
        .skip(skip)
        .filter_map(|((_, path), size)| {
            if bytes + size > MAX_BYTES {
                return None;
            }
            bytes += size;
            Some(path)
        })
        .collect();
    listing.seconds = started.elapsed().as_secs_f64();
    Ok((selected, listing))
}

fn match_paths(
    roots: &[PathBuf; 2],
    selected: Vec<PathBuf>,
) -> io::Result<(Vec<PathBuf>, u64, Vec<serde_json::Value>)> {
    let mut paths = Vec::new();
    let mut bytes = 0;
    let mut unmatched = Vec::new();
    for path in selected {
        let a = regular_file(&roots[0], &path)?;
        let b = regular_file(&roots[1], &path)?;
        if a.is_some()
            && a == b
            && a.unwrap_or(0) <= MAX_FILE_BYTES
            && bytes + a.unwrap_or(0) <= MAX_BYTES
        {
            bytes += a.unwrap_or(0);
            paths.push(path);
        } else {
            unmatched.push(serde_json::json!({"path":path, "source_bytes":a, "copy_bytes":b,
                "note":"null means missing, non-file or reparse path; a size difference is not proof of data loss"}));
        }
    }
    Ok((paths, bytes, unmatched))
}

fn difference_paths(paths: &[PathBuf], first: &[String], second: &[String]) -> Vec<PathBuf> {
    paths
        .iter()
        .zip(first.iter().zip(second))
        .filter_map(|(path, (a, b))| (a != b).then_some(path.clone()))
        .collect()
}

fn first_read_groups(
    roots: &[PathBuf; 2],
    paths: &[PathBuf],
    mut save: impl FnMut(&[serde_json::Value]) -> io::Result<()>,
) -> io::Result<Vec<serde_json::Value>> {
    // New paths (rank window 2048..4096) avoid those read by the previous kit.
    // Split by descending size round-robin to reduce group payload imbalance.
    let mut sized = paths
        .iter()
        .map(|path| regular_file(&roots[0], path).map(|size| (size.unwrap_or(0), path.clone())))
        .collect::<io::Result<Vec<_>>>()?;
    sized.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut groups = vec![Vec::new(); 6];
    let mut bytes = [0u64; 6];
    for (i, (size, path)) in sized.into_iter().enumerate() {
        groups[i % 6].push(path);
        bytes[i % 6] += size;
    }
    let counts = [1, 2, 4, 4, 2, 1];
    let mut baseline: Vec<[Option<Vec<String>>; 2]> = (0..6).map(|_| [None, None]).collect();
    let mut rows = Vec::new();
    for phase in ["first_read", "repeat"] {
        for (group, paths) in groups.iter().enumerate() {
            if paths.is_empty() {
                continue;
            }
            let order = if group.is_multiple_of(2) {
                [0, 1]
            } else {
                [1, 0]
            };
            for tree in order {
                jobs::check_cancelled().map_err(io::Error::other)?;
                let (retries0, wait0) = crate::component_swap::lock_retry_totals();
                let started = Instant::now();
                let (hashes, timings) = read_sample(&roots[tree], paths, counts[group])?;
                let seconds = started.elapsed().as_secs_f64();
                let (retries, wait) = crate::component_swap::lock_retry_totals();
                let changed = baseline[group][tree]
                    .as_ref()
                    .map(|other| difference_paths(paths, &hashes, other));
                let differences = baseline[group][1 - tree]
                    .as_ref()
                    .map(|other| difference_paths(paths, &hashes, other));
                rows.push(serde_json::json!({"group":group, "phase":phase, "tree":tree, "readers":counts[group],
                    "files":paths.len(), "bytes":bytes[group], "seconds":seconds, "worker_seconds":timings,
                    "lock_retries":retries-retries0, "retry_wait_ms":wait-wait0,
                    "changed_paths":changed, "different_paths":differences}));
                if baseline[group][tree].is_none() {
                    baseline[group][tree] = Some(hashes);
                }
                println!(
                    "Disjoint group {group}, {phase}, tree {tree}, {} readers: {seconds:.3}s",
                    counts[group]
                );
                save(&rows)?;
            }
        }
    }
    Ok(rows)
}

fn regular_file(root: &Path, relative: &Path) -> io::Result<Option<u64>> {
    let mut path = root.to_owned();
    for part in relative.components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err(io::Error::other("sample path must stay within its tree"));
        }
        path.push(part);
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if is_link(&metadata) {
            return Ok(None);
        }
    }
    let metadata = std::fs::symlink_metadata(path)?;
    Ok(metadata.is_file().then_some(metadata.len()))
}

#[derive(Serialize)]
struct Reading {
    tree: usize,
    readers: usize,
    seconds: f64,
    worker_seconds: ReadTimings,
    lock_retries: u64,
    retry_wait_ms: u64,
    changed_since_first_read: Option<usize>,
    differs_from_other_tree: Option<usize>,
}

fn read_sample(
    root: &Path,
    paths: &[PathBuf],
    readers: usize,
) -> io::Result<(Vec<String>, ReadTimings)> {
    assert!((1..=4).contains(&readers));
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let control = jobs::worker_control();
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..readers {
            let control = control.clone();
            let next = &next;
            let stop = &stop;
            workers.push(scope.spawn(move || {
                jobs::with_job(control, || {
                    // Wake siblings on error or panic; scoped threads are always joined.
                    struct Abort<'a>(&'a AtomicBool, bool);
                    impl Drop for Abort<'_> {
                        fn drop(&mut self) {
                            if !self.1 {
                                self.0.store(true, Ordering::Release);
                            }
                        }
                    }
                    let mut abort = Abort(stop, false);
                    let mut results = Vec::new();
                    loop {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= paths.len() {
                            break;
                        }
                        // Recheck components before each open; inputs must remain stable
                        // during sampling. This is not a filesystem snapshot.
                        let checking = Instant::now();
                        let size = regular_file(root, &paths[i])?;
                        if size.is_none() || size.is_some_and(|size| size > MAX_FILE_BYTES) {
                            return Err(io::Error::other(format!(
                                "sample disappeared, grew too large or became a link: {}",
                                paths[i].display()
                            )));
                        }
                        let metadata_seconds = checking.elapsed().as_secs_f64();
                        let (hash, mut timings) =
                            super::scan_sha256(&root.join(&paths[i]), stop, true)?;
                        timings.metadata_seconds = metadata_seconds;
                        results.push((i, hash, timings));
                        if i.is_multiple_of(256) {
                            println!(
                                "Reading {} with {readers} readers: assigned {i}/{}",
                                root.display(),
                                paths.len()
                            );
                        }
                    }
                    abort.1 = true;
                    Ok(results)
                })
            }));
        }
        let mut hashes = vec![String::new(); paths.len()];
        let mut timings = ReadTimings::default();
        let mut error = None;
        for worker in workers {
            match worker
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("hash worker panicked")))
            {
                Ok(results) => {
                    for (i, hash, timing) in results {
                        hashes[i] = hash;
                        timings.metadata_seconds += timing.metadata_seconds;
                        timings.open_seconds += timing.open_seconds;
                        timings.read_seconds += timing.read_seconds;
                        timings.digest_seconds += timing.digest_seconds;
                        timings.bytes_read += timing.bytes_read;
                    }
                }
                Err(failure) => {
                    error.get_or_insert(failure);
                }
            }
        }
        if let Some(error) = error {
            return Err(error);
        }
        if hashes.iter().any(String::is_empty) {
            return Err(io::Error::other("sample scan stopped early"));
        }
        Ok((hashes, timings))
    })
}

/// Reads a bounded matching sample from two explicit trees. Writes only a new
/// report outside both trees; never changes settings, services or input files.
pub fn compare_trees(first: &Path, second: &Path, report: &Path) -> io::Result<()> {
    let roots = [plain_root(first)?, plain_root(second)?];
    if roots[0].starts_with(&roots[1]) || roots[1].starts_with(&roots[0]) {
        return Err(io::Error::other("diagnostic trees must be separate"));
    }
    let output_parent = plain_root(
        report
            .parent()
            .ok_or_else(|| io::Error::other("report needs a parent"))?,
    )?;
    if roots.iter().any(|root| output_parent.starts_with(root)) {
        return Err(io::Error::other("report must be outside both input trees"));
    }
    // Reserve the output before doing expensive work, never overwrite a report.
    let mut output = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(report)?;
    let (selected, listing) = sample(&roots[0])?;
    let matching_started = Instant::now();
    let (paths, bytes, unmatched) = match_paths(&roots, selected)?;
    let matching_seconds = matching_started.elapsed().as_secs_f64();
    if paths.is_empty() {
        return Err(io::Error::other("no matching regular files to sample"));
    }
    let mut readings = Vec::new();
    let mut baseline: [Option<Vec<String>>; 2] = [None, None];
    let (fresh, fresh_listing) = sample_window(&roots[0], MAX_FILES)?;
    let (fresh_paths, fresh_bytes, fresh_unmatched) = match_paths(&roots, fresh)?;
    let mut save = |readings: &[Reading],
                    first_reads: &[serde_json::Value],
                    baseline: &[Option<Vec<String>>; 2]|
     -> io::Result<()> {
        let differences = baseline[0]
            .as_ref()
            .zip(baseline[1].as_ref())
            .map(|(a, b)| difference_paths(&paths, a, b));
        let data = serde_json::json!({
            "schema_version": 2, "roots": roots, "listing_first_tree": listing,
            "completed": readings.len() == 12,
            "matching_seconds": matching_seconds, "sample_files": paths.len(), "sample_bytes": bytes,
            "unmatched_selected_files": unmatched.len(), "unmatched_paths":unmatched, "sample_paths": paths,
            "different_paths": differences,
            "first_read_trial": {"excluded_prior_rank_paths":MAX_FILES, "listing":fresh_listing,
                "sample_files":fresh_paths.len(), "sample_bytes":fresh_bytes, "unmatched_paths":fresh_unmatched,
                "note":"Six disjoint size-balanced groups, 1/2/4/4/2/1 readers, each read once per tree then repeated. Previously sampled rank window excluded. External cache/background activity uncontrolled; not a cold-cache claim.",
                "readings":first_reads},
            "limits": {"files": MAX_FILES, "bytes": MAX_BYTES, "file_bytes": MAX_FILE_BYTES, "listing_seconds": MAX_LISTING_SECONDS, "listing_entries": MAX_ENTRIES},
            "cache_context": "Uncontrolled; listing and earlier reads warm caches. Both orders measured, no cache flush.",
            "scope": "Bounded sample only, not full integrity verification or an outage measurement. Live writes may explain differences. Worker times are sums, not wall times.",
            "readings": readings,
        });
        output.set_len(0)?;
        use std::io::{Seek, Write};
        output.rewind()?;
        serde_json::to_writer_pretty(&mut output, &data)?;
        output.flush()
    };
    save(&readings, &[], &baseline)?;
    let first_reads = first_read_groups(&roots, &fresh_paths, |rows| {
        save(&readings, rows, &baseline)
    })?;
    // Reverse both reader count and tree order in the second sweep.
    for (readers, order) in [
        (1, [0, 1]),
        (2, [0, 1]),
        (4, [0, 1]),
        (4, [1, 0]),
        (2, [1, 0]),
        (1, [1, 0]),
    ] {
        for tree in order {
            jobs::check_cancelled().map_err(io::Error::other)?;
            let (retries0, wait0) = crate::component_swap::lock_retry_totals();
            let started = Instant::now();
            let (hashes, timings) = read_sample(&roots[tree], &paths, readers)?;
            let seconds = started.elapsed().as_secs_f64();
            let (retries, wait) = crate::component_swap::lock_retry_totals();
            let differences = |other: &Option<Vec<String>>| {
                other
                    .as_ref()
                    .map(|other| hashes.iter().zip(other).filter(|(a, b)| a != b).count())
            };
            readings.push(Reading {
                tree,
                readers,
                seconds,
                worker_seconds: timings,
                lock_retries: retries - retries0,
                retry_wait_ms: wait - wait0,
                changed_since_first_read: differences(&baseline[tree]),
                differs_from_other_tree: differences(&baseline[1 - tree]),
            });
            if baseline[tree].is_none() {
                baseline[tree] = Some(hashes);
            }
            println!("Tree {tree}, {readers} readers: {:.3}s", seconds);
            save(&readings, &first_reads, &baseline)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn cancel_during_a_locked_read_joins_workers_and_counts_their_retries() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = std::env::temp_dir().join(format!("hash-cancel-lock-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("locked");
        std::fs::write(&path, b"sample").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let control = jobs::JobControl::default();
        let cancel = control.cancel_flag();
        let trigger = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            cancel.store(true, Ordering::Release);
        });
        let outcome = jobs::with_job(control.clone(), || {
            read_sample(&root, &[PathBuf::from("locked")], 4)
        });
        trigger.join().unwrap();
        assert!(outcome.unwrap_err().to_string().contains("cancel"));
        assert!(control.retry_totals().0 > 0);
        drop(held);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn report_records_both_orders_and_content_differences() {
        let root = std::env::temp_dir().join(format!("hash-report-{}", std::process::id()));
        let a = root.join("a");
        let b = root.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("same-size.txt"), b"aaa").unwrap();
        std::fs::write(b.join("same-size.txt"), b"bbb").unwrap();
        let report = root.join("report.json");
        compare_trees(&a, &b, &report).unwrap();
        let data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
        assert_eq!(data["completed"], true);
        assert_eq!(data["sample_files"], 1);
        assert_eq!(data["readings"].as_array().unwrap().len(), 12);
        assert!(data["readings"][0]["differs_from_other_tree"].is_null());
        assert_eq!(data["readings"][1]["differs_from_other_tree"], 1);
        assert_eq!(data["different_paths"][0], "same-size.txt");
        assert_eq!(data["readings"][11]["tree"], 0);
        assert_eq!(data["readings"][11]["changed_since_first_read"], 0);
        assert_eq!(data["readings"][11]["worker_seconds"]["bytes_read"], 3);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn bounded_readers_match_serial_and_join_after_failure_or_cancel() {
        let root = std::env::temp_dir().join(format!("hash-readers-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let paths: Vec<_> = (0..12)
            .map(|i| PathBuf::from(format!("file-{i}")))
            .collect();
        for (i, path) in paths.iter().enumerate() {
            std::fs::write(root.join(path), vec![i as u8; i * 65_537]).unwrap();
        }
        let serial = read_sample(&root, &paths, 1).unwrap();
        for readers in [2, 4] {
            let parallel = read_sample(&root, &paths, readers).unwrap();
            assert_eq!(serial.0, parallel.0);
            assert_eq!(serial.1.bytes_read, parallel.1.bytes_read);
        }
        let control = jobs::JobControl::default();
        control.cancel_flag().store(true, Ordering::Release);
        assert!(jobs::with_job(control.clone(), || read_sample(&root, &paths, 4)).is_err());
        assert!(
            jobs::with_job(control, || jobs::uncancellable(|| read_sample(
                &root, &paths, 4
            )))
            .is_ok()
        );
        std::fs::remove_file(root.join(&paths[0])).unwrap();
        assert!(read_sample(&root, &paths, 4).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn report_is_bounded_outside_inputs_and_never_overwritten() {
        let root = std::env::temp_dir().join(format!("hash-sample-{}", std::process::id()));
        let a = root.join("a");
        let b = root.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        for i in 0..MAX_FILES + 10 {
            std::fs::write(a.join(format!("f-{i}")), b"a").unwrap();
            std::fs::write(b.join(format!("f-{i}")), b"a").unwrap();
        }
        let (paths, listing) = sample(&a).unwrap();
        assert_eq!(listing.files, MAX_FILES + 10);
        assert_eq!(paths.len(), MAX_FILES);
        let (next_paths, _) = sample_window(&a, MAX_FILES).unwrap();
        assert_eq!(next_paths.len(), 10);
        assert!(next_paths.iter().all(|path| !paths.contains(path)));
        assert!(compare_trees(&a, &b, &a.join("report.json")).is_err());
        let report = root.join("report.json");
        std::fs::write(&report, "preserved").unwrap();
        assert!(compare_trees(&a, &b, &report).is_err());
        assert_eq!(std::fs::read_to_string(&report).unwrap(), "preserved");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn disjoint_groups_read_each_path_once_before_repeats_and_report_unmatched_paths() {
        let root = std::env::temp_dir().join(format!("hash-first-read-{}", std::process::id()));
        let roots = [root.join("a"), root.join("b")];
        for tree in &roots {
            std::fs::create_dir_all(tree).unwrap();
        }
        let paths: Vec<PathBuf> = (0..18).map(|i| format!("file-{i}").into()).collect();
        for (i, path) in paths.iter().enumerate() {
            for tree in &roots {
                std::fs::write(tree.join(path), vec![i as u8; i + 1]).unwrap();
            }
        }
        let mut saves = 0;
        let rows = first_read_groups(&roots, &paths, |rows| {
            saves += 1;
            assert_eq!(rows.len(), saves);
            Ok(())
        })
        .unwrap();
        assert_eq!(rows.len(), 24);
        assert_eq!(saves, 24);
        assert_eq!(
            rows.iter()
                .filter(|row| row["phase"] == "first_read" && row["tree"] == 0)
                .map(|row| row["files"].as_u64().unwrap())
                .sum::<u64>(),
            18
        );
        for row in rows.iter().skip(12) {
            assert_eq!(row["phase"], "repeat");
            assert!(row["changed_paths"].as_array().unwrap().is_empty());
            assert!(row["different_paths"].as_array().unwrap().is_empty());
            assert_eq!(row["worker_seconds"]["bytes_read"], row["bytes"]);
        }
        std::fs::remove_file(roots[1].join(&paths[0])).unwrap();
        std::fs::write(roots[1].join(&paths[1]), b"size changed").unwrap();
        let (matched, _, unmatched) = match_paths(&roots, paths.clone()).unwrap();
        assert_eq!(matched.len(), 16);
        assert_eq!(unmatched[0]["path"], paths[0].to_string_lossy().as_ref());
        assert!(unmatched[0]["copy_bytes"].is_null());
        assert_eq!(unmatched[1]["source_bytes"], 2);
        assert_eq!(unmatched[1]["copy_bytes"], 12);
        std::fs::remove_dir_all(root).unwrap();
    }
}
