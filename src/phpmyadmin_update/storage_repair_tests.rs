use super::*;

struct Fake {
    down: bool,
    events: Vec<&'static str>,
    fail: Option<&'static str>,
}
impl Fake {
    fn event(&mut self, name: &'static str) -> Result<()> {
        self.events.push(name);
        if self.fail == Some(name) {
            Err(blocked("injected failure"))
        } else {
            Ok(())
        }
    }
}
impl Runtime for Fake {
    fn binding(&self) -> Result<String> {
        Ok("fixture binding".into())
    }
    fn stopped(&mut self) -> Result<bool> {
        Ok(self.down)
    }
    fn stop(&mut self) -> Result<()> {
        self.event("stop")?;
        self.down = true;
        Ok(())
    }
    fn backup(&mut self, destination: &Path) -> Result<FileInventory> {
        assert!(self.down);
        self.event("backup")?;
        std::fs::create_dir_all(destination.join("data/mysql"))?;
        std::fs::write(
            destination.join("data/mysql/db.MAD"),
            b"original database bytes",
        )?;
        Ok(FileInventory::capture(&destination.join("data"))?)
    }
    fn repair(&mut self, _: &Path) -> Result<()> {
        assert!(self.down);
        self.event("repair")
    }
    fn start(&mut self) -> Result<()> {
        self.event("start")?;
        self.down = false;
        Ok(())
    }
    fn health(&mut self) -> Result<()> {
        self.event("health")
    }
}
fn fixture() -> (PathBuf, Journal, Fake) {
    let work = std::env::temp_dir().join(format!(
        "xampp-storage-repair-{:016x}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&work).unwrap();
    let j = Journal {
        schema_version: 1,
        xampp_root: work.join("install"),
        version: "5.2.3".into(),
        step: Step::Planned,
        backup_dir: work.join("phpmyadmin-storage-backups/0123456789abcdef"),
        inventory: None,
        runtime_binding: "fixture binding".into(),
    };
    (
        work,
        j,
        Fake {
            down: false,
            events: vec![],
            fail: None,
        },
    )
}
#[test]
fn backup_precedes_repair_and_startup_is_verified() {
    let (work, mut j, mut fake) = fixture();
    offline_repair(&work, &mut j, &mut fake).unwrap();
    assert_eq!(fake.events, ["stop", "backup", "repair", "start", "health"]);
    assert!(j.step == Step::Complete);
    assert_eq!(
        std::fs::read(j.backup_dir.join("data/mysql/db.MAD")).unwrap(),
        b"original database bytes"
    );
    assert!(status(&j.xampp_root, &work).unwrap().unwrap().step == Step::Complete);
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn an_existing_repair_can_recover_during_a_legacy_unfinished_full_upgrade() {
    let (work, journal, _) = fixture();
    std::fs::create_dir_all(&journal.xampp_root).unwrap();
    let mut session = crate::cutover_wizard::start_session(work.clone(), work.with_extension("production"), "8.2.12".into(), work.with_extension("old"), false).unwrap();
    session.promote_live_completed = true;
    crate::cutover_wizard::save_session(&mut session).unwrap();
    assert!(pending_for_repair(&journal.xampp_root, &work, &journal.version).is_err());
    crate::component_swap::save_journal(&work.join(JOURNAL), &journal).unwrap();
    assert!(pending_for_repair(&journal.xampp_root, &work, &journal.version).unwrap().is_some());
    assert!(pending_for_repair(&journal.xampp_root, &work, "5.2.4").is_err());
    std::fs::remove_dir_all(work).unwrap();
}
#[test]
fn stop_or_backup_failure_cannot_reach_repair() {
    for failure in ["stop", "backup"] {
        let (work, mut j, mut fake) = fixture();
        fake.fail = Some(failure);
        assert!(offline_repair(&work, &mut j, &mut fake).is_err());
        assert!(!fake.events.contains(&"repair") && !fake.events.contains(&"start"));
        std::fs::remove_dir_all(work).unwrap();
    }
}
#[test]
fn failed_repair_preserves_backup_and_resumes_without_copying_it_again() {
    let (work, mut j, mut fake) = fixture();
    fake.fail = Some("repair");
    assert!(offline_repair(&work, &mut j, &mut fake).is_err());
    assert!(fake.down && j.step == Step::Repairing);
    fake.fail = None;
    fake.events.clear();
    offline_repair(&work, &mut j, &mut fake).unwrap();
    assert_eq!(fake.events, ["repair", "start", "health"]);
    std::fs::remove_dir_all(work).unwrap();
}
#[test]
fn changed_backup_blocks_retry_and_startup_failure_does_not_repeat_repair() {
    let (work, mut j, mut fake) = fixture();
    fake.fail = Some("repair");
    assert!(offline_repair(&work, &mut j, &mut fake).is_err());
    std::fs::write(j.backup_dir.join("data/mysql/db.MAD"), "tampered").unwrap();
    fake.fail = None;
    fake.events.clear();
    assert!(offline_repair(&work, &mut j, &mut fake).is_err());
    assert!(fake.events.is_empty());
    std::fs::remove_dir_all(work).unwrap();
    let (work, mut j, mut fake) = fixture();
    fake.fail = Some("start");
    assert!(offline_repair(&work, &mut j, &mut fake).is_err());
    assert!(j.step == Step::Starting);
    fake.fail = None;
    fake.events.clear();
    offline_repair(&work, &mut j, &mut fake).unwrap();
    assert_eq!(fake.events, ["start", "health"]);
    std::fs::remove_dir_all(work).unwrap();
}
#[test]
fn journal_paths_and_cross_component_operations_fail_closed() {
    let (work, mut j, _) = fixture();
    crate::component_swap::save_journal(&work.join(JOURNAL), &j).unwrap();
    assert!(crate::component_swap::ensure_no_other_update(
        &work,
        crate::component_swap::Component::Php
    )
    .is_err());
    assert!(ensure_no_pending(&work).is_err());
    assert!(crate::component_swap::ensure_no_other_update(
        &work,
        crate::component_swap::Component::StorageRepair
    )
    .is_ok());
    j.backup_dir = work.join("outside");
    crate::component_swap::save_journal(&work.join(JOURNAL), &j).unwrap();
    assert!(status(&j.xampp_root, &work).is_err());
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn changed_runtime_binding_prevents_recovery_before_any_side_effect() {
    let (work, mut journal, mut fake) = fixture();
    journal.runtime_binding = "changed inputs".into();
    assert!(offline_repair(&work, &mut journal, &mut fake).is_err());
    assert!(fake.events.is_empty());
    assert!(!work.join(JOURNAL).exists());
    std::fs::remove_dir_all(work).unwrap();
}

#[test]
fn offline_layout_rejects_external_paths_includes_and_alternate_server_groups() {
    let (work, journal, _) = fixture();
    for file in [
        "mysql/data/mysql/db.MAI",
        "mysql/data/mysql/db.MAD",
        "mysql/bin/aria_chk.exe",
        "mysql/bin/mysqld.exe",
    ] {
        let path = journal.xampp_root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"fixture").unwrap();
    }
    let data = journal
        .xampp_root
        .join("mysql/data")
        .to_string_lossy()
        .replace('\\', "/");
    let ini = format!("[mysqld]\ndatadir=\"{data}\"\n[client]\nport=3319\n");
    assert!(validate_layout(&journal.xampp_root, &ini).is_ok());
    for extra in [
        "!include other.ini\n",
        "[server]\ndatadir=elsewhere\n",
        "[mysqld-10.4]\ndatadir=elsewhere\n",
    ] {
        assert!(validate_layout(&journal.xampp_root, &(ini.clone() + extra)).is_err());
    }
    assert!(validate_layout(&journal.xampp_root, "[mysqld]\ndatadir=C:/different-data\n").is_err());
    std::fs::remove_dir_all(work).unwrap();
}
#[test]
fn authorization_precedes_any_database_or_tool_action() {
    let (work, j, _) = fixture();
    std::fs::create_dir_all(&j.xampp_root).unwrap();
    let result = repair(Options {
        root: &j.xampp_root,
        work: &work.join("work"),
        version: "5.2.3",
        typed_path: "different",
        approved: true,
        allow_offline_repair: true,
        password: "never-log-me",
    });
    assert!(result.err().unwrap().to_string().contains("typed folder"));
    assert!(!work.join("work").join(JOURNAL).exists());
    std::fs::remove_dir_all(work).unwrap();
}
