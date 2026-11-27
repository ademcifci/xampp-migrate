//! Carrying Mailpit through a full XAMPP upgrade
//! (docs/SERVERS_AND_MAILPIT_PLAN.md §2.11).
//!
//! A new XAMPP has no `mailpit\`, `mailpit_start.bat` or `mailpit_stop.bat`.
//! When the live install's `mailpit\mailpit.json` says this tool set Mailpit
//! up, the program files, `mailpit.json` and the two scripts go into the
//! promotion preview automatically, so they aren't offered as unknown
//! content. The task's action path is the same afterwards because the install
//! path doesn't change.
//!
//! Messages and logs are not carried: `data\` and `logs\` are made empty. They
//! stay in the rollback folder. (Mailpit may be running and holding its
//! database while the preview is built, and the messages are test mail.)
//! Mercury comes back with the new XAMPP and stays turned off through the
//! Turn off record in the work folder.
use std::path::Path;

use super::layout;
use crate::error::{MigrateError, Result};

/// What carrying Mailpit found, for the pre-flight and the review page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CarryNote {
    pub version: String,
    /// Mailpit was set to start with Windows: the new `data\` and `logs\`
    /// must be made writable by Local Service again.
    pub has_task: bool,
}

/// The Mailpit this tool set up in `root`, if any. A missing or damaged
/// `mailpit.json` means it isn't ours (or can't be told), so nothing is
/// carried and the folder is listed as content for review.
pub fn recognised(root: &Path) -> Option<layout::MailpitJson> {
    if !layout::exe(root).is_file() {
        return None;
    }
    layout::load_json(root).ok().flatten()
}

/// Warnings the full upgrade's pre-flight shows when Mailpit is set up.
pub fn preflight_note(root: &Path) -> Option<String> {
    let json = recognised(root)?;
    let mut text = format!(
        "Mailpit {} is set up here. It is carried into the new install automatically (its program, \
         settings and start and stop scripts); its messages stay in the rollback folder. The new XAMPP \
         brings Mercury back in MercuryMail, and Mercury stays turned off.",
        json.version
    );
    if json.task_name.is_some() {
        text.push_str(
            " Start with Windows keeps working: the upgrade gives Local Service access to \
             Mailpit's folders in the new install again automatically.",
        );
    }
    Some(text)
}

/// After the new install is in place: gives Local Service access to the new
/// `mailpit\data` and `mailpit\logs` when Mailpit is ours and starts with
/// Windows. Does nothing otherwise. Safe to repeat. A failure is returned as
/// a sentence for the report, never as an error.
pub fn regrant_after_upgrade(env: &dyn super::env::Env, root: &Path) -> Result<Option<String>> {
    let Some(json) = recognised(root) else {
        return Ok(None);
    };
    if json.task_name.is_none() {
        return Ok(None);
    }
    for sub in [layout::data_dir(root), layout::logs_dir(root)] {
        let done = std::fs::create_dir_all(&sub)
            .map_err(MigrateError::from)
            .and_then(|()| env.grant_local_service(&sub));
        if let Err(e) = done {
            return Ok(Some(format!(
                "Warning: could not give Local Service access to {} ({e}). Mailpit may not start with \
                 Windows until you turn Start with Windows off and on again in Update other components.",
                sub.display()
            )));
        }
    }
    Ok(Some(
        "Mailpit's folders in the new install are open to Local Service again.".to_owned(),
    ))
}

