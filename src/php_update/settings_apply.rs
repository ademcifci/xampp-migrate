//! Journalled edits to the active PHP configuration, with Apache health rollback.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::settings::{PreparedSettings, SettingChange, SettingsChanges};
use super::test_instance::ApacheControl;
use crate::error::{MigrateError, Result};
use crate::health::HttpProbe;
use crate::production_backup::ProductionBackup;

pub const JOURNAL_FILE: &str = "php-settings-journal.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsStep {
    Started,
    Saved,
    Written,
    ApacheRestarted,
    Verified,
    RolledBack,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Journal {
    pub xampp_root: PathBuf,
    pub work_root: PathBuf,
    pub step: SettingsStep,
    pub backup_dir: Option<PathBuf>,
    pub changes: Vec<SettingChange>,
    pub warnings: Vec<String>,
    pub health: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub dll_files: Vec<String>,
    pub restart_required: bool,
    pub baseline: Vec<HttpProbe>,
}

impl Journal {
    pub fn is_open(&self) -> bool {
        !matches!(self.step, SettingsStep::Verified | SettingsStep::RolledBack)
    }

    fn save(&self) -> Result<()> {
        crate::safety_io::atomic_write(
            &self.work_root.join(JOURNAL_FILE),
            &serde_json::to_vec_pretty(self)?,
        )?;
        Ok(())
    }

