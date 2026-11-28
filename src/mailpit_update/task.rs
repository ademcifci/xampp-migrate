//! "Start with Windows": a scheduled task that runs Mailpit at startup as
//! Local Service (docs/SERVERS_AND_MAILPIT_PLAN.md §2.7).
//!
//! A task rather than a Windows service because Mailpit has no service mode;
//! a service would need a wrapper program of our own, and an unsigned program
//! that registers itself as a service is the kind of behaviour antivirus
//! flags. The task runs `mailpit.exe` itself with the same arguments as
//! everywhere else.
//!
//! Everything goes through [`TaskScheduler`], so tests use [`fake::FakeTasks`]
//! and never register a real task. The real one runs `schtasks.exe` by its
//! full System32 path.
use serde::Serialize;
use std::path::Path;

use super::layout::{self, Ports};
use crate::error::{MigrateError, Result};

/// The task's full name.
pub const TASK_NAME: &str = r"\XAMPP Toolbox\Mailpit";
const DESCRIPTION: &str = "Started by XAMPP Toolbox. Runs Mailpit for test mail on 127.0.0.1.";
/// `NT AUTHORITY\LOCAL SERVICE`.
pub const LOCAL_SERVICE_SID: &str = "S-1-5-19";

/// What the task scheduler says about a task.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TaskInfo {
    pub name: String,
    /// The program the task runs.
    pub command: String,
    pub arguments: String,
    pub enabled: bool,
    /// The last result as the scheduler states it (`0` is success).
    pub last_result: Option<String>,
}

pub trait TaskScheduler {
    /// The task, or `None` when there is no task of that name.
    fn query(&self, name: &str) -> Result<Option<TaskInfo>>;
    /// Creates or replaces the task from `xml` (administrator rights).
    fn register(&self, name: &str, xml: &str, replace: bool) -> Result<()>;
    fn delete(&self, name: &str) -> Result<()>;
    /// Starts the task now.
    fn run(&self, name: &str) -> Result<()>;
    /// Ends the task's running program.
    fn end(&self, name: &str) -> Result<()>;
    /// Enables or disables the task without removing it (administrator
    /// rights). Turn off uses it.
    fn set_enabled(&self, name: &str, enabled: bool) -> Result<()>;
}

/// `&`, `<`, `>`, `"` and `'` as XML text.
pub fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// The task's definition for this install: runs at startup as Local Service,
/// one instance at a time, no time limit, restarted after a failure, on any
/// power source, visible in Task Scheduler.
pub fn task_xml(root: &Path, ports: Ports) -> String {
    let exe = layout::exe(root);
    let arguments = layout::args_line(&layout::install_args(root, ports));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>XAMPP Toolbox</Author>
    <Description>{description}</Description>
  </RegistrationInfo>
  <Triggers>
    <BootTrigger>
      <Enabled>true</Enabled>
    </BootTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{sid}</UserId>
      <LogonType>ServiceAccount</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>3</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
      <Arguments>{arguments}</Arguments>
      <WorkingDirectory>{cwd}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"#,
        description = xml_escape(DESCRIPTION),
        sid = LOCAL_SERVICE_SID,
        command = xml_escape(&exe.display().to_string()),
        arguments = xml_escape(&arguments),
        cwd = xml_escape(&layout::dir(root).display().to_string()),
    )
}

/// The text of the first `<tag>…</tag>` in `xml`, unescaped.
fn tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&format!("</{tag}>"))? + start;
    Some(xml_unescape(xml[start..end].trim()))
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The program, arguments and enabled state in the XML `schtasks /Query /XML`
/// prints. The task-level `<Enabled>` is the one inside `<Settings>`.
pub fn parse_task_xml(name: &str, xml: &str, last_result: Option<String>) -> Result<TaskInfo> {
    let exec_start = xml.find("<Exec>").ok_or_else(|| {
        MigrateError::Other(format!("the task {name} has no program to run (no <Exec>)"))
    })?;
    let exec = &xml[exec_start..];
    let command = tag_text(exec, "Command").ok_or_else(|| {
        MigrateError::Other(format!("the task {name} doesn't say which program it runs"))
    })?;
    let settings = xml
        .find("<Settings>")
        .map(|s| &xml[s..])
        .and_then(|s| s.find("</Settings>").map(|e| &s[..e]))
        .unwrap_or("");
    let enabled = tag_text(settings, "Enabled").is_none_or(|v| !v.eq_ignore_ascii_case("false"));
    Ok(TaskInfo {
        name: name.to_owned(),
        command,
        arguments: tag_text(exec, "Arguments").unwrap_or_default(),
        enabled,
        last_result,
    })
}

