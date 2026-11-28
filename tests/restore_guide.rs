#![allow(clippy::disallowed_methods)]
//! Follows a real backup's HOW-TO-RESTORE.txt line by line (through cmd.exe,
//! from the backup folder) against a fresh MariaDB and checks that data, a
//! over-1 MB binary value, accounts and grants really come back. Fixture-only:
//! copied vendor MariaDB programs and a tiny datadir under the temp folder,
//! in a path containing a space. Set XAMPP_TOOLBOX_TEST_VENDOR_ROOT.
use std::{
    io::Write,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use xampp_toolbox::backup::{run_backup, BackupOptions};

const ROOT_PW: &str = "restore-root-pw";
const USER_PW: &str = "restore-user-pw";

struct Fixture {
    base: PathBuf,
    child: Option<Child>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn mysql_cmd(root: &Path, port: u16, user: &str, pw: Option<&str>) -> Command {
    let mut c = Command::new(root.join("mysql/bin/mysql.exe"));
    c.args([
        "--no-defaults",
        "--protocol=tcp",
        "--host=localhost",
        &format!("--port={port}"),
        &format!("--user={user}"),
        "-N",
        "-B",
    ])
    .env_remove("MYSQL_PWD");
    if let Some(pw) = pw {
        c.env("MYSQL_PWD", pw);
    }
    c
}

fn sql_as(
    root: &Path,
    port: u16,
    user: &str,
    pw: Option<&str>,
    sql: &str,
) -> Result<String, String> {
    let mut child = mysql_cmd(root, port, user, pw)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(sql.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout)
            .trim()
            .replace("\r\n", "\n"))
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into())
    }
}

/// Fresh datadir + server on `port`; returns the child once the port answers.
fn init_and_start(root: &Path, port: u16) -> Child {
    let mysql = root.join("mysql");
    let data = mysql.join("data");
    let init = Command::new(mysql.join("bin/mysql_install_db.exe"))
        .arg(format!("--datadir={}", data.display()))
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let fwd = |p: &Path| p.to_string_lossy().replace('\\', "/");
    let ini = mysql.join("bin/my.ini");
    std::fs::write(
        &ini,
        format!(
            "[client]\nport={port}\n[mysqld]\nport={port}\nbind-address=127.0.0.1\nbasedir=\"{}\"\ndatadir=\"{}\"\nlog_error=\"{}/fixture-error.log\"\n",
            fwd(&mysql),
            fwd(&data),
            fwd(&data)
        ),
    )
    .unwrap();
    let mut child = Command::new(mysql.join("bin/mysqld.exe"))
        .arg(format!("--defaults-file={}", ini.display()))
        .arg("--console")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while xampp_toolbox::ports::is_port_free(port) {
        assert!(Instant::now() < deadline, "server start timed out");
        assert!(child.try_wait().unwrap().is_none(), "server exited");
        std::thread::sleep(Duration::from_millis(100));
    }
    child
}

fn set_root_password(root: &Path, port: u16) {
    sql_as(
        root,
        port,
        "root",
        None,
        &format!(
            "ALTER USER IF EXISTS 'root'@'localhost' IDENTIFIED BY '{ROOT_PW}'; \
             ALTER USER IF EXISTS 'root'@'127.0.0.1' IDENTIFIED BY '{ROOT_PW}'; \
             ALTER USER IF EXISTS 'root'@'::1' IDENTIFIED BY '{ROOT_PW}'; FLUSH PRIVILEGES;"
        ),
    )
    .unwrap();
}