/// Copies Mailpit from `production` into `preview`. Returns what was
/// carried, relative to the install; empty when there's no Mailpit of ours
/// or the preview already has a `mailpit` folder.
pub fn carry_into_preview(production: &Path, preview: &Path) -> Result<Vec<String>> {
    let Some(json) = recognised(production) else {
        return Ok(Vec::new());
    };
    let from = layout::dir(production);
    let to = layout::dir(preview);
    if to.exists() {
        return Ok(Vec::new());
    }
    let mut carried = Vec::new();
    std::fs::create_dir_all(&to)?;
    for entry in std::fs::read_dir(&from)? {
        let entry = entry?;
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.file_type().is_symlink() {
            return Err(MigrateError::GateBlocked(format!(
                "{} is a link, which isn't carried into the new install",
                entry.path().display()
            )));
        }
        if meta.is_file() {
            std::fs::copy(entry.path(), to.join(entry.file_name()))?;
        }
    }
    for sub in ["data", "logs"] {
        std::fs::create_dir_all(to.join(sub))?;
    }
    carried.push(format!("{}/", layout::DIR_NAME));
    for name in &json.root_files {
        if ![layout::START_BAT, layout::STOP_BAT].contains(&name.as_str()) {
            continue;
        }
        let src = production.join(name);
        if src.is_file() {
            std::fs::copy(&src, preview.join(name))?;
            carried.push(name.clone());
        }
    }
    Ok(carried)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mailpit_update::layout::{MailpitJson, Ports};

    fn temp(tag: &str) -> std::path::PathBuf {
        let p =
            std::env::temp_dir().join(format!("xt-mpcarry-{tag}-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn fake_install(root: &Path, task: bool) {
        let dir = layout::dir(root);
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        std::fs::write(layout::exe(root), b"MZ program").unwrap();
        std::fs::write(dir.join("LICENSE"), b"MIT").unwrap();
        std::fs::write(layout::db_path(root), b"messages").unwrap();
        std::fs::write(layout::log_path(root), b"log").unwrap();
        let json = MailpitJson {
            schema: layout::SCHEMA,
            version: "1.34.0".into(),
            sha256: "a".repeat(64),
            exe_sha256: "b".repeat(64),
            args: layout::install_args(root, Ports::default()),
            smtp_port: 25,
            http_port: 8025,
            task_name: task.then(|| "\\XAMPP Toolbox\\Mailpit".to_owned()),
            mercury_turned_off_by_setup: true,
            mercury_was_running: true,
            files: vec![
                "mailpit.exe".into(),
                "LICENSE".into(),
                "mailpit.json".into(),
            ],
            root_files: vec![layout::START_BAT.into(), layout::STOP_BAT.into()],
            installed_at: "now".into(),
        };
        layout::save_json(root, &json).unwrap();
        std::fs::write(
            layout::start_bat_path(root),
            layout::start_bat(root, Ports::default()),
        )
        .unwrap();
        std::fs::write(layout::stop_bat_path(root), layout::stop_bat(root)).unwrap();
    }

    #[test]
    fn mailpit_with_its_json_is_carried_without_messages_and_scripts_stay_identical() {
        let prod = temp("prod");
        let preview = temp("preview");
        fake_install(&prod, false);
        let carried = carry_into_preview(&prod, &preview).unwrap();
        assert_eq!(
            carried,
            vec!["mailpit/", "mailpit_start.bat", "mailpit_stop.bat"]
        );
        assert_eq!(std::fs::read(layout::exe(&preview)).unwrap(), b"MZ program");
        assert!(layout::json_path(&preview).is_file());
        assert!(layout::data_dir(&preview).is_dir() && layout::logs_dir(&preview).is_dir());
        assert!(
            !layout::db_path(&preview).exists(),
            "messages must not be copied"
        );
        assert!(!layout::log_path(&preview).exists());
        assert_eq!(
            std::fs::read(preview.join(layout::START_BAT)).unwrap(),
            std::fs::read(prod.join(layout::START_BAT)).unwrap()
        );
        // Production is untouched.
        assert_eq!(std::fs::read(layout::db_path(&prod)).unwrap(), b"messages");
        let _ = std::fs::remove_dir_all(prod);
        let _ = std::fs::remove_dir_all(preview);
    }

    #[test]
    fn a_mailpit_folder_without_our_json_is_not_recognised_or_carried() {
        let prod = temp("prod2");
        let preview = temp("preview2");
        std::fs::create_dir_all(layout::dir(&prod)).unwrap();
        std::fs::write(layout::exe(&prod), b"MZ").unwrap();
        assert!(recognised(&prod).is_none());
        assert!(carry_into_preview(&prod, &preview).unwrap().is_empty());
        assert!(!layout::dir(&preview).exists());
        // A damaged json isn't ours either.
        std::fs::write(layout::json_path(&prod), b"{").unwrap();
        assert!(recognised(&prod).is_none());
        assert!(preflight_note(&prod).is_none());
        let _ = std::fs::remove_dir_all(prod);
        let _ = std::fs::remove_dir_all(preview);
    }

    #[test]
    fn the_preflight_note_says_mercury_stays_off_and_mentions_the_task_only_when_there_is_one() {
        let prod = temp("prod3");
        fake_install(&prod, false);
        let plain = preflight_note(&prod).unwrap();
        assert!(plain.contains("Mercury stays turned off"));
        assert!(!plain.contains("Start with Windows"));
        fake_install(&prod, true);
        let with_task = preflight_note(&prod).unwrap();
        assert!(with_task.contains("Start with Windows"));
        assert!(with_task.contains("automatically"));
        assert!(!with_task.contains("off and on"));
        let _ = std::fs::remove_dir_all(prod);
    }

    #[test]
    fn regrant_covers_data_and_logs_only_with_a_task_and_our_mailpit() {
        use crate::mailpit_update::env::fake::FakeEnv;
        let root = temp("regrant");
        fake_install(&root, true);
        let env = FakeEnv::new(&root, false, false);
        let note = regrant_after_upgrade(&env, &root).unwrap().unwrap();
        assert!(note.contains("Local Service"));
        let calls = env.calls.borrow().clone();
        assert_eq!(calls.iter().filter(|c| c.starts_with("grant ")).count(), 2);
        assert!(calls.iter().any(|c| c.ends_with("data")));
        assert!(calls.iter().any(|c| c.ends_with("logs")));

        fake_install(&root, false);
        let env = FakeEnv::new(&root, false, false);
        assert!(regrant_after_upgrade(&env, &root).unwrap().is_none());
        assert!(env.calls.borrow().iter().all(|c| !c.starts_with("grant ")));

        let other = temp("regrant-other");
        std::fs::create_dir_all(layout::dir(&other)).unwrap();
        std::fs::write(layout::exe(&other), b"MZ").unwrap();
        let env = FakeEnv::new(&other, false, false);
        assert!(regrant_after_upgrade(&env, &other).unwrap().is_none());
        assert!(env.calls.borrow().is_empty());
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(other);
    }

    #[test]
    fn a_failed_regrant_is_a_warning_not_an_error() {
        use crate::mailpit_update::env::fake::FakeEnv;
        let root = temp("regrant-fail");
        fake_install(&root, true);
        let env = FakeEnv::new(&root, false, false);
        env.fail.borrow_mut().insert("grant");
        let note = regrant_after_upgrade(&env, &root).unwrap().unwrap();
        assert!(note.starts_with("Warning"));
        assert!(note.contains("off and on"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn after_the_carry_the_differences_report_lists_no_mailpit_content() {
        let prod = temp("prod4");
        let preview = temp("preview4");
        for root in [&prod, &preview] {
            for d in ["htdocs", "php", "mysql", "apache"] {
                std::fs::create_dir_all(root.join(d)).unwrap();
            }
        }
        fake_install(&prod, false);
        let before = crate::config_diff::compare(&prod, &preview);
        assert!(
            before
                .content_only_in_current
                .iter()
                .any(|i| i == "mailpit/"),
            "{:?}",
            before.content_only_in_current
        );
        carry_into_preview(&prod, &preview).unwrap();
        let after = crate::config_diff::compare(&prod, &preview);
        let listed = after
            .content_only_in_current
            .iter()
            .chain(after.files_only_in_current.iter())
            .chain(after.files_differing.iter())
            .chain(after.files_differing_for_review.iter())
            .filter(|p| p.to_ascii_lowercase().contains("mailpit"))
            .collect::<Vec<_>>();
        assert!(listed.is_empty(), "{listed:?}");
        let _ = std::fs::remove_dir_all(prod);
        let _ = std::fs::remove_dir_all(preview);
    }
}