/// Whether the task runs this install's `mailpit.exe`.
pub fn is_ours(info: &TaskInfo, root: &Path) -> bool {
    let command = info.command.trim().trim_matches('"');
    crate::module_process::identity_key(Path::new(command))
        == crate::module_process::identity_key(&layout::exe(root))
}

/// Removes the task only when it runs this install's `mailpit.exe`. A task
/// with that name that runs something else is refused and left alone.
/// Returns whether a task was removed.
pub fn delete_if_ours(sched: &dyn TaskScheduler, name: &str, root: &Path) -> Result<bool> {
    match delete_owned(sched, name, root)? {
        DeleteOutcome::Removed => Ok(true),
        DeleteOutcome::Absent => Ok(false),
        DeleteOutcome::Foreign(message) => Err(MigrateError::GateBlocked(message)),
    }
}

pub(crate) enum DeleteOutcome {
    Removed,
    Absent,
    Foreign(String),
}

pub(crate) fn delete_owned(
    sched: &dyn TaskScheduler,
    name: &str,
    root: &Path,
) -> Result<DeleteOutcome> {
    let Some(info) = sched.query(name)? else {
        return Ok(DeleteOutcome::Absent);
    };
    if !is_ours(&info, root) {
        return Ok(DeleteOutcome::Foreign(format!(
            "the scheduled task {name} runs {}, not this install's Mailpit, so it was left alone. \
             Remove or rename it in Task Scheduler if it isn't needed",
            info.command
        )));
    }
    sched.delete(name)?;
    Ok(DeleteOutcome::Removed)
}

/// Registers the task for this install. Refuses to replace a task of that
/// name that runs something else.
pub fn register_for(
    sched: &dyn TaskScheduler,
    name: &str,
    root: &Path,
    ports: Ports,
) -> Result<()> {
    let existing = sched.query(name)?;
    if let Some(existing) = &existing {
        if !is_ours(existing, root) {
            return Err(MigrateError::GateBlocked(format!(
                "a scheduled task named {name} already exists and runs {}, not this install's Mailpit, so it \
                 was left alone. Remove or rename it in Task Scheduler first",
                existing.command
            )));
        }
    }
    sched.register(name, &task_xml(root, ports), existing.is_some())
}

/// The real scheduler: `schtasks.exe` from the system folder, with a time
/// limit on every call.
pub struct Schtasks {
    /// Where the XML for a registration is written first (a private folder).
    pub scratch: std::path::PathBuf,
}

impl Schtasks {
    fn exec(&self, args: &[&str]) -> Result<std::process::Output> {
        crate::platform::output_with_timeout(
            crate::platform::command("schtasks.exe").args(args),
            crate::platform::SHORT_TIMEOUT,
        )
        .map_err(|e| MigrateError::Other(format!("couldn't run schtasks.exe ({e})")))
    }

    fn failure(what: &str, out: &std::process::Output) -> MigrateError {
        let text = format!(
            "{} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        MigrateError::GateBlocked(format!(
            "Task Scheduler wouldn't {what}: {}",
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        ))
    }
}

/// The task names in `schtasks /Query /FO CSV /NH`, which has the task name
/// in the first column whatever the language.
fn csv_task_names(text: &str) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let mut chars = line.trim().chars().peekable();
        if chars.next() != Some('"') {
            return Err(MigrateError::Other(
                "could not parse the scheduled task list".into(),
            ));
        }
        let mut name = String::new();
        loop {
            match chars.next() {
                Some('"') if chars.peek() == Some(&'"') => {
                    chars.next();
                    name.push('"');
                }
                Some('"') => break,
                Some(c) => name.push(c),
                None => {
                    return Err(MigrateError::Other(
                        "could not parse the scheduled task list".into(),
                    ))
                }
            }
        }
        if !name.starts_with('\\') || chars.next() != Some(',') || chars.next() != Some('"') {
            return Err(MigrateError::Other(
                "could not parse the scheduled task list".into(),
            ));
        }
        names.push(name);
    }
    Ok(names)
}

