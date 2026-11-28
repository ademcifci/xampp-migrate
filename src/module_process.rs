//! Starting a server so it outlives this app, finding it again and stopping
//! it by identity (docs/SERVERS_AND_MAILPIT_PLAN.md §2.10). Shared code: the
//! Servers screen reuses it.
//!
//! The identity of a program is the exact path of its image, normalised and
//! compared without regard to case. A program in a look-alike folder
//! (`mailpit-previous-1.33.0\mailpit.exe`, `D:\xampp2\mailpit\mailpit.exe`) is
//! never found, so it's never ended. Everything is behind [`ProcessControl`],
//! so tests use [`fake::FakeProcesses`] and never start or end a real program.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};

/// A program this app started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub pid: u32,
    /// The process's creation time (Windows FILETIME), with the PID the
    /// identity of this one process.
    pub creation_time: u64,
    pub exe: PathBuf,
}

/// A running program whose image is exactly the path asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Running {
    pub pid: u32,
    pub exe: PathBuf,
}

/// What a stop did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StopOutcome {
    /// The PIDs that were ended.
    pub ended: Vec<u32>,
}

pub trait ProcessControl {
    /// Starts `exe` so it keeps running after this app closes, with its
    /// output discarded. `args` are passed one by one.
    fn start_detached(&self, exe: &Path, args: &[String], cwd: &Path) -> Result<Started>;
    /// Start Java without inherited JVM option injection variables.
    fn start_detached_clean_java(
        &self,
        exe: &Path,
        args: &[String],
        cwd: &Path,
    ) -> Result<Started> {
        let _ = (exe, args, cwd);
        Err(MigrateError::GateBlocked(
            "This process controller cannot start Java with a clean environment.".into(),
        ))
    }
    /// Every running program whose image path is exactly `exe`.
    fn find(&self, exe: &Path) -> Result<Vec<Running>>;
    /// Find processes for a consistent database copy, refusing unreadable identities.
    fn find_mailpit_for_copy(&self, exe: &Path) -> Result<Vec<Running>> {
        self.find(exe)
    }
    /// Ends every program whose image path is exactly `exe`, and nothing
    /// else.
    fn stop(&self, exe: &Path) -> Result<StopOutcome>;
}

/// `path` as it is compared: normalised (lower case on Windows, `.`/`..`
/// resolved, links followed where the path exists).
pub fn identity_key(path: &Path) -> String {
    crate::safety_io::normalized(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .replace('/', "\\")
        .to_lowercase()
}

/// The (PID, image path) pairs in `candidates` whose path is exactly `exe`.
/// An unreadable (empty or mangled) path never matches.
pub fn matching(exe: &Path, candidates: &[(u32, String)]) -> Vec<Running> {
    let want = identity_key(exe);
    candidates
        .iter()
        .filter(|(_, path)| !path.trim().is_empty() && !crate::services::path_mangled(path))
        .filter(|(_, path)| identity_key(Path::new(path)) == want)
        .map(|(pid, path)| Running {
            pid: *pid,
            exe: PathBuf::from(path),
        })
        .collect()
}

/// Where the start of module `id` is recorded.
pub fn record_path(work: &Path, id: &str) -> PathBuf {
    work.join("modules").join(format!("{id}.json"))
}

pub fn save_record(work: &Path, id: &str, started: &Started) -> Result<()> {
    crate::safety_io::atomic_write(&record_path(work, id), &serde_json::to_vec_pretty(started)?)?;
    Ok(())
}

/// The recorded start, if there is one and it can be read.
pub fn load_record(work: &Path, id: &str) -> Option<Started> {
    serde_json::from_slice(&std::fs::read(record_path(work, id)).ok()?).ok()
}

/// Whether `record` is a live process: same PID, same image, same creation
/// time. A reused PID doesn't count.
pub fn record_is_alive(record: &Started) -> bool {
    crate::owned_process::process_identity(record.pid).is_ok_and(|(exe, created)| {
        identity_key(&exe) == identity_key(&record.exe) && created == record.creation_time
    })
}

/// While alive, this process's std handles are not inheritable. Restores the
/// original flags on drop.
#[cfg(windows)]
struct StdHandlesNotInheritable(Vec<(windows_sys::Win32::Foundation::HANDLE, u32)>);

#[cfg(windows)]
impl StdHandlesNotInheritable {
    fn new() -> Self {
        use windows_sys::Win32::Foundation::{
            GetHandleInformation, SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        };
        use windows_sys::Win32::System::Console::{
            GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        let mut saved = Vec::new();
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            unsafe {
                let handle = GetStdHandle(which);
                if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                    continue;
                }
                let mut flags = 0u32;
                if GetHandleInformation(handle, &mut flags) != 0
                    && flags & HANDLE_FLAG_INHERIT != 0
                    && SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) != 0
                {
                    saved.push((handle, flags & HANDLE_FLAG_INHERIT));
                }
            }
        }
        Self(saved)
    }
}

