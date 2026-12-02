use regex::Regex;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::error::{MigrateError, Result};

pub type ProgressFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Cancel flag + progress sink for one long-running operation.
#[derive(Clone, Default)]
pub struct JobControl {
    cancel: Arc<AtomicBool>,
    progress: Option<ProgressFn>,
    retries: Arc<AtomicU64>,
    retry_wait_ms: Arc<AtomicU64>,
}

impl JobControl {
    pub fn new(progress: Option<ProgressFn>) -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
            progress,
            retries: Arc::new(AtomicU64::new(0)),
            retry_wait_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    pub(crate) fn retry_totals(&self) -> (u64, u64) {
        (
            self.retries.load(Ordering::Relaxed),
            self.retry_wait_ms.load(Ordering::Relaxed),
        )
    }
}

/// Scoped workers share cancellation and counters. A parent past its cancellation
/// boundary masks user cancellation for its children until they have joined.
pub(crate) fn worker_control() -> JobControl {
    let mut control = CURRENT_JOB
        .with(|job| job.borrow().clone())
        .unwrap_or_default();
    if UNCANCELLABLE_DEPTH.with(|depth| depth.get() > 0) {
        control.cancel = Arc::new(AtomicBool::new(false));
    }
    control
}

pub(crate) fn job_retry_totals() -> Option<(u64, u64)> {
    CURRENT_JOB.with(|job| job.borrow().as_ref().map(JobControl::retry_totals))
}

pub(crate) fn record_lock_retry(wait_ms: u64) {
    CURRENT_JOB.with(|job| {
        if let Some(control) = job.borrow().as_ref() {
            control.retries.fetch_add(1, Ordering::Relaxed);
            control.retry_wait_ms.fetch_add(wait_ms, Ordering::Relaxed);
        }
    });
}

/// What the second Ctrl+C does: end the process, unless a step past a point
/// of no return is running.
#[derive(Debug, PartialEq, Eq)]
enum ConsoleBreak {
    StopAtSafePoint,
    EndNow,
    StillFinishing,
}

fn console_break(already_asked: bool, no_return_running: bool) -> ConsoleBreak {
    match (already_asked, no_return_running) {
        (false, _) => ConsoleBreak::StopAtSafePoint,
        (true, false) => ConsoleBreak::EndNow,
        (true, true) => ConsoleBreak::StillFinishing,
    }
}

/// The CLI's job: Ctrl+C (and Ctrl+Break) asks it to cancel, as the app's
/// Cancel does, instead of ending the process. It then stops at its next
/// cancellation point, and steps past a point of no return finish first.
/// Pressing it again ends the process at once, as Ctrl+C used to, except
/// during those steps. Closing the console window can't be caught this way.
#[cfg(windows)]
pub fn console_job() -> JobControl {
    use windows_sys::Win32::System::Console::{
        SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT,
    };
    static FLAG: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();
    unsafe extern "system" fn handler(event: u32) -> windows_sys::core::BOOL {
        if event != CTRL_C_EVENT && event != CTRL_BREAK_EVENT {
            return 0;
        }
        let Some(flag) = FLAG.get() else { return 0 };
        let asked = flag.swap(true, Ordering::SeqCst);
        match console_break(asked, NO_RETURN_DEPTH.load(Ordering::SeqCst) > 0) {
            ConsoleBreak::StopAtSafePoint => {
                eprintln!(
                    "\nStopping at the next safe point. Steps that can't be stopped safely (once a service \
                     is stopped or files are being swapped) finish first; the command then reports where it \
                     stopped. Press Ctrl+C again to end it now."
                );
                1
            }
            ConsoleBreak::EndNow => {
                eprintln!("\nEnding now.");
                // Not handled: Windows' default handler ends the process.
                0
            }
            ConsoleBreak::StillFinishing => {
                eprintln!("\nA step that can't be stopped safely is running; it finishes first.");
                1
            }
        }
    }
    let ctrl = JobControl::new(None);
    if FLAG.set(ctrl.cancel_flag()).is_ok() {
        // SAFETY: `handler` is a plain function valid for the process's life.
        unsafe { SetConsoleCtrlHandler(Some(handler), 1) };
    }
    ctrl
}

#[cfg(not(windows))]
pub fn console_job() -> JobControl {
    JobControl::new(None)
}

// Thread-local rather than a parameter on every phase function: GUI jobs
// each run on their own blocking worker thread, and the CLI installs
// `console_job` on its main thread, so the default is "no job".
thread_local! {
    static CURRENT_JOB: RefCell<Option<JobControl>> = const { RefCell::new(None) };
    static UNCANCELLABLE_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Runs `f` with `ctrl` as this thread's job, so `report_progress` and
/// cancellation checks inside it (including inside robocopy/mysqldump and
/// downloads) use it.
pub fn with_job<R>(ctrl: JobControl, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<JobControl>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let prev = self.0.take();
            CURRENT_JOB.with(|j| *j.borrow_mut() = prev);
        }
    }
    let prev = CURRENT_JOB.with(|j| j.borrow_mut().replace(ctrl));
    let _restore = Restore(prev);
    f()
}

/// `uncancellable` sections running on any thread: the console handler runs
/// on its own thread and can't see `UNCANCELLABLE_DEPTH`.
static NO_RETURN_DEPTH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Runs `f` with cancellation ignored. For work past a point of no return
/// (e.g. repopulating production after it was renamed away), where
/// stopping halfway is worse than finishing.
pub fn uncancellable<R>(f: impl FnOnce() -> R) -> R {
    struct Exit;
    impl Drop for Exit {
        fn drop(&mut self) {
            UNCANCELLABLE_DEPTH.with(|d| d.set(d.get() - 1));
            NO_RETURN_DEPTH.fetch_sub(1, Ordering::SeqCst);
        }
    }
    UNCANCELLABLE_DEPTH.with(|d| d.set(d.get() + 1));
    NO_RETURN_DEPTH.fetch_add(1, Ordering::SeqCst);
    let _exit = Exit;
    f()
}

/// [`uncancellable`] for a section that has already stopped a service or
/// moved a folder and whose caller turns an `Err` into a rollback. A panic
/// inside it would otherwise unwind straight past that rollback and leave
/// the service down; here it becomes an ordinary error, so the caller's
/// rollback runs. The panic itself is still logged by the panic hook.
pub fn uncancellable_guarded<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_panic(|| uncancellable(f))
}

/// Runs `f`, turning a panic into an ordinary error, for a step that may
/// cross a point of no return part-way (the full upgrade's promote) and
/// whose caller must then roll back. Cancellation stays as `f` sets it.
pub fn catch_panic<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(payload) => {
            let what = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown cause".to_owned());
            Err(MigrateError::Other(format!(
                "the app hit an internal error ({what}) part-way through the change"
            )))
        }
    }
}

pub fn report_progress(message: &str) {
    crate::diagnostics::record("progress", "job", message);
    CURRENT_JOB.with(|j| {
        if let Some(p) = j.borrow().as_ref().and_then(|c| c.progress.clone()) {
            p(message);
        }
    });
}

pub fn cancel_requested() -> bool {
    if UNCANCELLABLE_DEPTH.with(|d| d.get()) > 0 {
        return false;
    }
    CURRENT_JOB.with(|j| {
        j.borrow()
            .as_ref()
            .is_some_and(|c| c.cancel.load(Ordering::SeqCst))
    })
}

pub fn check_cancelled() -> Result<()> {
    if cancel_requested() {
        Err(MigrateError::Cancelled)
    } else {
        Ok(())
    }
}

/// Waits for `child`, killing it if the current job is cancelled.
pub(crate) fn wait_cancellable(child: &mut Child) -> Result<ExitStatus> {
    wait_cancellable_with_heartbeat(child, Duration::ZERO, || None)
}