#[test]
#[ignore = "requires explicit vendor binaries; disposable loopback database only; run with --ignored"]
fn following_restore_guide_restores_data_accounts_and_grants() {
    let vendor =
        PathBuf::from(std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_ROOT").expect("vendor root"));
    // The space matters: the guide quotes every path, and cmd.exe must cope.
    let base = std::env::temp_dir().join(format!("restore guide {:016x}", rand::random::<u64>()));
    let root = base.join("xampp");
    let work = base.join("work");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut f = Fixture {
        base: base.clone(),
        child: None,
    };
    for relative in ["mysql/bin", "mysql/share"] {
        for entry in walkdir::WalkDir::new(vendor.join(relative)) {
            let entry = entry.unwrap();
            let to = root
                .join(relative)
                .join(entry.path().strip_prefix(vendor.join(relative)).unwrap());
            if entry.file_type().is_dir() {
                std::fs::create_dir_all(&to).unwrap();
            } else {
                std::fs::copy(entry.path(), to).unwrap();
            }
        }
    }
    for dir in ["apache", "php", "htdocs"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let data = root.join("mysql/data");

    // Source server with data, a big blob, and a limited account.
    f.child = Some(init_and_start(&root, port));
    set_root_password(&root, port);
    let root_sql = |sql: &str| sql_as(&root, port, "root", Some(ROOT_PW), sql).unwrap();
    // 64 random bytes repeated 20000x = 1.28 MB binary value.
    let seed: String = (0..64)
        .map(|_| format!("{:02X}", rand::random::<u8>()))
        .collect();
    root_sql(&format!(
        "CREATE DATABASE restore_db; \
         CREATE TABLE restore_db.items (id INT PRIMARY KEY, body VARCHAR(40), blobby LONGBLOB) ENGINE=InnoDB; \
         INSERT INTO restore_db.items VALUES (1,'alpha',NULL),(2,'beta',NULL),(3,'big',REPEAT(UNHEX('{seed}'),20000)); \
         CREATE USER 'restore_user'@'localhost' IDENTIFIED BY '{USER_PW}'; \
         GRANT SELECT ON restore_db.* TO 'restore_user'@'localhost'; FLUSH PRIVILEGES;"
    ));
    let probe = "SELECT LENGTH(blobby), MD5(blobby) FROM restore_db.items WHERE id=3";
    let expected_blob = root_sql(probe);
    assert!(expected_blob.starts_with("1280000\t"), "{expected_blob}");

    let (backup, manifest) = run_backup(BackupOptions {
        xampp_root: Some(root.clone()),
        work_root: work,
        databases: vec![],
        exclude_databases: vec![],
        skip_file_copy: true,
        db_password: Some(ROOT_PW.into()),
        allow_partial_exports: false,
        confirmed_corrupt_exclusions: vec![],
        include_mailpit_messages: false,
    })
    .unwrap();
    assert!(manifest.is_complete());
    let guide = std::fs::read_to_string(backup.join("HOW-TO-RESTORE.txt")).unwrap();

    // Stop the source and start a FRESH server of the same version on the same
    // port. Its root gets the SAME password first, so the only rewrite of the
    // guide's lines is the interactive ` -p ` -> ` --password=...`; the
    // step-2 import then carries that same root hash back anyway.
    let _ = root_sql("SHUTDOWN");
    let mut old = f.child.take().unwrap();
    if !wait_exit(&mut old) {
        let _ = old.kill();
        let _ = old.wait();
    }
    std::fs::rename(&data, root.join("mysql/data-old")).unwrap();
    f.child = Some(init_and_start(&root, port));
    set_root_password(&root, port);
    assert!(sql_as(&root, port, "root", Some(ROOT_PW), "SHOW DATABASES")
        .unwrap()
        .lines()
        .all(|d| d != "restore_db"));

    let lines: Vec<String> = guide
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with('"') && l.contains("mysql.exe"))
        .map(|l| l.replacen(" -p ", &format!(" --password={ROOT_PW} "), 1))
        .collect();
    assert!(
        lines.len() >= 4,
        "expected max_allowed_packet, a database, mysql.sql and FLUSH lines:\n{guide}"
    );
    for line in &lines {
        // /S makes cmd keep the line's own quotes, as when typed at a prompt.
        let out = Command::new("cmd.exe")
            .raw_arg(format!("/S /C \"{line}\""))
            .current_dir(&backup)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "guide line failed: {line}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let root_sql = |sql: &str| sql_as(&root, port, "root", Some(ROOT_PW), sql).unwrap();
    assert_eq!(
        root_sql("SELECT id, body FROM restore_db.items WHERE id<3 ORDER BY id"),
        "1\talpha\n2\tbeta"
    );
    assert_eq!(root_sql(probe), expected_blob);
    let as_user = |sql: &str| sql_as(&root, port, "restore_user", Some(USER_PW), sql);
    assert_eq!(
        as_user("SELECT COUNT(*) FROM restore_db.items").unwrap(),
        "3"
    );
    assert!(
        as_user("CREATE TABLE restore_db.nope (a INT)").is_err(),
        "restore_user must only have SELECT"
    );
    assert!(sql_as(&root, port, "restore_user", Some("wrong"), "SELECT 1").is_err());
}

fn wait_exit(child: &mut Child) -> bool {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}