#[cfg(windows)]
impl Drop for StdHandlesNotInheritable {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        for &(handle, flags) in &self.0 {
            unsafe {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, flags);
            }
        }
    }
}

/// The real thing.
pub struct LiveProcesses;

impl LiveProcesses {
    fn spawn_detached(
        &self,
        exe: &Path,
        args: &[String],
        cwd: &Path,
        clean_java: bool,
    ) -> Result<Started> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use std::process::Stdio;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
            let base = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
            // std spawns with bInheritHandles=TRUE, so the child would also
            // inherit this process's own stdout/stderr (often the caller's
            // pipe) and hold it open until it exits: `tool | Out-String`
            // would hang. Clear the inherit flag on our std handles for the
            // duration of the spawn. Safe for later `Stdio::inherit()`
            // children: std duplicates the std handle as inheritable
            // (`use_stdio_id` in sys/process/windows.rs) rather than
            // passing it directly. Restored on drop, error paths included.
            let _no_inherit = StdHandlesNotInheritable::new();
            let spawn = |flags: u32| {
                // Not `platform::command`: that adds the console group
                // flags, and this program must not share this app's console.
                let mut command = std::process::Command::new(exe);
                if clean_java {
                    for key in [
                        "JAVA_TOOL_OPTIONS",
                        "_JAVA_OPTIONS",
                        "JDK_JAVA_OPTIONS",
                        "CLASSPATH",
                        "CATALINA_OPTS",
                        "JAVA_OPTS",
                    ] {
                        command.env_remove(key);
                    }
                }
                command
                    .args(args)
                    .current_dir(cwd)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(flags)
                    .spawn()
            };
            // Breakaway is refused (access denied) when the job this app
            // runs in doesn't allow it. The program is then still detached
            // from the console and from this app's process group, and is not
            // placed in any job of this app's own.
            let child = match spawn(base | CREATE_BREAKAWAY_FROM_JOB) {
                Ok(child) => child,
                Err(e) if e.raw_os_error() == Some(5) => {
                    spawn(base).map_err(|e| start_error(exe, &e))?
                }
                Err(e) => return Err(start_error(exe, &e)),
            };
            let pid = child.id();
            // Leave the handle: dropping a `Child` doesn't end the process.
            drop(child);
            let (actual, creation_time) = crate::owned_process::process_identity(pid)
                .map_err(|e| {
                    MigrateError::Other(format!(
                        "{} started (PID {pid}) but its identity can't be read ({e}); check it in Task Manager",
                        exe.display()
                    ))
                })?;
            Ok(Started {
                pid,
                creation_time,
                exe: actual,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (exe, args, cwd, clean_java);
            Err(MigrateError::Other(
                "starting a detached program needs Windows".into(),
            ))
        }
    }
}

impl ProcessControl for LiveProcesses {
    fn start_detached(&self, exe: &Path, args: &[String], cwd: &Path) -> Result<Started> {
        self.spawn_detached(exe, args, cwd, false)
    }
    fn start_detached_clean_java(
        &self,
        exe: &Path,
        args: &[String],
        cwd: &Path,
    ) -> Result<Started> {
        self.spawn_detached(exe, args, cwd, true)
    }

    fn find(&self, exe: &Path) -> Result<Vec<Running>> {
        let folder = exe.parent().unwrap_or(exe);
        let all = crate::services::processes_under(folder)?;
        Ok(matching(exe, &all))
    }

    fn find_mailpit_for_copy(&self, exe: &Path) -> Result<Vec<Running>> {
        let out = crate::services::powershell_output(
            "$ErrorActionPreference='Stop'; Get-CimInstance Win32_Process -Filter \"Name='mailpit.exe'\" | ForEach-Object { Write-Output (\"{0}`t{1}\" -f $_.ProcessId, $_.ExecutablePath) }",
        ).map_err(|e| MigrateError::Other(format!("could not list Mailpit processes: {e}")))?;
        if !out.status.success() {
            return Err(MigrateError::Other(
                "could not list Mailpit processes".into(),
            ));
        }
        let output = std::str::from_utf8(&out.stdout).map_err(|_| {
            MigrateError::Other("Mailpit process paths could not be decoded".into())
        })?;
        let mut candidates = Vec::new();
        for line in output.lines() {
            let (pid, path) = line
                .split_once('\t')
                .ok_or_else(|| MigrateError::Other("invalid Mailpit process record".into()))?;
            let pid = pid
                .trim()
                .parse()
                .map_err(|_| MigrateError::Other("invalid Mailpit process PID".into()))?;
            if path.trim().is_empty() || crate::services::path_mangled(path) {
                return Err(MigrateError::Other(format!(
                    "Mailpit process PID {pid} has an unreadable executable path"
                )));
            }
            candidates.push((pid, path.to_owned()));
        }
        Ok(matching(exe, &candidates))
    }