/// Like [`wait_cancellable`], but while waiting calls `heartbeat` every
/// `interval` (ignored when zero) and reports non-empty messages.
pub(crate) fn wait_cancellable_with_heartbeat(
    child: &mut Child,
    interval: Duration,
    mut heartbeat: impl FnMut() -> Option<String>,
) -> Result<ExitStatus> {
    let mut next = std::time::Instant::now() + interval;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if cancel_requested() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(MigrateError::Cancelled);
        }
        if !interval.is_zero() && std::time::Instant::now() >= next {
            next = std::time::Instant::now() + interval;
            if let Some(message) = heartbeat() {
                report_progress(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Stream stdin and drain both output pipes concurrently, including when
/// an erroring client stops consuming a large dump. Captures are bounded.
pub(crate) fn run_streaming(
    command: &mut Command,
    mut input: Box<dyn std::io::Read + Send>,
) -> Result<String> {
    use std::io::Read;
    use std::process::Stdio;
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| MigrateError::Other("client stdin unavailable".into()))?;
    let writer = std::thread::spawn(move || std::io::copy(&mut input, &mut stdin));
    fn drain(mut pipe: impl Read, limit: usize) -> std::io::Result<Vec<u8>> {
        let mut captured = Vec::new();
        pipe.by_ref()
            .take(limit as u64)
            .read_to_end(&mut captured)?;
        std::io::copy(&mut pipe, &mut std::io::sink())?;
        Ok(captured)
    }
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| MigrateError::Other("client stdout unavailable".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| MigrateError::Other("client stderr unavailable".into()))?;
    let out_reader = std::thread::spawn(move || drain(stdout, 1024 * 1024));
    let err_reader = std::thread::spawn(move || drain(stderr, 64 * 1024));
    let status = wait_cancellable(&mut child);
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let written = writer
        .join()
        .map_err(|_| MigrateError::Other("SQL input worker failed".into()))?;
    let stdout = out_reader
        .join()
        .map_err(|_| MigrateError::Other("client output worker failed".into()))??;
    let stderr = err_reader
        .join()
        .map_err(|_| MigrateError::Other("client error worker failed".into()))??;
    if !status?.success() {
        return Err(MigrateError::Other(format!(
            "database client failed: {}",
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    written?;
    Ok(String::from_utf8_lossy(&stdout).trim().to_string())
}

/// Downloads `url` to `dest` via `dest.part`, renamed into place only once
/// complete, so an interrupted or cancelled download never leaves a
/// truncated file at `dest` (which callers treat as already downloaded).
/// HTTPS only, redirects included: a mirror can't hand the download to
/// plain HTTP.
pub fn download_file(url: &str, dest: &Path) -> Result<()> {
    download(url, dest, true, MAX_DOWNLOAD_BYTES)
}

/// [`download_file`] for a file known to be small: a body larger than
/// `max_bytes` is refused (from the declared length, or as soon as it passes
/// the limit) and nothing is kept.
pub fn download_file_capped(url: &str, dest: &Path, max_bytes: u64) -> Result<()> {
    download(url, dest, true, max_bytes.min(MAX_DOWNLOAD_BYTES))
}

/// Larger than any XAMPP (about 200 MB) or PHP (about 35 MB) archive.
const MAX_DOWNLOAD_BYTES: u64 = 1 << 30;

/// How often a download reports how far it has got.
pub(crate) const DOWNLOAD_PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

/// "Downloading: N of M MB", or "Downloading: N MB" when the server didn't
/// say how large the file is. Shared by every download in the app.
pub(crate) fn download_progress_message(done: u64, total: Option<u64>) -> String {
    let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
    match total {
        Some(t) => format!("Downloading: {:.0} of {:.0} MB", mb(done), mb(t)),
        None => format!("Downloading: {:.0} MB", mb(done)),
    }
}

/// `download_file`, with plain HTTP allowed only for tests' local servers.
fn download(url: &str, dest: &Path, https_only: bool, max_bytes: u64) -> Result<()> {
    use std::io::{Read, Write};

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // download client: proxy wanted
    let mut builder = reqwest::blocking::Client::builder()
        .https_only(https_only)
        .redirect(reqwest::redirect::Policy::limited(10))
        // The blocking client times the headers and then each body read on
        // its own, not the whole download: a large file over a slow link is
        // fine, while a stalled connection fails (and Cancel takes effect)
        // within a minute instead of blocking a read for an hour.
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(60));
    if !https_only {
        // Only tests' servers on this computer get plain HTTP. A proxy (from
        // the environment or Windows Settings) would answer for them instead
        // (pass 15 L1), so they're reached directly.
        builder = builder.no_proxy();
    }
    let client = builder
        .build()
        .map_err(|e| MigrateError::Other(e.to_string()))?;
    let mut response = client
        .get(url)
        .send()
        .map_err(|e| MigrateError::Other(format!("download failed: {e}")))?;
    if !response.status().is_success() {
        return Err(MigrateError::Other(format!(
            "download HTTP {}",
            response.status()
        )));
    }

    let total = response.content_length();
    if total.is_some_and(|t| t > max_bytes) {
        return Err(MigrateError::GateBlocked(format!(
            "the download is larger than this app accepts ({} MB); nothing was saved",
            total.unwrap_or(0) / (1024 * 1024)
        )));
    }
    let mut part_name = dest.as_os_str().to_owned();
    part_name.push(".part");
    let part = PathBuf::from(part_name);
    let result = (|| -> Result<()> {
        let mut file = std::fs::File::create(&part)?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut done: u64 = 0;
        let mut last_report = std::time::Instant::now();
        loop {
            check_cancelled()?;
            let n = response
                .read(&mut buf)
                .map_err(|e| MigrateError::Other(format!("download failed: {e}")))?;
            if n == 0 {
                break;
            }
            done += n as u64;
            // A broken or hostile server can't fill the drive before the
            // hash check gets a chance to reject the file.
            if done > max_bytes {
                return Err(MigrateError::GateBlocked(format!(
                    "the download passed {} MB, more than this app accepts for this file; it was stopped and deleted",
                    max_bytes / (1024 * 1024)
                )));
            }
            file.write_all(&buf[..n])?;
            if last_report.elapsed() >= DOWNLOAD_PROGRESS_INTERVAL {
                last_report = std::time::Instant::now();
                report_progress(&download_progress_message(done, total));
            }
        }
        file.flush()?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            // Antivirus often opens a file the moment it is closed.
            match crate::component_swap::retry_io_value(
                crate::component_swap::FILE_LOCK_TIMEOUT,
                || std::fs::rename(&part, dest),
            ) {
                Ok(()) => Ok(()),
                Err(e) => {
                    let _ = std::fs::remove_file(&part);
                    Err(e.into())
                }
            }
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

#[derive(Debug)]
pub struct RobocopyResult {
    pub exit_code: i32,
    pub log_path: PathBuf,
    pub dirs_copied: Option<u64>,
    pub files_copied: Option<u64>,
    pub files_skipped: Option<u64>,
    pub files_failed: Option<u64>,
}

/// Robocopy exit codes 0–7 mean the run finished, but individual files can
/// still fail to copy (locked handles, ACL writes without elevation, I/O).
/// Skipped files are allowed (`/MIR` often skips unchanged files).
/// A summary that couldn't be read also blocks: the parser handles robocopy's
/// translated logs, so a missing count means the log can't be trusted, not
/// that nothing failed.
pub fn require_robocopy_integrity(result: &RobocopyResult, what: &str) -> Result<()> {
    let Some(failed) = result.files_failed else {
        return Err(MigrateError::GateBlocked(format!(
            "{what}: robocopy's summary couldn't be read, so failed files can't be ruled out; see {}",
            result.log_path.display()
        )));
    };
    if failed > 0 {
        return Err(MigrateError::GateBlocked(format!(
            "{what}: robocopy failed to copy {}; see {}",
            crate::plural(failed as usize, "file"),
            result.log_path.display()
        )));
    }
    Ok(())
}

/// Shared robocopy invocation: `/MIR` mirror with a configurable `/COPY:`
/// flag set, optionally excluding one directory (`/XD`) from the source
/// tree. `robocopy_xampp_files`, `robocopy_mirror`, and
/// `robocopy_mirror_preserving_acls` all go through this so they differ
/// only in copy flags / exclusion — never in the rest of the invocation or
/// exit-code/log handling.
#[derive(Debug, Clone, Copy)]
pub enum RobocopySymlinkScan {
    /// Trust robocopy `/XJ` only (sources under the work folder).
    Skip,
    /// Check the first few directory levels before copying from production.
    Shallow,
}

fn symlink_scan_mode(source: &Path, work_root: Option<&Path>) -> RobocopySymlinkScan {
    if let Some(work) = work_root {
        if let (Ok(src), Ok(root)) = (
            crate::safety_io::normalized(source),
            crate::safety_io::normalized(work),
        ) {
            if src.starts_with(&root) {
                return RobocopySymlinkScan::Skip;
            }
        }
    }
    RobocopySymlinkScan::Shallow
}

fn scan_copy_source_symlinks(
    source: &Path,
    exclude_dirs: &[PathBuf],
    mode: RobocopySymlinkScan,
) -> Result<()> {
    if matches!(mode, RobocopySymlinkScan::Skip) {
        return Ok(());
    }
    const SHALLOW_DEPTH: usize = 3;
    let htdocs = crate::htdocs_links::htdocs_of(source);
    let walker = walkdir::WalkDir::new(source)
        .max_depth(SHALLOW_DEPTH)
        .into_iter()
        .filter_entry(|e| !exclude_dirs.iter().any(|excluded| excluded == e.path()));
    for entry in walker {
        check_cancelled()?;
        let entry = entry.map_err(|e| MigrateError::Other(e.to_string()))?;
        // robocopy /XJ leaves these out; the backup records them and the
        // promote makes them again (`htdocs_links`).
        let carried = htdocs.as_deref().is_some_and(|h| {
            entry.path().starts_with(h)
                && crate::htdocs_links::internal_link(h, entry.path()).is_some()
        });
        if entry.path_is_symlink() && !carried {
            return Err(MigrateError::GateBlocked(format!(
                "copy source contains a junction/symlink requiring manual review: {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

fn run_robocopy(
    source: &Path,
    destination: &Path,
    log_path: &Path,
    exclude_dirs: &[PathBuf],
    exclude_files: &[String],
    copy_flags: &str,
    work_root: Option<&Path>,
) -> Result<RobocopyResult> {
    crate::safety_io::separate(source, destination)?;
    scan_copy_source_symlinks(source, exclude_dirs, symlink_scan_mode(source, work_root))?;
    std::fs::create_dir_all(destination)?;

    let mut cmd = crate::platform::command("robocopy.exe");
    cmd.arg(source).arg(destination).args([
        "/MIR",
        &format!("/COPY:{copy_flags}"),
        "/R:2",
        "/W:2",
        "/NFL",
        "/NDL",
        "/NP",
        "/XJ",
    ]);
    if !exclude_dirs.is_empty() {
        cmd.arg("/XD").args(exclude_dirs);
    }
    if !exclude_files.is_empty() {
        cmd.arg("/XF").args(exclude_files);
    }
    // Must be one argument, not `/LOG+` and the path as two separate argv
    // entries — robocopy rejects that as an invalid parameter (verified
    // against the real binary). `/LOG+:` specifically (not `/LOG:`) to
    // append rather than overwrite, matching this function's doc comment.
    cmd.arg(format!("/LOG+:{}", log_path.display()));

    report_progress(&format!(
        "Copying {} to {}",
        source.display(),
        destination.display()
    ));
    let mut child = cmd
        .spawn()
        .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    let log_for_heartbeat = log_path.to_path_buf();
    let status = wait_cancellable_with_heartbeat(&mut child, Duration::from_secs(30), || {
        let mb = std::fs::metadata(&log_for_heartbeat)
            .map(|m| m.len() as f64 / (1024.0 * 1024.0))
            .unwrap_or(0.0);
        Some(format!(
            "Copy still running (robocopy log {:.1} MB) — {}",
            mb,
            destination.display()
        ))
    })?;
    let code = status.code().unwrap_or(8);
    let summary = parse_robocopy_log(log_path);

    // Robocopy: 0-7 success with copy info, >=8 failure
    if code >= 8 {
        return Err(MigrateError::Other(format!(
            "robocopy failed with exit code {code}; see {}",
            log_path.display()
        )));
    }

    Ok(RobocopyResult {
        exit_code: code,
        log_path: log_path.to_path_buf(),
        dirs_copied: summary.dirs,
        files_copied: summary.files,
        files_skipped: summary.skipped,
        files_failed: summary.failed,
    })
}

/// File-tree copy excluding live MariaDB datadir (same policy as the PowerShell toolkit).
/// Use this specifically when `xampp_root` is (or may be) a full XAMPP tree
/// that could itself contain a `mysql/data` — e.g. a live install, or a
/// freshly-extracted vendor ZIP that ships its own stock datadir — and that
/// data must never be copied alongside it. For a plain, no-exclusion copy
/// (isolated test-DB seeding, cold-snapshot copies, where the source *is*
/// already just a datadir or has no `mysql/data` under it), use
/// `robocopy_mirror` instead.
pub fn robocopy_xampp_files(
    xampp_root: &Path,
    destination: &Path,
    log_path: &Path,
) -> Result<RobocopyResult> {
    robocopy_xampp_files_scoped(xampp_root, destination, log_path, None)
}

/// The standalone backup's file copy: as [`robocopy_xampp_files_scoped`],
/// and without `tmp`, whose live session and upload files come and go
/// while Apache runs (a copy of them is no use, and a file vanishing or
/// locked mid-copy would fail the backup at random).
pub fn robocopy_backup_files(
    xampp_root: &Path,
    destination: &Path,
    log_path: &Path,
    work_root: Option<&Path>,
    include_mailpit_messages: bool,
    include_kept_php_versions: bool,
) -> Result<RobocopyResult> {
    let mut excluded = xampp_copy_exclusions(xampp_root)?;
    if include_kept_php_versions {
        excluded.retain(|p| p != &xampp_root.join(crate::php_update::kept::DIRECTORY));
    }
    excluded.push(xampp_root.join("tmp"));
    run_robocopy(
        xampp_root,
        destination,
        log_path,
        &excluded,
        &backup_excluded_files(xampp_root, include_mailpit_messages),
        "DAT",
        work_root,
    )
}

/// Files the standalone backup leaves out: Mailpit's messages (the database
/// and its `-wal`, `-shm` and `-journal` files) unless the backup was asked
/// to include them. They are test mail. Exact paths, because robocopy's
/// `/XF` refuses a wildcard in a full path and a bare name would match files
/// elsewhere.
pub fn backup_excluded_files(xampp_root: &Path, include_mailpit_messages: bool) -> Vec<String> {
    if include_mailpit_messages {
        return Vec::new();
    }
    let data = crate::mailpit_update::layout::data_dir(xampp_root);
    [
        "mailpit.db",
        "mailpit.db-wal",
        "mailpit.db-shm",
        "mailpit.db-journal",
    ]
    .iter()
    .map(|name| data.join(name).display().to_string())
    .collect()
}

pub fn robocopy_xampp_files_scoped(
    xampp_root: &Path,
    destination: &Path,
    log_path: &Path,
    work_root: Option<&Path>,
) -> Result<RobocopyResult> {
    run_robocopy(
        xampp_root,
        destination,
        log_path,
        &xampp_copy_exclusions(xampp_root)?,
        &[],
        "DAT",
        work_root,
    )
}

/// Junctions and symlinks the full upgrade's copies would refuse later (the
/// backup copy's shallow scan, the promote's htdocs check and the cold
/// snapshot), so they can be reported before preparation starts. At most
/// `limit` are returned.
pub fn production_links(root: &Path, limit: usize) -> Result<Vec<PathBuf>> {
    let excluded = xampp_copy_exclusions(root)?;
    let htdocs = root.join("htdocs");
    let mut found = Vec::new();
    // Every depth robocopy copies: /XJ skips a junction wherever it is,
    // without counting it as failed, so a deeper one would silently leave
    // its contents out of a backup reported complete. Links aren't followed.
    let scans: [(PathBuf, usize, &[PathBuf]); 2] = [
        (root.to_path_buf(), usize::MAX, &excluded),
        (root.join("mysql").join("data"), usize::MAX, &[]),
    ];
    for (dir, depth, skip) in scans {
        if !dir.is_dir() {
            continue;
        }
        let walker = walkdir::WalkDir::new(&dir)
            .min_depth(1)
            .max_depth(depth)
            .into_iter()
            .filter_entry(|e| !skip.iter().any(|x| x == e.path()));
        for entry in walker {
            check_cancelled()?;
            let entry = entry.map_err(|e| MigrateError::Other(e.to_string()))?;
            // A link inside htdocs to another htdocs folder is carried
            // (`htdocs_links`): its content is copied through the real path.
            let carried = entry.path_is_symlink()
                && entry.path().starts_with(&htdocs)
                && crate::htdocs_links::internal_link(&htdocs, entry.path()).is_some();
            if entry.path_is_symlink() && !carried && !found.iter().any(|f| f == entry.path()) {
                found.push(entry.path().to_path_buf());
                if found.len() >= limit {
                    return Ok(found);
                }
            }
        }
    }
    Ok(found)
}

/// Concrete top-level paths keep /XD exclusions scoped to component
/// remnants, rather than matching similarly named folders under sites.
fn xampp_copy_exclusions(root: &Path) -> Result<Vec<PathBuf>> {
    let mut excluded = vec![
        root.join("mysql").join("data"),
        root.join(crate::php_update::kept::DIRECTORY),
    ];
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if [
            "php-previous-",
            "php-failed-",
            "php-incoming-",
            "mysql-previous-",
            "mysql-failed-",
            "mysql-incoming-",
            "phpmyadmin-previous-",
            "phpmyadmin-failed-",
            "phpmyadmin-incoming-",
            "tomcat-previous-",
            "tomcat-failed-",
            "tomcat-incoming-",
            crate::mailpit_update::layout::PREVIOUS_PREFIX,
            crate::mailpit_update::layout::FAILED_PREFIX,
            crate::mailpit_update::layout::INCOMING_PREFIX,
            crate::component_swap::DELETING_PREFIX,
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix))
        {
            excluded.push(entry.path());
        }
    }
    Ok(excluded)
}

struct RobocopySummary {
    dirs: Option<u64>,
    files: Option<u64>,
    skipped: Option<u64>,
    failed: Option<u64>,
}

/// Robocopy's summary block has two rows shaped like:
/// `  Dirs :   Total   Copied   Skipped  Mismatch    FAILED    Extras`
/// `  Files :  Total   Copied   Skipped  Mismatch    FAILED    Extras`
/// — six numbers per row, not a separately labeled "Skipped:"/"Failed:"
/// line. Previous versions of this parser grabbed the first number after
/// the label (Total, not Copied) for dirs/files, and looked for
/// "Skipped:"/"Failed:" lines that robocopy's actual output never
/// produces — meaning `files_failed` was *always* `None`, which made
/// `require_robocopy_integrity`'s partial-copy safety check (used to block a
/// production promote) permanently inert. Fixed and verified against real
/// robocopy.exe output — see tests below and the fixture in
/// `backup_verify_integration.rs`.
fn parse_robocopy_log(path: &Path) -> RobocopySummary {
    // Lossy: robocopy writes the log in the console code page, and a
    // translated header word is enough to make it invalid UTF-8.
    let text = String::from_utf8_lossy(&std::fs::read(path).unwrap_or_default()).into_owned();
    let (dirs_row, files_row) = match (
        capture_summary_row(&text, "Dirs"),
        capture_summary_row(&text, "Files"),
    ) {
        (Some(dirs), Some(files)) => (Some(dirs), Some(files)),
        _ => positional_summary_rows(&text),
    };

    RobocopySummary {
        dirs: dirs_row.map(|r| r.copied),
        files: files_row.map(|r| r.copied),
        skipped: files_row.map(|r| r.skipped),
        failed: files_row.map(|r| r.failed),
    }
}

/// Robocopy translates its row labels ("Verzeich.", "Dateien" ...). In any
/// language the summary after the last dashed line has the Dirs row and then
/// the Files row, each six numbers, so those are taken by position.
fn positional_summary_rows(text: &str) -> (Option<SummaryRow>, Option<SummaryRow>) {
    let lines: Vec<&str> = text.lines().collect();
    let Some(last_rule) = lines
        .iter()
        .rposition(|l| l.trim().len() >= 20 && l.trim().chars().all(|c| c == '-'))
    else {
        return (None, None);
    };
    let Ok(row) = Regex::new(r"^[^:]+:\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s*$") else {
        return (None, None);
    };
    let mut rows = lines[last_rule + 1..].iter().filter_map(|l| {
        let caps = row.captures(l.trim_end())?;
        let num = |i: usize| caps.get(i)?.as_str().parse::<u64>().ok();
        Some(SummaryRow {
            copied: num(2)?,
            skipped: num(3)?,
            failed: num(5)?,
        })
    });
    (rows.next(), rows.next())
}

#[derive(Clone, Copy)]
struct SummaryRow {
    copied: u64,
    skipped: u64,
    failed: u64,
}

fn capture_summary_row(text: &str, label: &str) -> Option<SummaryRow> {
    let re = Regex::new(&format!(
        r"{label}\s*:\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)"
    ))
    .ok()?;
    // Last match, not first: logs are opened with /LOG+ (append), so a
    // reused log holds every earlier run's summary before this one's.
    let caps = re.captures_iter(text).last()?;
    let num = |i: usize| caps.get(i)?.as_str().parse::<u64>().ok();
    Some(SummaryRow {
        copied: num(2)?,
        skipped: num(3)?,
        failed: num(5)?,
    })
}

/// Plain generic mirror, no exclusions. Do not use this when `source` could
/// be a full XAMPP tree carrying its own `mysql/data` (live install or a
/// freshly-extracted vendor ZIP) — use `robocopy_xampp_files` there instead,
/// so that data is never silently copied alongside everything else.
pub fn robocopy_mirror(
    source: &Path,
    destination: &Path,
    log_path: &Path,
) -> Result<RobocopyResult> {
    robocopy_mirror_scoped(source, destination, log_path, None)
}

pub fn robocopy_mirror_scoped(
    source: &Path,
    destination: &Path,
    log_path: &Path,
    work_root: Option<&Path>,
) -> Result<RobocopyResult> {
    run_robocopy(source, destination, log_path, &[], &[], "DAT", work_root)
}

/// Same as `robocopy_mirror` but with `/COPY:DATSO` — also preserves NTFS
/// ACLs (S) and ownership (O), not just data/attributes/timestamps. Requires
/// the invoking process to hold the privileges needed to set ACLs/ownership
/// on the destination (effectively: running elevated); without that,
/// robocopy reports per-file failures for the ACL/owner writes, which
/// `require_robocopy_integrity` (the caller's responsibility, not this
/// function's) will then correctly block on rather than silently
/// proceeding with a partially-secured copy.
///
/// Opt-in — see the cutover wizard's `--preserve-acls` flag — because the
/// default `/COPY:DAT` always works without elevation, and this should
/// never become the silent default for a tool whose whole design
/// philosophy is "don't require elevation you didn't ask for."
pub fn robocopy_mirror_preserving_acls(
    source: &Path,
    destination: &Path,
    log_path: &Path,
) -> Result<RobocopyResult> {
    robocopy_mirror_preserving_acls_scoped(source, destination, log_path, None)
}

pub fn robocopy_mirror_preserving_acls_scoped(
    source: &Path,
    destination: &Path,
    log_path: &Path,
    work_root: Option<&Path>,
) -> Result<RobocopyResult> {
    run_robocopy(source, destination, log_path, &[], &[], "DATSO", work_root)
}

/// A mirror that leaves `exclude_dirs` alone on both sides: a listed folder
/// under `source` isn't copied, and one under `destination` is neither
/// overwritten nor removed. List the folder's path in each tree.
pub fn robocopy_mirror_excluding_scoped(
    source: &Path,
    destination: &Path,
    log_path: &Path,
    exclude_dirs: &[PathBuf],
    preserve_acls: bool,
    work_root: Option<&Path>,
) -> Result<RobocopyResult> {
    let flags = if preserve_acls { "DATSO" } else { "DAT" };
    run_robocopy(
        source,
        destination,
        log_path,
        exclude_dirs,
        &[],
        flags,
        work_root,
    )
}

pub fn mysqldump_database(
    xampp_root: &Path,
    database: &str,
    output_sql: &Path,
    password: Option<&str>,
) -> Result<()> {
    mysqldump_database_from(xampp_root, None, database, output_sql, password)
}

/// [`mysqldump_database`] from one explicit server rather than the one
/// `xampp_root`'s `my.ini` names; `xampp_root` only supplies `mysqldump.exe`.
pub fn mysqldump_database_at(
    xampp_root: &Path,
    endpoint: &crate::production_endpoints::Endpoint,
    database: &str,
    output_sql: &Path,
    password: Option<&str>,
) -> Result<()> {
    mysqldump_database_from(xampp_root, Some(endpoint), database, output_sql, password)
}

fn mysqldump_database_from(
    xampp_root: &Path,
    endpoint: Option<&crate::production_endpoints::Endpoint>,
    database: &str,
    output_sql: &Path,
    password: Option<&str>,
) -> Result<()> {
    let mysqldump = xampp_root.join("mysql").join("bin").join("mysqldump.exe");
    if !mysqldump.is_file() {
        return Err(MigrateError::ToolMissing("mysqldump.exe".into()));
    }

    // A name mysqldump would read as an option (it takes no --database=).
    if database.starts_with('-') {
        return Err(MigrateError::GateBlocked(format!(
            "database name {database:?} starts with '-'; export it by hand"
        )));
    }
    let mut cmd = crate::platform::command(&mysqldump);
    let _client_defaults = match endpoint {
        Some(endpoint) => {
            crate::production_endpoints::configure_client_for(&mut cmd, endpoint, password)?
        }
        None => crate::production_endpoints::configure_client(&mut cmd, xampp_root, password)?,
    };
    cmd.args([
        // Explicit: an option file could turn comments off, and the closing
        // comment is what `require_complete_dump` checks.
        "--comments",
        "--single-transaction",
        "--routines",
        "--triggers",
        "--events",
        "--hex-blob",
        "--default-character-set=utf8mb4",
        "--databases",
    ]);
    cmd.arg(database);

    // Pre-export estimates are not output limits. Stream through the same
    // private, bounded writer as rollback, retaining 1 GiB during each dump.
    dump_command_into(
        &mut cmd,
        crate::recovery_output::Output::new(output_sql)?,
        None,
    )
    .map_err(|e| match e {
        MigrateError::Cancelled => MigrateError::Cancelled,
        e => MigrateError::Other(format!("mysqldump {database}: {e}")),
    })
}

/// Stream SQL with a runtime disk reserve; stop and reap the child on writer
/// failure, cancellation or timeout. No timeout preserves normal backups'
/// support for large databases; rollback supplies its existing deadline.
pub(crate) fn dump_command_into(
    command: &mut Command,
    mut output: crate::recovery_output::Output,
    timeout: Option<Duration>,
) -> Result<()> {
    use std::process::Stdio;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = child.stdout.take().unwrap();
    let stderr = crate::platform::drain_pipe(child.stderr.take());
    let mut worker = Some(std::thread::spawn(move || -> Result<_> {
        std::io::copy(&mut stdout, &mut output)?;
        Ok(output)
    }));
    let mut written = None;
    let started = std::time::Instant::now();
    let status = loop {
        if worker.as_ref().is_some_and(|w| w.is_finished()) {
            let result = worker
                .take()
                .unwrap()
                .join()
                .map_err(|_| MigrateError::Other("SQL dump writer failed".into()))
                .and_then(|r| r);
            match result {
                Ok(output) => written = Some(output),
                Err(e) => break Err(e),
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Err(e) => break Err(MigrateError::from(e)),
            Ok(None) => {}
        }
        if cancel_requested() {
            break Err(MigrateError::Cancelled);
        }
        if timeout.is_some_and(|timeout| started.elapsed() >= timeout) {
            break Err(MigrateError::Other(
                "the SQL dump timed out and was stopped".into(),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let output = match worker {
        Some(worker) => worker
            .join()
            .map_err(|_| MigrateError::Other("SQL dump writer failed".into()))
            .and_then(|r| r),
        None => {
            written.ok_or_else(|| MigrateError::Other("SQL dump writer did not complete".into()))
        }
    };
    let stderr = crate::platform::collect_pipe(stderr);
    let status = status?;
    let output = output?;
    if !status.success() {
        return Err(MigrateError::Other(format!(
            "SQL dump failed: {}",
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    finish_dump(output)
}

/// Puts a finished dump in place: only a complete one replaces `output_sql`;
/// an incomplete one is removed and whatever was at `output_sql` is kept.
fn finish_dump(output: crate::recovery_output::Output) -> Result<()> {
    require_complete_dump(output.partial())?;
    output.finish()
}

/// The closing comment mysqldump writes after the last statement. Its exit
/// code alone doesn't prove the file is whole (a full disk or a killed
/// process can leave a truncated file behind a success further up).
const DUMP_COMPLETED: &[u8] = b"-- Dump completed";

/// Refuses a dump file that doesn't end with mysqldump's closing comment.
/// Only the last few KB are read, so this is cheap on any size of dump.
pub(crate) fn require_complete_dump(path: &Path) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 4096;
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL)))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    if tail
        .windows(DUMP_COMPLETED.len())
        .any(|w| w == DUMP_COMPLETED)
    {
        Ok(())
    } else {
        Err(MigrateError::GateBlocked(format!(
            "{} doesn't end with mysqldump's \"-- Dump completed\" line, so it may be truncated",
            path.display()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_workers_share_job_retry_totals_without_leaking_to_another_job() {
        let control = JobControl::default();
        with_job(control.clone(), || {
            record_lock_retry(100);
            let inherited = worker_control();
            std::thread::scope(|scope| {
                scope.spawn(|| with_job(inherited, || record_lock_retry(200)));
            });
            assert_eq!(job_retry_totals(), Some((2, 300)));
            with_job(JobControl::default(), || {
                assert_eq!(job_retry_totals(), Some((0, 0)))
            });
            assert_eq!(job_retry_totals(), Some((2, 300)));
        });
        assert_eq!(control.retry_totals(), (2, 300));
    }

    #[test]
    fn a_dump_must_end_with_mysqldumps_closing_comment() {
        let dir =
            std::env::temp_dir().join(format!("xampp-dump-tail-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("db.sql");
        let body = "INSERT INTO t VALUES (1);\n".repeat(1000);
        std::fs::write(
            &file,
            format!("-- MariaDB dump\n{body}\n-- Dump completed on 2026-11-05 10:00:00\n"),
        )
        .unwrap();
        require_complete_dump(&file).unwrap();
        // Truncated mid-way: everything up to the last statement, no trailer.
        std::fs::write(&file, format!("-- MariaDB dump\n{body}")).unwrap();
        assert!(require_complete_dump(&file)
            .unwrap_err()
            .to_string()
            .contains("truncated"));
        std::fs::write(&file, "").unwrap();
        assert!(require_complete_dump(&file).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Audit 2026-11-06: a retry over an earlier backup emptied a good
    /// export before dumping, and deleted it when the new dump failed.
    #[test]
    fn a_failed_redump_keeps_the_earlier_good_export() {
        use std::io::Write;
        let dir =
            std::env::temp_dir().join(format!("xampp-dump-retry-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let sql = dir.join("database-0001.sql");
        let good = "-- MariaDB dump\nINSERT INTO t VALUES (1);\n-- Dump completed on 2026-11-05 10:00:00\n";
        std::fs::write(&sql, good).unwrap();
        let mut output = crate::recovery_output::Output::new(&sql).unwrap();
        output
            .write_all(b"-- MariaDB dump\nINSERT INTO t VALU")
            .unwrap();
        let partial = output.partial().to_owned();
        assert!(finish_dump(output).is_err());
        assert_eq!(
            std::fs::read_to_string(&sql).unwrap(),
            good,
            "the earlier export is untouched"
        );
        assert!(!partial.exists(), "the incomplete dump is removed");
        let newer = good.replace("(1)", "(2)");
        let mut output = crate::recovery_output::Output::new(&sql).unwrap();
        let partial = output.partial().to_owned();
        output.write_all(newer.as_bytes()).unwrap();
        finish_dump(output).unwrap();
        assert_eq!(
            std::fs::read_to_string(&sql).unwrap(),
            newer,
            "a complete dump replaces it"
        );
        assert!(!partial.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounded_dump_child_fixture() {
        let Ok(mode) = std::env::var("XAMPP_TOOLBOX_BOUNDED_DUMP_TEST") else {
            return;
        };
        use std::io::Write;
        std::fs::write(
            std::env::var_os("XAMPP_TOOLBOX_BOUNDED_DUMP_PID").unwrap(),
            std::process::id().to_string(),
        )
        .unwrap();
        // More than a pipe buffer, with stderr drained concurrently.
        std::io::stderr()
            .write_all(&vec![b'e'; 256 * 1024])
            .unwrap();
        std::io::stdout()
            .write_all(&vec![b'x'; 1024 * 1024])
            .unwrap();
        std::io::stdout().flush().unwrap();
        if mode == "stall" {
            std::thread::sleep(Duration::from_secs(30));
        } else {
            println!("\n-- Dump completed on 2026-11-21");
        }
    }

    #[test]
    fn shared_dump_enforces_runtime_capacity_and_reaps_failed_children() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CHECKS: AtomicUsize = AtomicUsize::new(0);
        static MODE: AtomicUsize = AtomicUsize::new(0);
        fn space(_: &Path) -> Option<u64> {
            let check = CHECKS.fetch_add(1, Ordering::SeqCst);
            // Constructor and first write pass; later writes see the drop.
            if check < 2 {
                Some(crate::recovery_output::RESERVE + (4 << 20))
            } else if MODE.load(Ordering::SeqCst) == 0 {
                Some(crate::recovery_output::RESERVE)
            } else {
                None
            }
        }
        let dir =
            std::env::temp_dir().join(format!("xampp-bounded-dump-{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        let destination = dir.join("database.sql");
        let pid_file = dir.join("child.pid");
        let command = |mode: &str| {
            let mut command = crate::platform::command(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "jobs::tests::bounded_dump_child_fixture",
                    "--nocapture",
                ])
                .env("XAMPP_TOOLBOX_BOUNDED_DUMP_TEST", mode)
                .env("XAMPP_TOOLBOX_BOUNDED_DUMP_PID", &pid_file);
            command
        };
        for mode in 0..3 {
            CHECKS.store(0, Ordering::SeqCst);
            MODE.store(mode, Ordering::SeqCst);
            std::fs::write(&destination, "earlier completed export").unwrap();
            let output = if mode < 2 {
                crate::recovery_output::Output::with_space(&destination, space).unwrap()
            } else {
                crate::recovery_output::Output::new(&destination)
                    .unwrap()
                    .limited_to(8192)
            };
            let partial = output.partial().to_owned();
            let started = std::time::Instant::now();
            let error = dump_command_into(&mut command("stall"), output, None)
                .unwrap_err()
                .to_string();
            let expected = ["not enough free disk space", "can't be read", "budget"][mode];
            assert!(error.contains(expected), "{error}");
            assert!(started.elapsed() < Duration::from_secs(10));
            if mode < 2 {
                assert!(
                    CHECKS.load(Ordering::SeqCst) >= 3,
                    "must fail after writing began"
                );
            }
            assert!(!partial.exists());
            assert_eq!(
                std::fs::read_to_string(&destination).unwrap(),
                "earlier completed export"
            );
            #[cfg(windows)]
            {
                use windows_sys::Win32::{
                    Foundation::CloseHandle,
                    System::Threading::{
                        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                    },
                };
                let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().parse().unwrap();
                // The process may already be gone. If its handle still exists,
                // its exit code must show that it was stopped, not left asleep.
                unsafe {
                    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if !process.is_null() {
                        let mut exit = 259;
                        let ok = GetExitCodeProcess(process, &mut exit);
                        CloseHandle(process);
                        assert_ne!(ok, 0);
                        assert_ne!(exit, 259, "failed dumper is still running");
                    }
                }
            }
        }
        // The estimate is not a cap: a dump larger than an earlier estimate
        // still completes when actual capacity and its byte budget allow it.
        let output = crate::recovery_output::Output::new(&destination)
            .unwrap()
            .limited_to(2 << 20);
        let partial = output.partial().to_owned();
        dump_command_into(&mut command("complete"), output, None).unwrap();
        assert!(std::fs::metadata(&destination).unwrap().len() > 1024 * 1024);
        require_complete_dump(&destination).unwrap();
        assert!(!partial.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn xampp_backups_exclude_component_remnants_without_excluding_site_subfolders() {
        let root = std::env::temp_dir().join(format!(
            "xampp-copy-exclusions-{:016x}",
            rand::random::<u64>()
        ));
        let deleting = "xampp-toolbox-deleting-mysql-previous-10.4.32-0123456789abcdef";
        for rel in [
            "php-previous-8.2.12",
            "mysql-failed-10.11",
            "phpMyAdmin-previous-5.2.1",
            "mysql-incoming-11.8",
            "tomcat-incoming-9.0.124",
            "tomcat-previous-8.5.96",
            "tomcat-failed-9.0.124",
            "mailpit-incoming-1.35.0",
            "mailpit-previous-1.34.0",
            "mailpit-failed-20261128-101500",
            "mailpit",
            deleting,
            "htdocs/mysql-previous-site",
            "php",
            "mysql",
            "phpMyAdmin",
        ] {
            std::fs::create_dir_all(root.join(rel)).unwrap();
        }
        let excluded = xampp_copy_exclusions(&root).unwrap();
        for rel in [
            "mysql/data",
            "php-previous-8.2.12",
            "mysql-failed-10.11",
            "phpMyAdmin-previous-5.2.1",
            "mysql-incoming-11.8",
            "tomcat-incoming-9.0.124",
            "tomcat-previous-8.5.96",
            "tomcat-failed-9.0.124",
            "mailpit-incoming-1.35.0",
            "mailpit-previous-1.34.0",
            "mailpit-failed-20261128-101500",
            deleting,
        ] {
            assert!(excluded.contains(&root.join(rel)));
        }
        assert!(!excluded.contains(&root.join("mailpit")));
        assert!(!excluded.contains(&root.join("htdocs/mysql-previous-site")));
        assert!(!excluded.contains(&root.join("php")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn backups_leave_mailpit_messages_out_unless_asked() {
        let base = std::env::temp_dir().join(format!(
            "xampp-mailpit-backup-{:016x}",
            rand::random::<u64>()
        ));
        let root = base.join("xampp");
        let data = root.join("mailpit").join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(root.join("mailpit").join("logs")).unwrap();
        std::fs::create_dir_all(root.join("mysql").join("data")).unwrap();
        std::fs::write(root.join("mailpit").join("mailpit.exe"), b"MZ").unwrap();
        std::fs::write(root.join("mailpit").join("mailpit.json"), b"{}").unwrap();
        std::fs::write(
            root.join("mailpit").join("logs").join("mailpit.log"),
            b"log",
        )
        .unwrap();
        for name in ["mailpit.db", "mailpit.db-wal", "mailpit.db-shm"] {
            std::fs::write(data.join(name), b"messages").unwrap();
        }
        std::fs::write(data.join("other.txt"), b"mine").unwrap();
        let default = backup_excluded_files(&root, false);
        assert_eq!(default.len(), 4);
        assert!(
            default[0].ends_with(r"mailpit\data\mailpit.db"),
            "{default:?}"
        );
        assert!(backup_excluded_files(&root, true).is_empty());

        let without = base.join("without");
        std::fs::create_dir_all(root.join("php-versions/8.3.36")).unwrap();
        std::fs::write(root.join("php-versions/8.3.36/php.ini"), b"kept settings").unwrap();
        let log = base.join("without.log");
        let result = robocopy_backup_files(&root, &without, &log, None, false, false).unwrap();
        require_robocopy_integrity(&result, "test copy").unwrap();
        assert!(!without.join("php-versions").exists());
        let copied = without.join("mailpit");
        assert!(copied.join("mailpit.exe").is_file());
        assert!(copied.join("mailpit.json").is_file());
        assert!(copied.join("logs").join("mailpit.log").is_file());
        assert!(copied.join("data").join("other.txt").is_file());
        for name in ["mailpit.db", "mailpit.db-wal", "mailpit.db-shm"] {
            assert!(
                !copied.join("data").join(name).exists(),
                "{name} was copied"
            );
        }

        let with = base.join("with");
        let result =
            robocopy_backup_files(&root, &with, &base.join("with.log"), None, true, true).unwrap();
        require_robocopy_integrity(&result, "test copy").unwrap();
        assert_eq!(
            std::fs::read(with.join("php-versions/8.3.36/php.ini")).unwrap(),
            b"kept settings"
        );
        for name in ["mailpit.db", "mailpit.db-wal", "mailpit.db-shm"] {
            assert!(
                with.join("mailpit").join("data").join(name).is_file(),
                "{name}"
            );
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn streaming_client_fixture() {
        if std::env::var_os("XAMPP_STREAM_FIXTURE").is_none() {
            return;
        }
        use std::io::{Read, Write};
        // Emit more than a pipe can buffer before consuming input.
        std::io::stderr()
            .write_all(&vec![b'e'; 256 * 1024])
            .unwrap();
        let mut bytes = 0usize;
        let mut buffer = [0u8; 8192];
        loop {
            let count = std::io::stdin().read(&mut buffer).unwrap();
            if count == 0 {
                break;
            }
            bytes += count;
        }
        println!("streamed-bytes={bytes}");
    }

    #[test]
    fn streaming_input_and_chatty_stderr_cannot_deadlock() {
        let mut command = crate::platform::command(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "jobs::tests::streaming_client_fixture",
                "--nocapture",
            ])
            .env("XAMPP_STREAM_FIXTURE", "1");
        let result = run_streaming(
            &mut command,
            Box::new(std::io::Cursor::new(vec![b'x'; 4 * 1024 * 1024])),
        )
        .unwrap();
        assert!(result.contains("streamed-bytes=4194304"), "{result}");
    }

    // Captured verbatim from a real `robocopy.exe` run against a fixture
    // tree (Dirs: 6 total, 4 copied, 2 skipped because they already
    // existed at the destination; Files: 1 total, 1 copied).
    const REAL_SUCCESS_LOG: &str = "\
-------------------------------------------------------------------------------
   ROBOCOPY     ::     Robust File Copy for Windows
-------------------------------------------------------------------------------

  Started : Wednesday, 14 October 2026 9:49:49 PM
   Source : C:\\fake\\src\\
     Dest : C:\\fake\\dst\\

    Files : *.*

 Exc Dirs : C:\\fake\\src\\mysql\\data

  Options : *.* /NDL /NFL /S /E /DCOPY:DA /COPY:DAT /PURGE /MIR /NP /R:2 /W:2

------------------------------------------------------------------------------


------------------------------------------------------------------------------

               Total    Copied   Skipped  Mismatch    FAILED    Extras
    Dirs :         6         4         2         0         0         0
   Files :         1         1         0         0         0         0
   Bytes :        16        16         0         0         0         0
   Times :   0:00:00   0:00:00                       0:00:00   0:00:00


   Speed :              16,000 Bytes/sec.
   Speed :               0.916 MegaBytes/min.
   Ended : Wednesday, 14 October 2026 9:49:49 PM
";

    #[test]
    fn a_translated_summary_is_read_by_position_even_in_another_code_page() {
        let german = REAL_SUCCESS_LOG
            .replace(
                "    Dirs :         6         4",
                " Verzeich.:         6         4",
            )
            .replace(
                "   Files :         1         1         0         0         0",
                "  Dateien:         1         1         0         0         3",
            )
            .replace("Skipped", "\u{dc}bersprungen");
        // OEM 850: Ü is 0x9A, not valid UTF-8.
        let bytes: Vec<u8> = german
            .chars()
            .map(|c| if c == '\u{dc}' { 0x9A } else { c as u8 })
            .collect();
        let dir = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-robocopy-de-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("robocopy.log");
        std::fs::write(&log_path, bytes).unwrap();
        let summary = parse_robocopy_log(&log_path);
        assert_eq!(summary.dirs, Some(4));
        assert_eq!(summary.files, Some(1));
        assert_eq!(summary.failed, Some(3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_copied_column_not_total_from_real_robocopy_output() {
        let dirs = capture_summary_row(REAL_SUCCESS_LOG, "Dirs").unwrap();
        assert_eq!(
            dirs.copied, 4,
            "must be the Copied column (4), not Total (6)"
        );
        assert_eq!(dirs.skipped, 2);
        assert_eq!(dirs.failed, 0);

        let files = capture_summary_row(REAL_SUCCESS_LOG, "Files").unwrap();
        assert_eq!(files.copied, 1);
        assert_eq!(files.skipped, 0);
        assert_eq!(files.failed, 0);
    }

    #[test]
    fn parse_robocopy_log_populates_all_four_fields_not_just_dirs_and_files() {
        let dir = std::env::temp_dir().join(format!(
            "xampp-toolbox-test-robocopy-log-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("robocopy.log");
        std::fs::write(&log_path, REAL_SUCCESS_LOG).unwrap();

        let summary = parse_robocopy_log(&log_path);
        assert_eq!(summary.dirs, Some(4));
        assert_eq!(summary.files, Some(1));
        // Previously always None: the old regex looked for standalone
        // "Skipped:"/"Failed:" lines robocopy never actually produces.
        assert_eq!(summary.skipped, Some(0));
        assert_eq!(summary.failed, Some(0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn appended_log_uses_the_latest_runs_summary() {
        let second_run_failed = REAL_SUCCESS_LOG.replace(
            "   Files :         1         1         0         0         0         0",
            "   Files :         3         1         0         0         2         0",
        );
        let appended = format!("{REAL_SUCCESS_LOG}{second_run_failed}");
        assert_eq!(capture_summary_row(&appended, "Files").unwrap().failed, 2);
        let appended_other_way = format!("{second_run_failed}{REAL_SUCCESS_LOG}");
        assert_eq!(
            capture_summary_row(&appended_other_way, "Files")
                .unwrap()
                .failed,
            0
        );
    }

    fn cancelled_job() -> JobControl {
        let ctrl = JobControl::new(None);
        ctrl.cancel_flag().store(true, Ordering::SeqCst);
        ctrl
    }

    #[test]
    fn no_job_means_never_cancelled() {
        assert!(!cancel_requested());
        assert!(check_cancelled().is_ok());
    }

    #[test]
    fn a_second_ctrl_c_ends_the_command_except_during_a_step_that_cant_stop() {
        assert_eq!(console_break(false, false), ConsoleBreak::StopAtSafePoint);
        assert_eq!(console_break(false, true), ConsoleBreak::StopAtSafePoint);
        assert_eq!(console_break(true, false), ConsoleBreak::EndNow);
        assert_eq!(console_break(true, true), ConsoleBreak::StillFinishing);
        // Other tests run sections in parallel, so only "at least this one".
        uncancellable(|| assert!(NO_RETURN_DEPTH.load(Ordering::SeqCst) > 0));
    }

    #[test]
    fn a_panic_in_a_guarded_section_becomes_an_error_and_resets_the_counters() {
        let result: Result<()> = uncancellable_guarded(|| panic!("boom"));
        let message = result.unwrap_err().to_string();
        assert!(message.contains("boom"), "{message}");
        assert_eq!(
            UNCANCELLABLE_DEPTH.with(|d| d.get()),
            0,
            "this thread is cancellable again"
        );
        assert_eq!(uncancellable_guarded(|| Ok(7)).unwrap(), 7);
    }

    #[test]
    fn uncancellable_section_ignores_a_cancel_request() {
        with_job(cancelled_job(), || {
            assert!(cancel_requested());
            assert!(!uncancellable(cancel_requested));
            assert!(
                cancel_requested(),
                "cancellation applies again after the section"
            );
        });
        assert!(!cancel_requested(), "job is removed when with_job returns");
    }

    #[test]
    fn progress_reaches_the_job_sink() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = seen.clone();
        let ctrl = JobControl::new(Some(Arc::new(move |m: &str| {
            sink.lock().unwrap().push(m.into())
        })));
        with_job(ctrl, || report_progress("step one"));
        report_progress("outside any job");
        assert_eq!(*seen.lock().unwrap(), vec!["step one".to_string()]);
    }

    #[test]
    fn cancel_kills_a_running_child_promptly() {
        let ctrl = JobControl::new(None);
        let flag = ctrl.cancel_flag();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            flag.store(true, Ordering::SeqCst);
        });
        let started = std::time::Instant::now();
        let result = with_job(ctrl, || {
            let mut child = crate::platform::command("ping.exe")
                .args(["-n", "30", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            wait_cancellable(&mut child)
        });
        canceller.join().unwrap();
        assert!(matches!(result, Err(MigrateError::Cancelled)), "{result:?}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "child should be killed, not waited out"
        );
    }

    /// Serves `body` once on a local port and returns its URL.
    fn serve_once(body: &'static [u8]) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
            }
        });
        format!("http://127.0.0.1:{port}/file.zip")
    }

    fn temp_file_path(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("xampp-toolbox-dl-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("file.zip")
    }

    #[test]
    fn download_lands_at_dest_with_no_part_file_left() {
        let dest = temp_file_path("ok");
        download(
            &serve_once(b"PK\x03\x04payload"),
            &dest,
            false,
            MAX_DOWNLOAD_BYTES,
        )
        .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"PK\x03\x04payload");
        assert!(!dest.with_extension("zip.part").exists());
        let _ = std::fs::remove_dir_all(dest.parent().unwrap());
    }

    /// Pass 35 L1: every download (phpMyAdmin's too) words progress the same.
    #[test]
    fn download_progress_names_the_size_when_the_server_gives_it() {
        let mb = 1024 * 1024;
        assert_eq!(
            download_progress_message(5 * mb, Some(15 * mb)),
            "Downloading: 5 of 15 MB"
        );
        assert_eq!(download_progress_message(5 * mb, None), "Downloading: 5 MB");
    }

    /// Audit 2026-11-06: a server could fill the drive before the hash check.
    #[test]
    fn an_oversized_download_is_refused_before_anything_is_saved() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\nPK",
                    MAX_DOWNLOAD_BYTES + 1
                );
            }
        });
        let dest = temp_file_path("huge");
        let err = download(
            &format!("http://127.0.0.1:{port}/file.zip"),
            &dest,
            false,
            MAX_DOWNLOAD_BYTES,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("larger than this app accepts"), "{err}");
        assert!(!dest.exists() && !dest.with_extension("zip.part").exists());
        let _ = std::fs::remove_dir_all(dest.parent().unwrap());
    }

    #[test]
    fn downloads_refuse_plain_http() {
        let dest = temp_file_path("http");
        // The local server would answer; the client refuses before asking.
        assert!(download_file(&serve_once(b"PK\x03\x04payload"), &dest).is_err());
        assert!(!dest.exists() && !dest.with_extension("zip.part").exists());
        let _ = std::fs::remove_dir_all(dest.parent().unwrap());
    }

    #[test]
    fn cancelled_download_leaves_neither_dest_nor_part_file() {
        let dest = temp_file_path("cancel");
        let url = serve_once(b"PK\x03\x04payload");
        let result = with_job(cancelled_job(), || {
            download(&url, &dest, false, MAX_DOWNLOAD_BYTES)
        });
        assert!(matches!(result, Err(MigrateError::Cancelled)), "{result:?}");
        assert!(!dest.exists());
        assert!(!dest.with_extension("zip.part").exists());
        let _ = std::fs::remove_dir_all(dest.parent().unwrap());
    }

    #[test]
    fn detects_a_nonzero_failed_count_in_the_files_row() {
        // Same verified shape as REAL_SUCCESS_LOG with the Files row's
        // FAILED column (5th number) changed from 0 to 2.
        let log_with_failures = REAL_SUCCESS_LOG.replace(
            "   Files :         1         1         0         0         0         0",
            "   Files :         3         1         0         0         2         0",
        );
        let files = capture_summary_row(&log_with_failures, "Files").unwrap();
        assert_eq!(
            files.failed, 2,
            "require_robocopy_integrity depends on this being nonzero"
        );
    }

    fn robocopy_result(files_failed: Option<u64>) -> RobocopyResult {
        RobocopyResult {
            exit_code: 1,
            log_path: PathBuf::from("robocopy.log"),
            dirs_copied: Some(1),
            files_copied: Some(10),
            files_skipped: Some(0),
            files_failed,
        }
    }

    #[test]
    fn require_robocopy_integrity_passes_with_no_failures() {
        assert!(require_robocopy_integrity(&robocopy_result(Some(0)), "test").is_ok());
    }

    #[test]
    fn require_robocopy_integrity_blocks_when_the_summary_is_unreadable() {
        let msg = require_robocopy_integrity(&robocopy_result(None), "backup file copy")
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains("couldn't be read") && msg.contains("robocopy.log"),
            "{msg}"
        );
    }

    #[test]
    fn require_robocopy_integrity_blocks_on_any_failed_file() {
        let err = require_robocopy_integrity(&robocopy_result(Some(3)), "cold DB snapshot")
            .expect_err("should block on failed files");
        let msg = err.to_string();
        assert!(msg.contains("cold DB snapshot"));
        assert!(msg.contains('3'));
    }
}
