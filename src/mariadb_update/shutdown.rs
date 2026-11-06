//! Evidence that a datadir was cleanly closed before another engine opens it.
use crate::{MigrateError, Result};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

pub(crate) struct UpgradeShutdown {
    log: PathBuf,
    offset: u64,
    /// The server's own setting, put back when the stop doesn't happen.
    previous: Option<u8>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ShutdownProof {
    log: PathBuf,
    length: u64,
    sha256: String,
}

impl UpgradeShutdown {
    pub fn begin(root: &Path, password: Option<&str>) -> Result<Self> {
        Self::begin_with(root, |args| {
            super::switch::sql(root, "mysql.exe", password, args)
        })
    }

    pub(crate) fn begin_with(
        root: &Path,
        mut sql: impl FnMut(&[&str]) -> Result<String>,
    ) -> Result<Self> {
        let previous = sql(&["-N", "-e", "SELECT @@GLOBAL.innodb_fast_shutdown"])?
            .trim()
            .parse::<u8>()
            .ok()
            .filter(|v| *v <= 3);
        sql(&["-e", "SET GLOBAL innodb_fast_shutdown = 0"])?;
        let started = Self::record_log(root, &mut sql);
        if started.is_err() {
            restore_with(previous, &mut sql);
        }
        started.map(|(log, offset)| Self {
            log,
            offset,
            previous,
        })
    }

    /// The server keeps running (the switch failed before its stop): put its
    /// shutdown mode back, so the next Windows shutdown isn't a slow one that
    /// may be cut short into crash recovery (MDB F9). Best effort.
    pub fn restore(&self, root: &Path, password: Option<&str>) {
        restore_with(self.previous, |args| {
            super::switch::sql(root, "mysql.exe", password, args)
        });
    }

    fn record_log(
        root: &Path,
        sql: &mut impl FnMut(&[&str]) -> Result<String>,
    ) -> Result<(PathBuf, u64)> {
        if sql(&["-N", "-e", "SELECT @@innodb_fast_shutdown"])?.trim() != "0" {
            return Err(MigrateError::GateBlocked(
                "MariaDB didn't confirm innodb_fast_shutdown = 0; nothing was stopped".into(),
            ));
        }
        let text = super::inventory::read_my_ini(&root.join("mysql/bin/my.ini"))?;
        let data = root.join("mysql/data");
        let log = match super::ini::server_option(&text, "log_error").filter(|s| !s.is_empty()) {
            Some(s) if Path::new(&s).is_absolute() => PathBuf::from(s),
            Some(s) => data.join(s),
            None => data.join("mysql_error.log"),
        };
        let offset = std::fs::metadata(&log)
            .map_err(|e| {
                MigrateError::GateBlocked(format!(
                    "cannot record MariaDB's shutdown log {}: {e}; nothing was stopped",
                    log.display()
                ))
            })?
            .len();
        Ok((log, offset))
    }