/// The "Last Result" column (7th) of `/Query /FO CSV /NH /V` for one task.
fn csv_last_result(text: &str) -> Option<String> {
    let line = text.lines().find(|l| l.trim().starts_with('"'))?;
    let fields: Vec<&str> = line.trim().trim_matches('"').split("\",\"").collect();
    fields.get(6).map(|s| s.trim().to_owned())
}

impl TaskScheduler for Schtasks {
    fn query(&self, name: &str) -> Result<Option<TaskInfo>> {
        // List and look: a failed lookup (access denied) can't be mistaken
        // for "no such task" this way, whatever the Windows language.
        let list = self.exec(&["/Query", "/FO", "CSV", "/NH"])?;
        if !list.status.success() {
            return Err(Self::failure("list the scheduled tasks", &list));
        }
        let want = name.to_lowercase();
        if !csv_task_names(&String::from_utf8_lossy(&list.stdout))?
            .iter()
            .any(|n| n.to_lowercase() == want)
        {
            return Ok(None);
        }
        let xml = self.exec(&["/Query", "/TN", name, "/XML"])?;
        if !xml.status.success() {
            return Err(Self::failure("show the task", &xml));
        }
        let last = self
            .exec(&["/Query", "/TN", name, "/FO", "CSV", "/NH", "/V"])
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| csv_last_result(&String::from_utf8_lossy(&o.stdout)));
        parse_task_xml(name, &String::from_utf8_lossy(&xml.stdout), last).map(Some)
    }

    fn register(&self, name: &str, xml: &str, replace: bool) -> Result<()> {
        // `schtasks /XML` reads a file; UTF-16 with a byte order mark, as the
        // XML declares.
        let mut bytes: Vec<u8> = vec![0xFF, 0xFE];
        for unit in xml.replace('\n', "\r\n").encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let file = self.scratch.join("mailpit-task.xml");
        crate::safety_io::atomic_write_private(&file, &bytes)?;
        let file_name = file.display().to_string();
        let mut args = vec!["/Create", "/TN", name, "/XML", &file_name];
        if replace {
            args.push("/F");
        }
        let result = self.exec(&args);
        let _ = std::fs::remove_file(&file);
        let out = result?;
        if !out.status.success() {
            return Err(Self::failure("register the task", &out));
        }
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<()> {
        let out = self.exec(&["/Delete", "/TN", name, "/F"])?;
        if !out.status.success() {
            return Err(Self::failure("delete the task", &out));
        }
        Ok(())
    }

    fn run(&self, name: &str) -> Result<()> {
        let out = self.exec(&["/Run", "/TN", name])?;
        if !out.status.success() {
            return Err(Self::failure("start the task", &out));
        }
        Ok(())
    }

    fn end(&self, name: &str) -> Result<()> {
        let out = self.exec(&["/End", "/TN", name])?;
        if !out.status.success() {
            return Err(Self::failure("end the task", &out));
        }
        Ok(())
    }

    fn set_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        let flag = if enabled { "/ENABLE" } else { "/DISABLE" };
        let out = self.exec(&["/Change", "/TN", name, flag])?;
        if !out.status.success() {
            return Err(Self::failure(
                if enabled {
                    "enable the task"
                } else {
                    "disable the task"
                },
                &out,
            ));
        }
        Ok(())
    }
}