    fn stop(&self, exe: &Path) -> Result<StopOutcome> {
        let mut outcome = StopOutcome::default();
        for found in self.find(exe)? {
            let owned = crate::owned_process::OwnedProcess::capture(found.pid, &found.exe, exe)
                .map_err(|e| {
                    MigrateError::GateBlocked(format!(
                        "{} (PID {}) can't be ended from here ({e}). If it runs under another account (the \
                         Start with Windows task), end it with the task instead",
                        exe.display(),
                        found.pid
                    ))
                })?;
            owned.stop().map_err(|e| {
                MigrateError::GateBlocked(format!(
                    "{} (PID {}) wouldn't end ({e}). If it runs under another account (the Start with Windows \
                     task), end it with the task instead",
                    exe.display(),
                    found.pid
                ))
            })?;
            outcome.ended.push(found.pid);
        }
        Ok(outcome)
    }
}

#[cfg(windows)]
fn start_error(exe: &Path, e: &std::io::Error) -> MigrateError {
    MigrateError::GateBlocked(format!("couldn't start {}: {e}", exe.display()))
}

/// An in-memory process table for tests.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    pub struct FakeProcesses {
        pub running: RefCell<Vec<(u32, PathBuf)>>,
        pub next_pid: Cell<u32>,
        pub fail_start: Cell<bool>,
        pub fail_stop: Cell<bool>,
        pub calls: RefCell<Vec<String>>,
    }

    impl FakeProcesses {
        pub fn add(&self, exe: &Path) -> u32 {
            let pid = self.next_pid.get() + 1000;
            self.next_pid.set(self.next_pid.get() + 1);
            self.running.borrow_mut().push((pid, exe.to_path_buf()));
            pid
        }

        pub fn count(&self, exe: &Path) -> usize {
            let want = identity_key(exe);
            self.running
                .borrow()
                .iter()
                .filter(|(_, p)| identity_key(p) == want)
                .count()
        }

        pub fn any_named(&self, name: &str) -> bool {
            self.running.borrow().iter().any(|(_, p)| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name))
            })
        }
    }

    impl ProcessControl for FakeProcesses {
        fn start_detached(&self, exe: &Path, args: &[String], _cwd: &Path) -> Result<Started> {
            self.calls
                .borrow_mut()
                .push(format!("start {} {}", exe.display(), args.join(" ")));
            if self.fail_start.get() {
                return Err(MigrateError::GateBlocked("couldn't start it".into()));
            }
            let pid = self.add(exe);
            Ok(Started {
                pid,
                creation_time: 1,
                exe: exe.to_path_buf(),
            })
        }

        fn find(&self, exe: &Path) -> Result<Vec<Running>> {
            let all: Vec<(u32, String)> = self
                .running
                .borrow()
                .iter()
                .map(|(pid, p)| (*pid, p.to_string_lossy().into_owned()))
                .collect();
            Ok(matching(exe, &all))
        }

        fn stop(&self, exe: &Path) -> Result<StopOutcome> {
            self.calls
                .borrow_mut()
                .push(format!("stop {}", exe.display()));
            if self.fail_stop.get() {
                return Err(MigrateError::GateBlocked("it wouldn't end".into()));
            }
            let found = self.find(exe)?;
            let pids: Vec<u32> = found.iter().map(|r| r.pid).collect();
            self.running.borrow_mut().retain(|(p, _)| !pids.contains(p));
            Ok(StopOutcome { ended: pids })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeProcesses;
    use super::*;

    fn exe() -> PathBuf {
        PathBuf::from(r"C:\xampp\mailpit\mailpit.exe")
    }

    #[test]
    fn matching_takes_only_the_exact_path_ignoring_case_and_slashes() {
        let candidates = vec![
            (1, r"C:\xampp\mailpit\mailpit.exe".to_owned()),
            (2, r"c:\XAMPP\Mailpit\MAILPIT.EXE".to_owned()),
            (3, "C:/xampp/mailpit/mailpit.exe".to_owned()),
            (4, r"C:\xampp\mailpit\.\mailpit.exe".to_owned()),
            (5, r"C:\xampp\mailpit\sub\..\mailpit.exe".to_owned()),
        ];
        let pids: Vec<u32> = matching(&exe(), &candidates)
            .iter()
            .map(|r| r.pid)
            .collect();
        assert_eq!(pids, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn look_alike_paths_never_match() {
        let candidates = vec![
            (
                1,
                r"C:\xampp\mailpit-previous-1.33.0\mailpit.exe".to_owned(),
            ),
            (2, r"C:\xampp2\mailpit\mailpit.exe".to_owned()),
            (3, r"C:\xampp\mailpit\mailpit.exe.bak".to_owned()),
            (4, r"C:\xampp\mailpit\bin\mailpit.exe".to_owned()),
            (5, r"C:\xampp\mailpit\mailpit2.exe".to_owned()),
            (6, r"C:\xampp\MailpitX\mailpit.exe".to_owned()),
            (7, r"D:\xampp\mailpit\mailpit.exe".to_owned()),
            (8, String::new()),
            (9, "C:\\xampp\\mailpit\\mail?it.exe".to_owned()),
        ];
        assert!(matching(&exe(), &candidates).is_empty());
    }

    #[test]
    fn fake_stop_ends_only_the_exact_path() {
        let procs = FakeProcesses::default();
        let ours = procs.add(&exe());
        let other = procs.add(Path::new(r"C:\xampp\mailpit-previous-1.33.0\mailpit.exe"));
        let outcome = procs.stop(&exe()).unwrap();
        assert_eq!(outcome.ended, vec![ours]);
        assert_eq!(procs.running.borrow().len(), 1);
        assert_eq!(procs.running.borrow()[0].0, other);
    }

    #[test]
    fn start_then_find_then_stop() {
        let procs = FakeProcesses::default();
        let started = procs
            .start_detached(&exe(), &[], Path::new("C:\\"))
            .unwrap();
        assert_eq!(procs.find(&exe()).unwrap().len(), 1);
        assert_eq!(procs.find(&exe()).unwrap()[0].pid, started.pid);
        procs.stop(&exe()).unwrap();
        assert!(procs.find(&exe()).unwrap().is_empty());
    }

    #[test]
    fn the_record_round_trips_and_a_missing_one_is_none() {
        let work = std::env::temp_dir().join(format!("xt-modproc-{:016x}", rand::random::<u64>()));
        assert!(load_record(&work, "mailpit").is_none());
        let started = Started {
            pid: 12,
            creation_time: 34,
            exe: exe(),
        };
        save_record(&work, "mailpit", &started).unwrap();
        assert_eq!(load_record(&work, "mailpit"), Some(started));
        let _ = std::fs::remove_dir_all(&work);
    }

    #[cfg(windows)]
    #[test]
    fn a_dead_pid_is_not_alive() {
        let record = Started {
            pid: u32::MAX - 7,
            creation_time: 1,
            exe: exe(),
        };
        assert!(!record_is_alive(&record));
    }

    #[cfg(windows)]
    #[test]
    fn detached_start_fixture() {
        if std::env::var_os("XAMPP_DETACH_FIXTURE").is_none() {
            return;
        }
        let root = std::env::var_os("SystemRoot").unwrap();
        let ping = Path::new(&root).join("System32").join("PING.EXE");
        let started = LiveProcesses
            .start_detached(
                &ping,
                &["-n".into(), "30".into(), "127.0.0.1".into()],
                &std::env::temp_dir(),
            )
            .unwrap();
        println!("detached-pid={}", started.pid);
    }

    /// The detached child must not inherit the caller's output pipe: a
    /// reader of this process's piped stdout has to reach EOF once it exits.
    #[cfg(windows)]
    #[test]
    fn detached_child_does_not_hold_the_callers_output_pipe() {
        use std::io::Read;
        use std::process::Stdio;
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "module_process::tests::detached_start_fixture",
                "--nocapture",
            ])
            .env("XAMPP_DETACH_FIXTURE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            let _ = tx.send(text);
        });
        let got = rx.recv_timeout(std::time::Duration::from_secs(10));
        let _ = child.wait();
        let text = got.clone().unwrap_or_default();
        let pid: Option<u32> = text
            .lines()
            .find_map(|l| l.strip_prefix("detached-pid="))
            .and_then(|p| p.trim().parse().ok());
        if let Some(pid) = pid {
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/PID", &pid.to_string()])
                .output();
        }
        assert!(pid.is_some(), "fixture printed no PID: {text:?}");
        assert!(
            got.is_ok(),
            "output pipe stayed open after the fixture exited"
        );
    }
}