    /// Call only once the service and its process have stopped.
    pub fn verify(self) -> Result<ShutdownProof> {
        let mut log = std::fs::File::open(&self.log)?;
        if log.metadata()?.len() < self.offset {
            return Err(MigrateError::GateBlocked(
                "MariaDB's shutdown log was truncated; clean shutdown could not be verified".into(),
            ));
        }
        log.seek(SeekFrom::Start(self.offset))?;
        let mut bytes = Vec::new();
        log.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 4 * 1024 * 1024 || !proves_clean_shutdown(&String::from_utf8_lossy(&bytes))
        {
            return Err(MigrateError::GateBlocked("MariaDB's new log output does not prove a clean shutdown; do not copy or promote its data".into()));
        }
        Ok(ShutdownProof {
            length: std::fs::metadata(&self.log)?.len(),
            sha256: crate::hash::sha256_file(&self.log)?,
            log: self.log,
        })
    }
}

fn restore_with(previous: Option<u8>, mut sql: impl FnMut(&[&str]) -> Result<String>) {
    if let Some(value) = previous.filter(|v| *v != 0) {
        let _ = sql(&["-e", &format!("SET GLOBAL innodb_fast_shutdown = {value}")]);
    }
}

/// The server's own "Shutdown complete" follows `lc_messages`, so a server
/// set to another language writes it translated. InnoDB's slow-shutdown
/// line (`InnoDB: Shutdown completed; log sequence number ...`) is never
/// translated, and with `innodb_fast_shutdown = 0` it's the evidence that
/// matters for the next version opening the data.
fn proves_clean_shutdown(new_log: &str) -> bool {
    new_log.contains("Shutdown complete") || new_log.contains("InnoDB: Shutdown completed")
}

impl ShutdownProof {
    pub fn verify_unchanged(&self) -> Result<()> {
        if std::fs::metadata(&self.log)?.len() != self.length
            || crate::hash::sha256_file(&self.log)? != self.sha256
        {
            return Err(MigrateError::GateBlocked("MariaDB's log changed after the verified shutdown; stop it again and take a fresh snapshot".into()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_new_clean_shutdown_output_is_accepted_and_proof_detects_restart() {
        let root =
            std::env::temp_dir().join(format!("shutdown-proof-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
        std::fs::create_dir_all(root.join("mysql/data")).unwrap();
        std::fs::write(
            root.join("mysql/bin/my.ini"),
            "[mysqld]\nlog_error=custom.log\n",
        )
        .unwrap();
        let log = root.join("mysql/data/custom.log");
        std::fs::write(&log, "old Shutdown complete\n").unwrap();
        for mode in ["2", "1"] {
            assert!(
                UpgradeShutdown::begin_with(&root, |args| Ok(if args[0] == "-N" {
                    mode
                } else {
                    ""
                }
                .into()))
                .is_err()
            );
        }
        assert!(
            UpgradeShutdown::begin_with(&root, |_| Err(MigrateError::Other("denied".into())))
                .is_err()
        );
        let begin = || UpgradeShutdown::begin_with(&root, |_| Ok("0".into())).unwrap();
        assert!(begin().verify().is_err()); // An old successful stop cannot qualify a new one.
        let shutdown = begin();
        std::fs::write(&log, "old Shutdown complete\nnew Shutdown complete\n").unwrap();
        let proof = shutdown.verify().unwrap();
        proof.verify_unchanged().unwrap();
        std::fs::write(&log, "server restarted").unwrap();
        assert!(proof.verify_unchanged().is_err());
        // A server logging in German still proves its InnoDB shutdown.
        let shutdown = begin();
        std::fs::write(
            &log,
            "server restarted
[Note] InnoDB: Shutdown completed; log sequence number 4711; transaction id 9
[Note] mysqld.exe: Herunterfahren beendet
",
        )
        .unwrap();
        shutdown.verify().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_stop_that_doesnt_happen_puts_the_shutdown_mode_back() {
        let root =
            std::env::temp_dir().join(format!("shutdown-mode-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
        std::fs::create_dir_all(root.join("mysql/data")).unwrap();
        std::fs::write(root.join("mysql/bin/my.ini"), "[mysqld]\n").unwrap();
        let sent = std::cell::RefCell::new(Vec::<String>::new());
        let server = |args: &[&str]| -> Result<String> {
            sent.borrow_mut().push(args.join(" "));
            Ok(if args[0] == "-N" && args[2].contains("GLOBAL.") {
                "1".into()
            } else {
                "0".into()
            })
        };
        // No error log to record: begin fails after setting 0, and puts 1 back.
        assert!(UpgradeShutdown::begin_with(&root, server).is_err());
        assert_eq!(
            sent.borrow().last().unwrap(),
            "-e SET GLOBAL innodb_fast_shutdown = 1"
        );
        std::fs::write(root.join("mysql/data/mysql_error.log"), "").unwrap();
        sent.borrow_mut().clear();
        let shutdown = UpgradeShutdown::begin_with(&root, server).unwrap();
        assert_eq!(shutdown.previous, Some(1));
        restore_with(shutdown.previous, server);
        assert_eq!(
            sent.borrow().last().unwrap(),
            "-e SET GLOBAL innodb_fast_shutdown = 1"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