/// An in-memory task list for tests.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    #[derive(Default)]
    pub struct FakeTasks {
        pub tasks: RefCell<BTreeMap<String, TaskInfo>>,
        pub calls: RefCell<Vec<String>>,
        pub fail_register: Cell<bool>,
        pub fail_delete: Cell<bool>,
        pub last_xml: RefCell<Option<String>>,
        /// Called when the task is run (the fake machine starts Mailpit).
        pub on_run: RefCell<Option<Box<dyn Fn()>>>,
    }

    impl FakeTasks {
        pub fn put(&self, name: &str, command: &str, arguments: &str) {
            self.tasks.borrow_mut().insert(
                name.to_owned(),
                TaskInfo {
                    name: name.to_owned(),
                    command: command.to_owned(),
                    arguments: arguments.to_owned(),
                    enabled: true,
                    last_result: Some("0".into()),
                },
            );
        }
    }

    impl TaskScheduler for FakeTasks {
        fn query(&self, name: &str) -> Result<Option<TaskInfo>> {
            Ok(self.tasks.borrow().get(name).cloned())
        }

        fn register(&self, name: &str, xml: &str, replace: bool) -> Result<()> {
            self.calls.borrow_mut().push(format!("register {name}"));
            if !replace && self.tasks.borrow().contains_key(name) {
                return Err(MigrateError::GateBlocked("task already exists".into()));
            }
            if self.fail_register.get() {
                return Err(MigrateError::GateBlocked(
                    "Task Scheduler wouldn't register the task: access is denied".into(),
                ));
            }
            *self.last_xml.borrow_mut() = Some(xml.to_owned());
            let info = parse_task_xml(name, xml, Some("0".into()))?;
            self.tasks.borrow_mut().insert(name.to_owned(), info);
            Ok(())
        }

        fn delete(&self, name: &str) -> Result<()> {
            self.calls.borrow_mut().push(format!("delete {name}"));
            if self.fail_delete.get() {
                return Err(MigrateError::GateBlocked("it wouldn't delete".into()));
            }
            self.tasks.borrow_mut().remove(name);
            Ok(())
        }

        fn run(&self, name: &str) -> Result<()> {
            self.calls.borrow_mut().push(format!("run {name}"));
            if let Some(hook) = self.on_run.borrow().as_ref() {
                hook();
            }
            Ok(())
        }

        fn end(&self, name: &str) -> Result<()> {
            self.calls.borrow_mut().push(format!("end {name}"));
            Ok(())
        }

        fn set_enabled(&self, name: &str, enabled: bool) -> Result<()> {
            self.calls.borrow_mut().push(format!(
                "{} {name}",
                if enabled { "enable" } else { "disable" }
            ));
            match self.tasks.borrow_mut().get_mut(name) {
                Some(t) => {
                    t.enabled = enabled;
                    Ok(())
                }
                None => Err(MigrateError::GateBlocked("no such task".into())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeTasks;
    use super::*;
    use std::path::PathBuf;

    fn root() -> PathBuf {
        PathBuf::from(r"D:\My XAMPP & Co\xampp")
    }

    #[test]
    fn the_xml_has_the_principal_trigger_settings_and_action() {
        let xml = task_xml(&root(), Ports::default());
        for needle in [
            "<UserId>S-1-5-19</UserId>",
            "<LogonType>ServiceAccount</LogonType>",
            "<RunLevel>LeastPrivilege</RunLevel>",
            "<BootTrigger>",
            "<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>",
            "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>",
            "<Interval>PT1M</Interval>",
            "<Count>3</Count>",
            "<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>",
            "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>",
            "<Hidden>false</Hidden>",
            "Started by XAMPP Toolbox. Runs Mailpit for test mail on 127.0.0.1.",
            "--disable-version-check --max 500",
            "<WorkingDirectory>D:\\My XAMPP &amp; Co\\xampp\\mailpit</WorkingDirectory>",
        ] {
            assert!(xml.contains(needle), "missing {needle}\n{xml}");
        }
        assert!(
            xml.contains("<Command>D:\\My XAMPP &amp; Co\\xampp\\mailpit\\mailpit.exe</Command>")
        );
    }

    #[test]
    fn paths_with_spaces_and_ampersands_are_quoted_and_escaped() {
        let xml = task_xml(&root(), Ports::default());
        // The arguments hold the quoted database path, with the ampersand
        // and the quotes escaped for XML.
        assert!(
            xml.contains(
                "--database &quot;D:\\My XAMPP &amp; Co\\xampp\\mailpit\\data\\mailpit.db&quot;"
            ),
            "{xml}"
        );
        // And it still reads back as the same program and arguments.
        let info = parse_task_xml(TASK_NAME, &xml, None).unwrap();
        assert_eq!(info.command, layout::exe(&root()).display().to_string());
        assert_eq!(
            info.arguments,
            layout::args_line(&layout::install_args(&root(), Ports::default()))
        );
        assert!(info.enabled);
        assert!(is_ours(&info, &root()));
    }

    #[test]
    fn xml_escape_covers_the_five_characters() {
        assert_eq!(
            xml_escape("a&b<c>d\"e'f"),
            "a&amp;b&lt;c&gt;d&quot;e&apos;f"
        );
    }

    #[test]
    fn a_disabled_task_is_read_as_disabled() {
        let xml = task_xml(&root(), Ports::default()).replace(
            "<Enabled>true</Enabled>\n    <Hidden>",
            "<Enabled>false</Enabled>\n    <Hidden>",
        );
        assert!(!parse_task_xml(TASK_NAME, &xml, None).unwrap().enabled);
    }

    #[test]
    fn a_task_for_another_install_is_not_ours() {
        let info = parse_task_xml(
            TASK_NAME,
            &task_xml(Path::new(r"D:\other\xampp"), Ports::default()),
            None,
        )
        .unwrap();
        assert!(!is_ours(&info, &root()));
    }

    #[test]
    fn deleting_a_task_that_isnt_ours_is_refused_and_leaves_it() {
        let sched = FakeTasks::default();
        sched.put(TASK_NAME, r"C:\Windows\System32\calc.exe", "");
        let err = delete_if_ours(&sched, TASK_NAME, &root())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("left alone") && err.contains("calc.exe"),
            "{err}"
        );
        assert!(sched.tasks.borrow().contains_key(TASK_NAME));
        assert!(!sched.calls.borrow().iter().any(|c| c.starts_with("delete")));
    }

    #[test]
    fn deleting_our_task_removes_it_and_a_missing_one_is_fine() {
        let sched = FakeTasks::default();
        assert!(!delete_if_ours(&sched, TASK_NAME, &root()).unwrap());
        register_for(&sched, TASK_NAME, &root(), Ports::default()).unwrap();
        assert!(delete_if_ours(&sched, TASK_NAME, &root()).unwrap());
        assert!(sched.tasks.borrow().is_empty());
    }

    #[test]
    fn registering_never_replaces_another_programs_task() {
        let sched = FakeTasks::default();
        sched.put(TASK_NAME, r"C:\tools\other.exe", "");
        let err = register_for(&sched, TASK_NAME, &root(), Ports::default())
            .unwrap_err()
            .to_string();
        assert!(err.contains("other.exe"), "{err}");
        assert!(!sched
            .calls
            .borrow()
            .iter()
            .any(|c| c.starts_with("register")));
    }

    #[test]
    fn the_scheduler_listing_is_read_by_column() {
        let list = "\"\\XAMPP Toolbox\\Mailpit\",\"N/A\",\"Ready\"\r\n\
                    \"\\Microsoft\\Windows\\Time Synchronization\\SynchronizeTime\",\"N/A\",\"Ready\"\r\n";
        assert_eq!(
            csv_task_names(list).unwrap(),
            vec![
                "\\XAMPP Toolbox\\Mailpit",
                "\\Microsoft\\Windows\\Time Synchronization\\SynchronizeTime"
            ]
        );
        let verbose = "\"PC\",\"\\XAMPP Toolbox\\Mailpit\",\"N/A\",\"Ready\",\"Service\",\"1/1/2026 1:00:00 AM\",\"267009\",\"x\"\r\n";
        assert_eq!(csv_last_result(verbose).as_deref(), Some("267009"));
    }

    #[test]
    fn malformed_task_listing_fails_closed() {
        assert!(csv_task_names("not csv").is_err());
        assert!(csv_task_names("\"PC\",\"N/A\",\"Ready\"").is_err());
        assert!(csv_task_names("\"\\XAMPP Toolbox\\Mailpit").is_err());
    }

    #[test]
    fn a_task_without_a_program_is_an_error() {
        assert!(parse_task_xml("t", "<Task></Task>", None).is_err());
    }
}
