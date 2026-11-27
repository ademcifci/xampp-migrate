//! A short, read-only picture of Mailpit for the current stack, the full
//! upgrade's pre-flight and the mode chooser: the installed version, whether
//! it is running, the Start with Windows task and the ports
//! (docs/SERVERS_AND_MAILPIT_PLAN.md §2.11). Nothing is written.
use serde::Serialize;
use std::path::Path;

use super::env::{Env, LiveEnv};
use super::layout::{self, Ports};
use super::task;

/// What the Start with Windows task is, in words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Not set up.
    None,
    /// Set up and enabled.
    Enabled,
    /// Set up and disabled (Turn off does this).
    Disabled,
    /// A task of that name runs another program.
    NotOurs,
    /// `mailpit.json` records a task, but it isn't registered.
    Missing,
    /// Not read (the check skips the task scheduler, or it couldn't be read).
    Recorded,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub version: String,
    pub ports: Ports,
    /// `None` when the process list couldn't be read.
    pub running: Option<bool>,
    pub task: TaskState,
    /// One plain sentence.
    pub text: String,
}

fn task_words(t: TaskState) -> &'static str {
    match t {
        TaskState::None => "Start with Windows is off.",
        TaskState::Enabled => "Start with Windows is on.",
        TaskState::Disabled => "Start with Windows is set up but turned off.",
        TaskState::NotOurs => "A scheduled task named like Mailpit's runs another program.",
        TaskState::Missing => "Start with Windows was set up but its task is missing.",
        TaskState::Recorded => "Start with Windows is on.",
        TaskState::Unknown => "Start with Windows couldn't be read.",
    }
}

/// Mailpit as `root`'s `mailpit.json` says it is set up by this app, or
/// `None`. `read_task` also asks the task scheduler (a program is run); the
/// current stack doesn't.
pub fn read_with(env: &dyn Env, root: &Path, read_task: bool) -> Option<Summary> {
    let json = super::carry::recognised(root)?;
    let exe = layout::exe(root);
    let running = env.processes().find(&exe).ok().map(|f| !f.is_empty());
    let task = match &json.task_name {
        None => TaskState::None,
        Some(_) if !read_task => TaskState::Recorded,
        Some(name) => match env.tasks().query(name) {
            Ok(Some(info)) if !task::is_ours(&info, root) => TaskState::NotOurs,
            Ok(Some(info)) if info.enabled => TaskState::Enabled,
            Ok(Some(_)) => TaskState::Disabled,
            Ok(None) => TaskState::Missing,
            Err(_) => TaskState::Unknown,
        },
    };
    let state = match running {
        Some(true) => "is running",
        Some(false) => "is stopped",
        None => "is installed",
    };
    let ports = json.ports();
    let text = format!(
        "Mailpit {} {state}. It catches mail sent to port {} and shows it on port {}. {}",
        json.version,
        ports.smtp,
        ports.http,
        task_words(task)
    );
    Some(Summary {
        version: json.version,
        ports,
        running,
        task,
        text,
    })
}

/// [`read_with`] against this machine.
pub fn read(root: &Path, work: &Path, read_task: bool) -> Option<Summary> {
    read_with(&LiveEnv::new(work), root, read_task)
}

/// Mailpit as an extra component, for the mode chooser's card.
pub fn as_extra_component(root: &Path) -> Option<crate::extra_components::ExtraComponent> {
    let json = super::carry::recognised(root)?;
    Some(crate::extra_components::ExtraComponent {
        id: "mailpit",
        name: "Mailpit",
        folder: "mailpit",
        version: Some(json.version),
        status: crate::extra_components::ExtraStatus::Current,
        note: "Catches test mail on this computer.".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mailpit_update::env::fake::FakeEnv;
    use crate::mailpit_update::layout::MailpitJson;

    fn root_with_json(task: Option<&str>) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("xt-mpsum-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(layout::dir(&root)).unwrap();
        std::fs::write(layout::exe(&root), b"MZ").unwrap();
        layout::save_json(
            &root,
            &MailpitJson {
                schema: layout::SCHEMA,
                version: "1.34.0".into(),
                sha256: "a".repeat(64),
                exe_sha256: "b".repeat(64),
                args: layout::install_args(&root, Ports::default()),
                smtp_port: 25,
                http_port: 8025,
                task_name: task.map(str::to_owned),
                mercury_turned_off_by_setup: false,
                mercury_was_running: false,
                files: vec![],
                root_files: vec![],
                installed_at: "now".into(),
            },
        )
        .unwrap();
        root
    }

    #[test]
    fn it_reports_version_running_state_ports_and_the_task() {
        let root = root_with_json(Some(task::TASK_NAME));
        let env = FakeEnv::new(&root, false, false);
        let s = read_with(&env, &root, true).unwrap();
        assert_eq!(s.version, "1.34.0");
        assert_eq!(s.running, Some(false));
        assert_eq!(s.task, TaskState::Missing);
        assert!(s.text.contains("is stopped") && s.text.contains("port 25"));
        env.procs.add(&layout::exe(&root));
        let exe = layout::exe(&root);
        env.tasks.put(
            task::TASK_NAME,
            &exe.display().to_string(),
            &layout::args_line(&layout::install_args(&root, Ports::default())),
        );
        let s = read_with(&env, &root, true).unwrap();
        assert_eq!(s.running, Some(true));
        assert_eq!(s.task, TaskState::Enabled);
        assert!(s.text.contains("is running") && s.text.contains("Start with Windows is on"));
        // The current stack doesn't ask the scheduler.
        assert_eq!(
            read_with(&env, &root, false).unwrap().task,
            TaskState::Recorded
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nothing_is_reported_without_our_json_and_the_extra_component_has_the_version() {
        let root = std::env::temp_dir().join(format!("xt-mpsum2-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(layout::dir(&root)).unwrap();
        let env = FakeEnv::new(&root, false, false);
        assert!(read_with(&env, &root, true).is_none());
        assert!(as_extra_component(&root).is_none());
        let _ = std::fs::remove_dir_all(&root);
        let root = root_with_json(None);
        let c = as_extra_component(&root).unwrap();
        assert_eq!((c.id, c.version.as_deref()), ("mailpit", Some("1.34.0")));
        assert_eq!(
            read_with(&FakeEnv::new(&root, false, false), &root, true)
                .unwrap()
                .task,
            TaskState::None
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