    fn report(&self) -> SettingsReport {
        SettingsReport {
            outcome: if self.step == SettingsStep::Verified {
                "verified"
            } else {
                "rolled_back"
            }
            .into(),
            changes: self.changes.clone(),
            warnings: self.warnings.clone(),
            backup_dir: self
                .backup_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            health: self.health.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SettingsReport {
    pub outcome: String,
    pub changes: Vec<SettingChange>,
    pub warnings: Vec<String>,
    pub backup_dir: String,
    pub health: String,
}

fn blocked(message: impl Into<String>) -> MigrateError {
    MigrateError::GateBlocked(message.into())
}

pub fn load_journal(work: &Path) -> Result<Option<Journal>> {
    let path = work.join(JOURNAL_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| {
            blocked(format!(
                "{} is damaged: {e}; recovery is required",
                path.display()
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(MigrateError::io_at(&path, &e)),
    }
}

fn same(a: &Path, b: &Path) -> Result<bool> {
    Ok(crate::safety_io::normalized(a)? == crate::safety_io::normalized(b)?)
}

fn xdebug_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("php_xdebug")
        && lower.ends_with(".dll")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn paths(journal: &Journal) -> Result<Vec<PathBuf>> {
    let php = journal.xampp_root.join("php");
    let mut files = vec![php.join("php.ini")];
    for name in &journal.dll_files {
        if !xdebug_name(name) {
            return Err(blocked("unsafe Xdebug file in PHP settings journal"));
        }
        files.push(php.join("ext").join(name));
    }
    for file in &files {
        if !crate::safety_io::path_is_strictly_nested(file, &php)? {
            return Err(blocked(
                "PHP settings target reaches outside this PHP folder",
            ));
        }
    }
    Ok(files)
}

fn check_journal(journal: &Journal, root: &Path, work: &Path) -> Result<()> {
    if !same(&journal.xampp_root, root)? || !same(&journal.work_root, work)? {
        return Err(blocked(
            "PHP settings journal belongs to different folders; nothing was changed",
        ));
    }
    crate::safety_io::separate(root, work)?;
    paths(journal)?;
    if let Some(dir) = &journal.backup_dir {
        if !crate::safety_io::path_is_strictly_nested(dir, &work.join("production-snapshots"))? {
            return Err(blocked(
                "PHP settings recovery snapshot is outside the work folder",
            ));
        }
    }
    Ok(())
}

fn require_live(root: &Path) -> Result<()> {
    if super::test_instance::is_test_instance(root) {
        return Err(blocked(
            "PHP settings cannot be applied to a marked test instance",
        ));
    }
    if !crate::safety_io::path_is_strictly_nested(&root.join("php"), root)? {
        return Err(blocked("PHP folder reaches outside this install"));
    }
    Ok(())
}

fn require_no_php_switch(work: &Path) -> Result<()> {
    if super::switch::load_journal(work)?.is_some_and(|j| j.is_open()) {
        return Err(blocked(
            "finish or recover the PHP update before changing PHP settings",
        ));
    }
    Ok(())
}

trait Checks {
    fn verify(&self, root: &Path, expected: &[String]) -> Result<()>;
    fn snapshot(&self) -> Vec<HttpProbe>;
}

struct LiveChecks {
    targets: Vec<crate::health::HttpProbeTarget>,
}

impl Checks for LiveChecks {
    fn verify(&self, root: &Path, expected: &[String]) -> Result<()> {
        let php = root.join("php");
        let ini = php.join("php.ini");
        let mut command = crate::platform::command(php.join("php.exe"));
        command
            .arg("-c")
            .arg(&ini)
            .args([
                "-d",
                "display_startup_errors=1",
                "-d",
                "display_errors=1",
                "-d",
                "log_errors=0",
                "-m",
            ])
            .current_dir(&php)
            .env_remove("PHP_INI_SCAN_DIR")
            .env_remove("PHPRC");
        let output =
            crate::platform::output_with_timeout(&mut command, crate::platform::PROBE_TIMEOUT)
                .map_err(|e| blocked(format!("PHP startup check failed: {e}")))?;
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let lower = text.to_ascii_lowercase();
        if !output.status.success()
            || ["warning", "fatal", "unable to load", "parse error"]
                .iter()
                .any(|s| lower.contains(s))
        {
            return Err(blocked(format!(
                "PHP cannot load the changed php.ini: {text}"
            )));
        }
        let modules: Vec<_> = text
            .lines()
            .map(|s| s.trim().to_ascii_lowercase())
            .collect();
        for name in expected {
            let name = match name.as_str() {
                "opcache" => "zend opcache",
                other => other,
            };
            if !modules.iter().any(|m| m.eq_ignore_ascii_case(name)) {
                return Err(blocked(format!(
                    "PHP did not load the expected module {name}"
                )));
            }
        }
        Ok(())
    }

    fn snapshot(&self) -> Vec<HttpProbe> {
        crate::health::probe_http(&self.targets)
    }
}

struct Transaction {
    journal: Journal,
    source_hash: String,
    prepared: PreparedSettings,
    install_dll: Option<(PathBuf, String)>,
    remove_xdebug: bool,
}

fn restore(journal: &mut Journal, control: &dyn ApacheControl, checks: &dyn Checks) -> Result<()> {
    if journal.restart_required {
        control.stop()?;
    }
    if let Some(dir) = &journal.backup_dir {
        let allowed = paths(journal)?;
        let snapshot: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("manifest.json"))?)?;
        let originals: Vec<PathBuf> = snapshot
            .get("files")
            .and_then(|v| v.as_array())
            .ok_or_else(|| blocked("PHP settings snapshot has no files"))?
            .iter()
            .filter_map(|v| {
                v.get("original")
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from)
            })
            .collect();
        if originals.len() != allowed.len()
            || allowed.iter().any(|p| {
                originals
                    .iter()
                    .filter(|a| same(a, p).unwrap_or(false))
                    .count()
                    != 1
            })
        {
            return Err(blocked(
                "PHP settings snapshot is incomplete; recovery remains pending",
            ));
        }
        ProductionBackup::load(dir, &allowed)?.restore_changed_files()?;
    } else if journal.step != SettingsStep::Started {
        return Err(blocked(
            "PHP settings snapshot is missing; recovery remains pending",
        ));
    }
    if journal.restart_required {
        checks.verify(&journal.xampp_root, &[])?;
        control.config_test()?;
        control.start()?;
        let problems = super::switch::http_regressions(&journal.baseline, &checks.snapshot());
        if !problems.is_empty() {
            return Err(blocked(format!(
                "saved settings were restored but site checks still fail: {}",
                problems.join("; ")
            )));
        }
    }
    journal.step = SettingsStep::RolledBack;
    journal.health = if journal.restart_required {
        "Previous settings restored; Apache restarted and health checked"
    } else {
        "Previous settings restored; Apache was not restarted"
    }
    .into();
    journal.save()
}

fn execute(
    transaction: &mut Transaction,
    control: &dyn ApacheControl,
    checks: &dyn Checks,
) -> Result<SettingsReport> {
    let journal = &mut transaction.journal;
    control.config_test()?;
    if !control.running()? {
        return Err(blocked(
            "Start Apache before applying PHP settings; nothing was changed",
        ));
    }
    journal.baseline = checks.snapshot();
    if crate::hash::sha256_file(&journal.xampp_root.join("php/php.ini"))? != transaction.source_hash
    {
        return Err(blocked("php.ini changed during the health baseline; reload before applying. Nothing was changed"));
    }
    if crate::health::passing_probe_count(&journal.baseline) == 0 {
        journal.warnings.push("No working website was available for comparison; only PHP and Apache startup were checked".into());
    }
    crate::jobs::check_cancelled()?;
    journal.save()?;
    let files = paths(journal)?;
    let references: Vec<&Path> = files.iter().map(|p| p.as_path()).collect();
    let backup = ProductionBackup::take(&journal.work_root, "php-settings", &references)?;
    journal.backup_dir = Some(backup.directory().to_owned());
    journal.step = SettingsStep::Saved;
    journal.save()?;
    let result = crate::jobs::uncancellable_guarded(|| {
        let check_bytes = if let Some((dll, hash)) = &transaction.install_dll {
            if crate::hash::sha256_file(dll)? != *hash {
                return Err(blocked("cached Xdebug changed before validation"));
            }
            let (text, encoding) = crate::error::TextEncoding::decode(&transaction.prepared.bytes);
            let mut replaced = 0;
            let checked: String = text
                .split_inclusive('\n')
                .map(|line| {
                    if line.trim().trim_start_matches('\u{feff}') == "zend_extension=xdebug" {
                        replaced += 1;
                        line.replacen(
                            "zend_extension=xdebug",
                            &format!("zend_extension=\"{}\"", dll.display()),
                            1,
                        )
                    } else {
                        line.into()
                    }
                })
                .collect();
            if replaced != 1 {
                return Err(blocked(
                    "Xdebug configuration must contain one canonical Zend extension",
                ));
            }
            encoding.encode(&checked)?
        } else {
            transaction.prepared.bytes.clone()
        };
        crate::safety_io::atomic_write(&journal.xampp_root.join("php/php.ini"), &check_bytes)?;
        journal.step = SettingsStep::Written;
        journal.save()?;
        checks.verify(&journal.xampp_root, &transaction.prepared.expected_modules)?;
        control.config_test()?;
        journal.restart_required = true;
        journal.save()?;
        control.stop()?;
        if let Some((dll, hash)) = &transaction.install_dll {
            let bytes = std::fs::read(dll)?;
            if crate::hash::sha256_bytes(&bytes) != *hash {
                return Err(blocked("cached Xdebug changed before installation"));
            }
            crate::safety_io::atomic_write(
                &journal.xampp_root.join("php/ext/php_xdebug.dll"),
                &bytes,
            )?;
        }
        if transaction.remove_xdebug {
            let removed = journal
                .work_root
                .join("xdebug/removed")
                .join(format!("{:032x}", rand::random::<u128>()));
            std::fs::create_dir_all(&removed)?;
            for name in &journal.dll_files {
                let source = journal.xampp_root.join("php/ext").join(name);
                if !source.is_file() {
                    continue;
                }
                let bytes = std::fs::read(&source)?;
                crate::safety_io::atomic_write(&removed.join(name), &bytes)?;
                if crate::hash::sha256_file(&removed.join(name))?
                    != crate::hash::sha256_bytes(&bytes)
                {
                    return Err(blocked("removed Xdebug copy failed verification"));
                }
                std::fs::remove_file(source)?;
            }
        }
        if check_bytes != transaction.prepared.bytes {
            crate::safety_io::atomic_write(
                &journal.xampp_root.join("php/php.ini"),
                &transaction.prepared.bytes,
            )?;
        }
        if transaction.install_dll.is_some() || transaction.remove_xdebug {
            checks.verify(&journal.xampp_root, &transaction.prepared.expected_modules)?;
            control.config_test()?;
        }
        control.start()?;
        journal.step = SettingsStep::ApacheRestarted;
        journal.save()?;
        let problems = super::switch::http_regressions(&journal.baseline, &checks.snapshot());
        if !problems.is_empty() {
            return Err(blocked(format!(
                "site health regressed: {}",
                problems.join("; ")
            )));
        }
        journal.step = SettingsStep::Verified;
        journal.health = "Apache restarted; previously working website checks passed".into();
        journal.save()?;
        Ok(())
    });
    match result {
        Ok(()) => Ok(journal.report()),
        Err(error) => {
            journal.warnings.push(error.to_string());
            crate::jobs::uncancellable_guarded(|| restore(journal, control, checks))
                .map_err(|e| blocked(format!("{error}; recovery remains pending: {e}")))?;
            Ok(journal.report())
        }
    }
}

pub fn apply(
    root: &Path,
    work: &Path,
    typed_root: &str,
    expected_hash: &str,
    changes: &SettingsChanges,
    allow_production_writes: bool,
) -> Result<SettingsReport> {
    crate::component_swap::confirm_typed_root(typed_root, root)?;
    require_live(root)?;
    crate::safety_io::separate(root, work)?;
    let _guards = super::extension_repair::guard_live_php(root, work, &root.join("php"))?;
    require_no_php_switch(work)?;
    crate::install_registry::claim(root, work, crate::install_registry::Scope::Upgrade)?;
    let control =
        super::switch::apache_control_for(root, allow_production_writes, "Changing PHP settings")?;
    let mut prepared = super::settings::prepare(root, changes, expected_hash)?;
    let mut dll_files = Vec::new();
    let mut install_dll = None;
    let remove_xdebug = match changes.xdebug.as_deref() {
        None => false,
        Some("install") => {
            let dll = super::xdebug::prepare_matching(work, &root.join("php"))?;
            let hash = crate::hash::sha256_file(&dll)?;
            install_dll = Some((dll, hash));
            dll_files.push("php_xdebug.dll".into());
            prepared.bytes = super::settings::with_xdebug(&prepared.bytes, true)?;
            prepared.expected_modules.push("xdebug".into());
            prepared.warnings.push("Xdebug slows requests and can connect to a debugger on port 9003; use it only for local development".into());
            false
        }
        Some("remove") => {
            for entry in std::fs::read_dir(root.join("php/ext"))? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if xdebug_name(&name) && entry.file_type()?.is_file() {
                    dll_files.push(name);
                }
            }
            prepared.bytes = super::settings::with_xdebug(&prepared.bytes, false)?;
            true
        }
        Some(_) => return Err(blocked("Unknown Xdebug action; nothing was changed")),
    };
    if let Some(action) = &changes.xdebug {
        prepared.changes.push(SettingChange {
            key: "Xdebug".into(),
            old: None,
            new: action.clone(),
        });
    }
    // Recheck after the optional download: an external editor may have changed php.ini.
    if crate::hash::sha256_file(&root.join("php/php.ini"))? != expected_hash {
        return Err(blocked(
            "php.ini changed since this page was opened; reload it before applying",
        ));
    }
    let journal = Journal {
        xampp_root: std::path::absolute(root)?,
        work_root: std::path::absolute(work)?,
        step: SettingsStep::Started,
        backup_dir: None,
        changes: prepared.changes.clone(),
        warnings: prepared.warnings.clone(),
        health: String::new(),
        created_at: chrono::Utc::now(),
        dll_files,
        restart_required: false,
        baseline: Vec::new(),
    };
    check_journal(&journal, root, work)?;
    crate::component_swap::archive_history(work, &work.join(JOURNAL_FILE))?;
    let checks = LiveChecks {
        targets: crate::health::health_targets(root, work)?,
    };
    execute(
        &mut Transaction {
            journal,
            source_hash: expected_hash.into(),
            prepared,
            install_dll,
            remove_xdebug,
        },
        control.as_ref(),
        &checks,
    )
}

pub fn recover(
    root: &Path,
    work: &Path,
    typed_root: &str,
    allow_production_writes: bool,
) -> Result<SettingsReport> {
    crate::component_swap::confirm_typed_root(typed_root, root)?;
    require_live(root)?;
    crate::safety_io::separate(root, work)?;
    let _root_lock = crate::safety_io::operation_lock(root)?;
    let _work_lock = crate::safety_io::operation_lock(work)?;
    let mut journal =
        load_journal(work)?.ok_or_else(|| blocked("No PHP settings change to recover"))?;
    check_journal(&journal, root, work)?;
    if !journal.is_open() {
        return Err(blocked("This PHP settings change is already closed"));
    }
    crate::component_swap::ensure_php_settings_recovery_may_start(work)?;
    crate::component_swap::ensure_no_full_upgrade_open_for(work, "recovering PHP settings")?;
    crate::install_registry::ensure_no_other_open_work(
        root,
        work,
        crate::install_registry::Scope::Upgrade,
    )?;
    let control = super::switch::apache_control_for(
        root,
        allow_production_writes,
        "Recovering PHP settings",
    )?;
    let checks = LiveChecks {
        targets: crate::health::health_targets(root, work)?,
    };
    crate::jobs::uncancellable_guarded(|| restore(&mut journal, control.as_ref(), &checks))?;
    Ok(journal.report())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    struct Fixture {
        dir: PathBuf,
        transaction: Transaction,
    }
    impl Fixture {
        fn new() -> Self {
            let dir =
                std::env::temp_dir().join(format!("php-settings-{:032x}", rand::random::<u128>()));
            let root = dir.join("xampp");
            let work = dir.join("work");
            std::fs::create_dir_all(root.join("php/ext")).unwrap();
            std::fs::create_dir_all(&work).unwrap();
            std::fs::write(root.join("php/php.ini"), b"memory_limit=128M\r\n").unwrap();
            Self {
                dir,
                transaction: Transaction {
                    source_hash: crate::hash::sha256_bytes(b"memory_limit=128M\r\n"),
                    journal: Journal {
                        xampp_root: root,
                        work_root: work,
                        step: SettingsStep::Started,
                        backup_dir: None,
                        changes: Vec::new(),
                        warnings: Vec::new(),
                        health: String::new(),
                        created_at: chrono::Utc::now(),
                        dll_files: Vec::new(),
                        restart_required: false,
                        baseline: Vec::new(),
                    },
                    prepared: PreparedSettings {
                        bytes: b"memory_limit=512M\r\n".to_vec(),
                        changes: Vec::new(),
                        warnings: Vec::new(),
                        expected_modules: Vec::new(),
                    },
                    install_dll: None,
                    remove_xdebug: false,
                },
            }
        }
        fn ini(&self) -> Vec<u8> {
            std::fs::read(self.transaction.journal.xampp_root.join("php/php.ini")).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
    #[derive(Default)]
    struct Control {
        stops: Cell<usize>,
        starts: Cell<usize>,
        panic_once: Cell<bool>,
        fail_start: Cell<bool>,
    }
    impl ApacheControl for Control {
        fn stop(&self) -> Result<()> {
            self.stops.set(self.stops.get() + 1);
            Ok(())
        }
        fn start(&self) -> Result<()> {
            self.starts.set(self.starts.get() + 1);
            assert!(!self.panic_once.replace(false), "interrupted start");
            if self.fail_start.get() {
                return Err(blocked("Apache could not restart"));
            }
            Ok(())
        }
        fn running(&self) -> Result<bool> {
            Ok(true)
        }
        fn config_test(&self) -> Result<()> {
            Ok(())
        }
        fn describe(&self) -> String {
            "fake Apache".into()
        }
    }
    struct Probes {
        fail_check: Cell<bool>,
        statuses: RefCell<VecDeque<u16>>,
    }
    impl Probes {
        fn new(statuses: &[u16]) -> Self {
            Self {
                fail_check: Cell::new(false),
                statuses: RefCell::new(statuses.iter().copied().collect()),
            }
        }
    }
    impl Checks for Probes {
        fn verify(&self, _: &Path, _: &[String]) -> Result<()> {
            if self.fail_check.replace(false) {
                Err(blocked("extension will not load"))
            } else {
                Ok(())
            }
        }
        fn snapshot(&self) -> Vec<HttpProbe> {
            vec![HttpProbe {
                url: "http://127.0.0.1/site".into(),
                host_header: None,
                status: Some(self.statuses.borrow_mut().pop_front().unwrap_or(200)),
                error: None,
                required_body_contains: None,
                body_contains_match: None,
                redirect_to: None,
                redirect_status: None,
                php_error: Some(false),
                certificate_sha256: None,
            }]
        }
    }

    #[test]
    fn successful_apply_restarts_once_and_closes_the_journal() {
        let mut f = Fixture::new();
        let control = Control::default();
        let checks = Probes::new(&[200, 200]);
        let report = execute(&mut f.transaction, &control, &checks).unwrap();
        assert_eq!(report.outcome, "verified");
        assert_eq!((control.stops.get(), control.starts.get()), (1, 1));
        assert_eq!(f.ini(), b"memory_limit=512M\r\n");
        assert!(!load_journal(&f.transaction.journal.work_root)
            .unwrap()
            .unwrap()
            .is_open());
    }

    #[test]
    fn failed_pre_restart_check_restores_bytes_without_restarting() {
        let mut f = Fixture::new();
        let control = Control::default();
        let checks = Probes::new(&[200]);
        checks.fail_check.set(true);
        let report = execute(&mut f.transaction, &control, &checks).unwrap();
        assert_eq!(report.outcome, "rolled_back");
        assert_eq!((control.stops.get(), control.starts.get()), (0, 0));
        assert_eq!(f.ini(), b"memory_limit=128M\r\n");
        assert!(report.warnings[0].contains("extension will not load"));
    }

    #[test]
    fn a_bad_xdebug_change_does_not_replace_the_loaded_dll_or_restart() {
        let mut f = Fixture::new();
        let control = Control::default();
        let checks = Probes::new(&[200]);
        let cached = f.dir.join("new.dll");
        std::fs::write(&cached, b"new DLL").unwrap();
        let installed = f
            .transaction
            .journal
            .xampp_root
            .join("php/ext/php_xdebug.dll");
        std::fs::write(&installed, b"old DLL").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&installed)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
            .unwrap();
        f.transaction.install_dll =
            Some((cached.clone(), crate::hash::sha256_file(&cached).unwrap()));
        f.transaction.journal.dll_files = vec!["php_xdebug.dll".into()];
        f.transaction.prepared.bytes =
            super::super::settings::with_xdebug(&f.transaction.prepared.bytes, true).unwrap();
        checks.fail_check.set(true);
        assert_eq!(
            execute(&mut f.transaction, &control, &checks)
                .unwrap()
                .outcome,
            "rolled_back"
        );
        assert_eq!(std::fs::read(&installed).unwrap(), b"old DLL");
        assert_eq!(
            std::fs::metadata(&installed).unwrap().modified().unwrap(),
            std::time::UNIX_EPOCH
        );
        assert_eq!(f.ini(), b"memory_limit=128M\r\n");
        assert_eq!((control.stops.get(), control.starts.get()), (0, 0));
    }

    #[test]
    fn site_regression_restores_settings_and_checks_health_again() {
        let mut f = Fixture::new();
        let control = Control::default();
        let checks = Probes::new(&[200, 500, 200]);
        let report = execute(&mut f.transaction, &control, &checks).unwrap();
        assert_eq!(report.outcome, "rolled_back");
        assert_eq!(f.ini(), b"memory_limit=128M\r\n");
        assert_eq!((control.stops.get(), control.starts.get()), (2, 2));
        assert!(report.warnings[0].contains("health regressed"));
    }

    #[test]
    fn a_failed_rollback_stays_open_and_can_be_recovered_later() {
        let mut f = Fixture::new();
        let control = Control::default();
        let checks = Probes::new(&[200]);
        control.fail_start.set(true);
        assert!(execute(&mut f.transaction, &control, &checks)
            .unwrap_err()
            .to_string()
            .contains("recovery remains pending"));
        assert_eq!(f.ini(), b"memory_limit=128M\r\n");
        let mut journal = load_journal(&f.transaction.journal.work_root)
            .unwrap()
            .unwrap();
        assert!(journal.is_open());
        control.fail_start.set(false);
        restore(&mut journal, &control, &checks).unwrap();
        assert!(!journal.is_open());
    }

    #[test]
    fn an_external_edit_during_the_baseline_is_preserved() {
        let mut f = Fixture::new();
        struct Edited(PathBuf);
        impl Checks for Edited {
            fn verify(&self, _: &Path, _: &[String]) -> Result<()> {
                unreachable!()
            }
            fn snapshot(&self) -> Vec<HttpProbe> {
                std::fs::write(&self.0, "memory_limit=1024M").unwrap();
                Vec::new()
            }
        }
        let ini = f.transaction.journal.xampp_root.join("php/php.ini");
        let control = Control::default();
        let error = execute(&mut f.transaction, &control, &Edited(ini)).unwrap_err();
        assert!(error
            .to_string()
            .contains("changed during the health baseline"));
        assert_eq!(f.ini(), b"memory_limit=1024M");
        assert_eq!(control.stops.get(), 0);
        assert!(load_journal(&f.transaction.journal.work_root)
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_panic_during_restart_still_rolls_back() {
        let mut f = Fixture::new();
        let control = Control::default();
        let checks = Probes::new(&[200, 200]);
        control.panic_once.set(true);
        let report = execute(&mut f.transaction, &control, &checks).unwrap();
        assert_eq!(report.outcome, "rolled_back");
        assert_eq!(f.ini(), b"memory_limit=128M\r\n");
        assert_eq!(control.starts.get(), 2);
    }

    #[test]
    fn every_open_journal_step_can_restore_or_close_without_a_snapshot() {
        for step in [
            SettingsStep::Started,
            SettingsStep::Saved,
            SettingsStep::Written,
            SettingsStep::ApacheRestarted,
        ] {
            let mut f = Fixture::new();
            let control = Control::default();
            let checks = Probes::new(&[200]);
            let j = &mut f.transaction.journal;
            if step != SettingsStep::Started {
                let backup = ProductionBackup::take(
                    &j.work_root,
                    "php-settings",
                    &[&j.xampp_root.join("php/php.ini")],
                )
                .unwrap();
                j.backup_dir = Some(backup.directory().to_owned());
                if step != SettingsStep::Saved {
                    std::fs::write(j.xampp_root.join("php/php.ini"), b"memory_limit=512M").unwrap();
                    j.restart_required = true;
                }
            }
            j.step = step;
            j.save().unwrap();
            let mut loaded = load_journal(&j.work_root).unwrap().unwrap();
            check_journal(&loaded, &j.xampp_root, &j.work_root).unwrap();
            restore(&mut loaded, &control, &checks).unwrap();
            assert_eq!(loaded.step, SettingsStep::RolledBack);
            assert_eq!(f.ini(), b"memory_limit=128M\r\n");
            assert_eq!(control.starts.get(), usize::from(loaded.restart_required));
        }
    }

    #[test]
    fn unsafe_recovery_targets_and_wrong_folders_are_refused() {
        let mut f = Fixture::new();
        let root = f.transaction.journal.xampp_root.clone();
        let work = f.transaction.journal.work_root.clone();
        assert!(check_journal(&f.transaction.journal, &root, &f.dir.join("another")).is_err());
        f.transaction.journal.backup_dir = Some(f.dir.join("outside"));
        assert!(check_journal(&f.transaction.journal, &root, &work).is_err());
        f.transaction.journal.backup_dir = None;
        f.transaction.journal.dll_files.push("../other.dll".into());
        assert!(check_journal(&f.transaction.journal, &root, &work).is_err());
    }

    #[test]
    fn settings_journal_blocks_php_other_components_and_full_upgrades() {
        let f = Fixture::new();
        let work = &f.transaction.journal.work_root;
        for step in ["started", "saved", "written", "apache_restarted", "unknown"] {
            std::fs::write(
                work.join(JOURNAL_FILE),
                serde_json::to_vec(&serde_json::json!({"step":step})).unwrap(),
            )
            .unwrap();
            for component in crate::component_swap::Component::all() {
                assert!(crate::component_swap::ensure_no_other_update(work, component).is_err());
            }
            assert!(crate::component_swap::ensure_no_component_update_open(work).is_err());
            assert!(crate::component_swap::open_records(work)
                .iter()
                .any(|r| r.file == JOURNAL_FILE));
        }
        for step in ["verified", "rolled_back"] {
            std::fs::write(
                work.join(JOURNAL_FILE),
                serde_json::to_vec(&serde_json::json!({"step":step})).unwrap(),
            )
            .unwrap();
            assert!(crate::component_swap::ensure_no_component_update_open(work).is_ok());
            assert!(!crate::component_swap::open_records(work)
                .iter()
                .any(|r| r.file == JOURNAL_FILE));
        }
        std::fs::write(work.join(JOURNAL_FILE), "broken").unwrap();
        assert!(crate::component_swap::ensure_no_component_update_open(work).is_err());
    }

    #[test]
    #[ignore = "set PHP_SETTINGS_REAL_VENDOR to a disposable, relocated XAMPP copy; downloads verified Xdebug"]
    fn real_disposable_apache_applies_installs_and_removes_xdebug() {
        let source = PathBuf::from(
            std::env::var_os("PHP_SETTINGS_REAL_VENDOR").expect("set PHP_SETTINGS_REAL_VENDOR"),
        );
        let parent = std::env::current_dir()
            .unwrap()
            .join(".local-work")
            .join(format!("php-settings-real-{:032x}", rand::random::<u128>()));
        let root = parent.join("xampp");
        let work = parent.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        super::super::prepare::copy_tree(&source.join("apache"), &root.join("apache")).unwrap();
        super::super::prepare::copy_tree(&source.join("php"), &root.join("php")).unwrap();
        for dir in ["apache/logs", "htdocs", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let forward = root.to_string_lossy().replace('\\', "/");
        std::fs::write(
            root.join("apache/conf/httpd.conf"),
            format!(
                r#"ServerRoot "{forward}/apache"
Listen 127.0.0.1:{port}
ServerName localhost
LoadModule authz_core_module modules/mod_authz_core.so
LoadModule dir_module modules/mod_dir.so
LoadModule mime_module modules/mod_mime.so
LoadFile "{forward}/php/php8ts.dll"
LoadModule php_module "{forward}/php/php8apache2_4.dll"
PHPIniDir "{forward}/php"
TypesConfig "{forward}/apache/conf/mime.types"
DocumentRoot "{forward}/htdocs"
<Directory "{forward}/htdocs">
Require all granted
DirectoryIndex index.php
</Directory>
<FilesMatch "\.php$">
SetHandler application/x-httpd-php
</FilesMatch>
ErrorLog "{forward}/apache/logs/error.log"
PidFile "{forward}/apache/logs/httpd.pid"
"#
            ),
        )
        .unwrap();
        std::fs::write(root.join("php/php.ini"), format!("[PHP]\r\nextension_dir=\"{forward}/php/ext\"\r\nmemory_limit=128M\r\ndisplay_errors=On\r\nerror_reporting=E_ALL\r\ndate.timezone=UTC\r\n")).unwrap();
        let instance = super::super::test_instance::TestInstance {
            source,
            port,
            ssl_port: None,
            created_at: chrono::Utc::now(),
        };
        std::fs::write(
            root.join(super::super::test_instance::MARKER_FILE),
            serde_json::to_vec(&instance).unwrap(),
        )
        .unwrap();
        let control = super::super::test_instance::InstanceApache::for_root(&root).unwrap();
        struct Stop<'a>(&'a dyn ApacheControl);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                let _ = self.0.stop();
            }
        }
        let _stop = Stop(&control);
        std::fs::write(root.join("htdocs/index.php"), "<?php echo 'settings-ok '.ini_get('memory_limit').' '.(extension_loaded('xdebug')?'xdebug':'plain');").unwrap();
        control.config_test().unwrap();
        control.start().unwrap();
        let checks = LiveChecks {
            targets: vec![crate::health::HttpProbeTarget {
                url: format!("http://127.0.0.1:{port}/"),
                host_header: None,
                body_contains: Some("settings-ok".into()),
            }],
        };
        assert_eq!(crate::health::passing_probe_count(&checks.snapshot()), 1);
        let changes = SettingsChanges {
            settings: [("memory_limit".into(), "768M".into())]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        let view = super::super::settings::read(&root).unwrap();
        assert!(apply(
            &root,
            &work,
            &root.to_string_lossy(),
            &view.ini_hash,
            &changes,
            true
        )
        .unwrap_err()
        .to_string()
        .contains("test instance"));
        let prepared = super::super::settings::prepare(&root, &changes, &view.ini_hash).unwrap();
        let journal = Journal {
            xampp_root: root.clone(),
            work_root: work.clone(),
            step: SettingsStep::Started,
            backup_dir: None,
            changes: prepared.changes.clone(),
            warnings: prepared.warnings.clone(),
            health: String::new(),
            created_at: chrono::Utc::now(),
            dll_files: Vec::new(),
            restart_required: false,
            baseline: Vec::new(),
        };
        let mut transaction = Transaction {
            journal,
            prepared,
            source_hash: view.ini_hash,
            install_dll: None,
            remove_xdebug: false,
        };
        assert_eq!(
            execute(&mut transaction, &control, &checks)
                .unwrap()
                .outcome,
            "verified"
        );
        let cached = super::super::xdebug::prepare_matching(&work, &root.join("php")).unwrap();
        for install in [true, true, false] {
            let view = super::super::settings::read(&root).unwrap();
            let mut prepared =
                super::super::settings::prepare(&root, &SettingsChanges::default(), &view.ini_hash)
                    .unwrap();
            prepared.bytes = super::super::settings::with_xdebug(&prepared.bytes, install).unwrap();
            if install {
                prepared.expected_modules.push("xdebug".into());
            }
            transaction.journal.step = SettingsStep::Started;
            transaction.journal.backup_dir = None;
            transaction.journal.restart_required = false;
            transaction.journal.dll_files = vec!["php_xdebug.dll".into()];
            transaction.source_hash = view.ini_hash;
            transaction.prepared = prepared;
            transaction.install_dll =
                install.then(|| (cached.clone(), crate::hash::sha256_file(&cached).unwrap()));
            transaction.remove_xdebug = !install;
            let report = execute(&mut transaction, &control, &checks).unwrap();
            assert_eq!(report.outcome, "verified", "{report:?}");
            assert_eq!(
                super::super::xdebug::status(&root, &work).unwrap().enabled,
                install
            );
        }
        assert!(!root.join("php/ext/php_xdebug.dll").exists());
        assert!(work.join("xdebug/removed").is_dir());
        println!(
            "Real isolated runtime checks passed at {}; source only read",
            parent.display()
        );
    }
}
