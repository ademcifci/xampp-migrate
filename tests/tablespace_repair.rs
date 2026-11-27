#![allow(clippy::disallowed_methods)]
//! Explicit local qualification of `mariadb repair-tablespaces` on a real
//! server. Never uses production databases/services: copies only MariaDB's
//! programs from XAMPP_TOOLBOX_TEST_VENDOR_ROOT (about 50 MB, no data) and
//! runs them on a fresh empty data folder on 127.0.0.1:3318.
use std::path::{Path, PathBuf};
use std::process::Command;
use xampp_toolbox::mariadb_update::control::{DbControl, DbInstance, InstanceMariaDb, MARKER_FILE};
use xampp_toolbox::mariadb_update::tablespaces::{self, Action, RepairOptions};

const PORT: u16 = 3318;

/// `<base>\xampp` (the instance) and `<base>\work`.
struct Fixture {
    base: PathBuf,
    root: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(db) = InstanceMariaDb::for_root(&self.root) {
            let _ = db.stop();
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

impl Fixture {
    fn db(&self) -> InstanceMariaDb {
        InstanceMariaDb::for_root(&self.root).expect("test instance marker")
    }

    fn data(&self, rel: &str) -> PathBuf {
        self.root.join("mysql").join("data").join(rel)
    }

    /// Runs one statement; Err carries the client's message.
    fn sql(&self, statement: &str) -> Result<String, String> {
        let out = Command::new(self.root.join("mysql/bin/mysql.exe"))
            .args([
                "--no-defaults",
                "--protocol=tcp",
                "--host=127.0.0.1",
                &format!("--port={PORT}"),
                "--user=root",
                "-N",
                "-B",
                "-e",
                statement,
            ])
            .env_remove("MYSQL_PWD")
            .output()
            .unwrap();
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout)
                .trim()
                .replace("\r\n", "\n"))
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }

    fn restart_with(&self, change: impl FnOnce()) {
        self.db().stop().unwrap();
        change();
        self.db().start().unwrap();
    }
}

/// MariaDB's programs only: the server, the clients, mariabackup, their DLLs and `share`.
fn copy_programs(vendor: &Path, mysql: &Path) {
    let bin = mysql.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for entry in std::fs::read_dir(vendor.join("mysql/bin"))
        .unwrap()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if [
            "mysqld.exe",
            "mysql.exe",
            "mysqladmin.exe",
            "mysql_install_db.exe",
            "mariabackup.exe",
        ]
        .contains(&name.as_str())
            || name.ends_with(".dll")
        {
            std::fs::copy(entry.path(), bin.join(entry.file_name())).unwrap();
        }
    }
    for entry in walkdir::WalkDir::new(vendor.join("mysql/share"))
        .into_iter()
        .flatten()
    {
        let to = mysql.join("share").join(
            entry
                .path()
                .strip_prefix(vendor.join("mysql/share"))
                .unwrap(),
        );
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&to).unwrap();
        } else {
            std::fs::copy(entry.path(), &to).unwrap();
        }
    }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::copy(from, to).unwrap();
}

#[test]
#[ignore = "requires explicit vendor binaries and a free 127.0.0.1:3318; run with --ignored"]
fn clashing_tablespaces_are_kept_moved_or_reimported_and_mariabackup_works_again() {
    let vendor = PathBuf::from(
        std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT")
            .expect("set XAMPP_TOOLBOX_TEST_VENDOR_ROOT to a vendor XAMPP tree"),
    );
    assert!(
        xampp_toolbox::ports::is_port_free(PORT),
        "port {PORT} already in use; qualification did not start"
    );
    let base = std::env::temp_dir().join(format!(
        "xampp-tablespace-qualification-{:016x}",
        rand::random::<u64>()
    ));
    let root = base.join("xampp");
    let f = Fixture {
        base: base.clone(),
        root: root.clone(),
    };
    let mysql = root.join("mysql");
    copy_programs(&vendor, &mysql);
    // Empty: an XAMPP folder is recognised by these, and the repair doesn't use them.
    for dir in ["apache", "php", "htdocs"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let init = Command::new(mysql.join("bin/mysql_install_db.exe"))
        .arg(format!("--datadir={}", mysql.join("data").display()))
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let fwd = mysql.display().to_string().replace('\\', "/");
    std::fs::write(
        mysql.join("bin/my.ini"),
        format!("[client]\nport={PORT}\n[mysqld]\nport={PORT}\nbind-address=127.0.0.1\nbasedir=\"{fwd}\"\ndatadir=\"{fwd}/data\"\ninnodb_file_per_table=1\nlog_error=\"{fwd}/data/mysql_error.log\"\n"),
    )
    .unwrap();
    std::fs::write(
        root.join(MARKER_FILE),
        serde_json::to_vec(&DbInstance {
            port: PORT,
            created_at: chrono::Utc::now(),
        })
        .unwrap(),
    )
    .unwrap();
    f.db().start().unwrap();

    // Tables in creation order, so their IDs are X, X+1, X+2.
    f.sql("CREATE DATABASE crm; CREATE TABLE crm.assessments (id INT PRIMARY KEY, score INT, note VARCHAR(50)) ENGINE=InnoDB; \
           INSERT INTO crm.assessments VALUES (1, 90, 'kept'), (2, 75, 'kept'), (3, 60, 'kept');
           CREATE DATABASE blogdb2017; CREATE TABLE blogdb2017.blog_options (id INT PRIMARY KEY, v VARCHAR(50)) ENGINE=InnoDB; \
           INSERT INTO blogdb2017.blog_options VALUES (1, 'in use');
           CREATE DATABASE mismatch; CREATE TABLE mismatch.other (id INT PRIMARY KEY, x VARCHAR(10)) ENGINE=InnoDB;").unwrap();
    let saved = base.join("saved");
    f.restart_with(|| {
        copy(
            &f.data("crm/assessments.ibd"),
            &saved.join("assessments.ibd"),
        );
        copy(
            &f.data("crm/assessments.frm"),
            &saved.join("assessments.frm"),
        );
    });
    // Recreated, so the server now records a new ID for it.
    f.sql("DROP TABLE crm.assessments; CREATE TABLE crm.assessments (id INT PRIMARY KEY, score INT, note VARCHAR(50)) ENGINE=InnoDB").unwrap();
    f.restart_with(|| {
        // ID X three times: the table's own old file (recoverable), a file
        // over another table (doesn't match it), and a stray with its .frm.
        copy(
            &saved.join("assessments.ibd"),
            &f.data("crm/assessments.ibd"),
        );
        copy(
            &saved.join("assessments.ibd"),
            &f.data("mismatch/other.ibd"),
        );
        copy(&saved.join("assessments.ibd"), &f.data("straydb/t.ibd"));
        copy(&saved.join("assessments.frm"), &f.data("straydb/t.frm"));
        // ID X+1 twice: the file in use and a stray copy of it.
        copy(
            &f.data("blogdb2017/blog_options.ibd"),
            &f.data("stray2/u.ibd"),
        );
    });
    assert!(
        f.sql("SELECT * FROM crm.assessments")
            .unwrap_err()
            .contains("doesn't exist in engine"),
        "the clash makes the table unusable"
    );
    assert_eq!(tablespaces::clashes(&mysql.join("data")).len(), 2);

    let plan = tablespaces::plan(Some(&root), None).unwrap();
    let actions: Vec<(&str, Action)> = plan
        .files
        .iter()
        .map(|p| (p.file.as_str(), p.action))
        .collect();
    assert_eq!(
        actions,
        [
            (r"crm\assessments.ibd", Action::Reimport),
            (r"mismatch\other.ibd", Action::Reimport),
            (r"straydb\t.ibd", Action::MoveOut),
            (r"blogdb2017\blog_options.ibd", Action::Keep),
            (r"stray2\u.ibd", Action::MoveOut),
        ]
    );
    assert!(plan.restart_needed);

    let work = base.join("work");
    let options = |expected| RepairOptions {
        xampp_root: Some(&root),
        work_root: &work,
        root_password: None,
        typed_root: "",
        allow_production_writes: false,
        expected,
    };
    let stale = tablespaces::repair(&options(&plan.files[..1]))
        .unwrap_err()
        .to_string();
    assert!(stale.contains("changed since you looked"), "{stale}");

    let report = tablespaces::repair(&options(&plan.files[..])).unwrap();
    let done: Vec<(&str, bool)> = report
        .outcomes
        .iter()
        .map(|o| (o.file.as_str(), o.done))
        .collect();
    assert_eq!(
        done,
        [
            (r"crm\assessments.ibd", true),
            (r"mismatch\other.ibd", false),
            (r"straydb\t.ibd", true),
            (r"stray2\u.ibd", true)
        ],
        "{report:#?}"
    );
    assert!(report.restarted);
    assert!(report.remaining.is_empty(), "{:?}", report.remaining);

    assert_eq!(
        f.sql("SELECT note FROM crm.assessments ORDER BY id")
            .unwrap(),
        "kept\nkept\nkept",
        "recovered from its file"
    );
    assert_eq!(
        f.sql("SELECT v FROM blogdb2017.blog_options").unwrap(),
        "in use",
        "the file in use is untouched"
    );
    assert!(
        f.sql("SELECT * FROM mismatch.other")
            .unwrap_err()
            .contains("discarded"),
        "a file that doesn't match is taken out again, not imported"
    );
    for gone in [
        "straydb/t.ibd",
        "straydb/t.frm",
        "stray2/u.ibd",
        "mismatch/other.ibd",
    ] {
        assert!(!f.data(gone).exists(), "{gone} left the data folder");
    }
    for kept in [
        r"straydb\t.ibd",
        r"straydb\t.frm",
        r"stray2\u.ibd",
        r"mismatch\other.ibd",
        r"crm\assessments.ibd",
    ] {
        assert!(
            report.backup_dir.join("files").join(kept).is_file(),
            "{kept} is kept in the work folder"
        );
    }
    assert!(
        report.backup_dir.join("report.json").is_file()
            && report.backup_dir.join("plan.json").is_file()
    );

    // What the repair is for: mariabackup copies the data again.
    let backup = Command::new(mysql.join("bin/mariabackup.exe"))
        .args([
            "--no-defaults",
            "--backup",
            &format!("--target-dir={}", base.join("bk").display()),
            &format!("--datadir={}", mysql.join("data").display()),
        ])
        .args([
            "--protocol=tcp",
            "--host=127.0.0.1",
            &format!("--port={PORT}"),
            "--user=root",
        ])
        .output()
        .unwrap();
    assert!(
        backup.status.success(),
        "{}",
        String::from_utf8_lossy(&backup.stderr)
    );
}
