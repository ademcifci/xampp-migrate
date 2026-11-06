//! Explicit missing-table creation from the pinned release. Never ALTER or
//! import its whole SQL file; no automatic user/grant/database creation.
use super::{artifact, config::Config, prepare, storage, switch};
use crate::{MigrateError, Result};
use std::path::Path;
fn blocked(s: &str) -> MigrateError {
    MigrateError::GateBlocked(s.into())
}

pub fn create_missing(
    root: &Path,
    work: &Path,
    version: &str,
    typed: &str,
    allow: bool,
    password: Option<&str>,
) -> Result<storage::StorageReport> {
    crate::safety_io::separate(root, work)?;
    switch::authorize(root, typed, allow)?;
    let _root = crate::safety_io::operation_lock(root)?;
    let _work = crate::safety_io::operation_lock(work)?;
    crate::component_swap::ensure_no_full_upgrade_open_for(
        work,
        "creating phpMyAdmin storage tables",
    )?;
    crate::component_swap::ensure_no_other_update(
        work,
        crate::component_swap::Component::PhpMyAdmin,
    )?;
    crate::install_registry::claim(root, work, crate::install_registry::Scope::Upgrade)?;
    if switch::journal_path(work).exists() {
        return Err(blocked(
            "finish/recover the current update before creating storage tables",
        ));
    }
    let (marker, _) = prepare::verified_preparation(root, work, version)?;
    if !marker.validation_eligible {
        return Err(blocked(
            "resolve preparation blockers before changing configuration storage",
        ));
    }
    let report = storage::check(storage::StorageOptions {
        xampp_root: Some(root),
        work_root: work,
        version,
        root_password: password,
    })?;
    if !report.storage_checked || !report.unreadable_tables.is_empty() {
        return Err(blocked("prove storage access before creating tables; permission errors cannot be treated as missing tables"));
    }
    if report.missing_tables.is_empty() {
        return Ok(report);
    }
    let config = Config::parse(&std::fs::read_to_string(
        marker.prepared_dir.join("config.inc.php"),
    )?)
    .map_err(|e| blocked(&e.to_string()))?;
    let (host, port) = storage::local_connection(root, &config)?;
    let raw = artifact::download_with_mode(work, version, true)?;
    let statements = create_statements(
        &std::fs::read_to_string(raw.extracted_dir.join("sql/create_tables.sql"))?,
        &config,
        &report.missing_tables,
    )?;
    marker.verify_files_and_source()?;
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress(
        "Creating explicitly approved missing storage tables; cancellation is now disabled",
    );
    // Completing a small set of idempotent CREATE IF NOT EXISTS statements is
    // safer than claiming cancellation after some tables have already appeared.
    crate::jobs::uncancellable(|| {
        run_create(
            root,
            work,
            &host,
            port,
            &expected_data_dir(root),
            password.unwrap_or(""),
            &statements,
        )?;
        storage::check(storage::StorageOptions {
            xampp_root: Some(root),
            work_root: work,
            version,
            root_password: password,
        })
    })
}

pub(crate) fn create_statements(
    sql: &str,
    config: &Config,
    missing: &[String],
) -> Result<Vec<String>> {
    let database = config
        .text(true, "pmadb")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| blocked("configuration storage has no database name"))?;
    let quote = |name: &str| -> Result<String> {
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err(blocked("a storage identifier is not supported"));
        }
        Ok(format!("`{}`", name.replace('`', "``")))
    };
    let statements = split_sql(sql)?;
    let re = regex::Regex::new(
        r"(?is)^\s*CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?`?(pma__[a-z0-9_]+)`?\s*(\(.*)\s*$",
    )
    .unwrap();
    let mut result = Vec::new();
    for table in missing {
        let key = storage::table_key(table)
            .ok_or_else(|| blocked("the release has an unknown storage table; review manually"))?;
        let mut matches = statements
            .iter()
            .filter_map(|s| re.captures(s))
            .filter(|c| c[1].eq_ignore_ascii_case(table));
        let cap = matches.next().ok_or_else(|| {
            blocked("the pinned release has no complete CREATE statement for a missing table")
        })?;
        if matches.next().is_some() {
            return Err(blocked("ambiguous CREATE statements in the release SQL"));
        }
        let actual = config
            .text(true, key)
            .filter(|s| !s.is_empty())
            .unwrap_or(table);
        result.push(format!(
            "CREATE TABLE IF NOT EXISTS {}.{} {};",
            quote(database)?,
            quote(actual)?,
            cap[2].trim()
        ));
    }
    Ok(result)
}

fn split_sql(sql: &str) -> Result<Vec<String>> {
    let bytes = sql.as_bytes();
    let mut i = 0;
    let mut quote = None;
    let mut current = String::new();
    let mut result = Vec::new();
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = quote {
            // Only ASCII release DDL is supported; other encodings are
            // rejected below before any statements can be returned/executed.
            if c == b'\\' && i + 1 < bytes.len() {
                current.push(c as char);
                i += 1;
                current.push(bytes[i] as char);
            } else if c == q {
                current.push(c as char);
                if bytes.get(i + 1) == Some(&q) {
                    i += 1;
                    current.push(q as char);
                } else {
                    quote = None;
                }
            } else {
                current.push(c as char);
            }
            i += 1;
            continue;
        }
        if matches!(c, b'\'' | b'"' | b'`') {
            quote = Some(c);
            current.push(c as char);
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"--") || c == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            current.push(' ');
            continue;
        }
        if bytes[i..].starts_with(b"/*") {
            i += 2;
            while i + 1 < bytes.len() && !bytes[i..].starts_with(b"*/") {
                i += 1;
            }
            if i + 1 >= bytes.len() {
                return Err(blocked("unterminated SQL comment in the release"));
            }
            i += 2;
            current.push(' ');
            continue;
        }
        if c == b';' {
            if !current.trim().is_empty() {
                result.push(current.trim().to_owned());
            }
            current.clear();
        } else {
            current.push(c as char);
        }
        i += 1;
    }
    if quote.is_some() || !current.trim().is_empty() {
        return Err(blocked("incomplete SQL statement in the release"));
    }
    // Official create_tables.sql is ASCII SQL. Reject unsupported encodings
    // rather than accidentally changing quoted text through byte conversion.
    if !sql.is_ascii() {
        return Err(blocked("non-ASCII storage SQL requires manual review"));
    }
    Ok(result)
}

/// The data folder this install's MariaDB reports as `@@datadir`: my.ini's
/// last server-group `datadir` when it names a full path, otherwise the
/// standard `mysql\data`. A server reporting anything else is another one.
pub(crate) fn expected_data_dir(root: &Path) -> String {
    let ini = std::fs::read_to_string(root.join("mysql/bin/my.ini")).unwrap_or_default();
    configured_data_dir(&ini)
        .filter(|p| Path::new(p).is_absolute())
        .unwrap_or_else(|| {
            root.join("mysql")
                .join("data")
                .to_string_lossy()
                .into_owned()
        })
}

fn configured_data_dir(ini: &str) -> Option<String> {
    let mut server = false;
    let mut found = None;
    for line in ini.lines().map(str::trim) {
        if line.starts_with('[') {
            let group = line.to_ascii_lowercase();
            server = ["[mysqld]", "[server]", "[mariadb]", "[mariadbd]"].contains(&group.as_str());
        } else if server && !line.starts_with(['#', ';']) {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim().eq_ignore_ascii_case("datadir") {
                    found = Some(
                        value
                            .split(['#', ';'])
                            .next()
                            .unwrap_or("")
                            .trim()
                            .trim_matches(['"', '\''])
                            .to_string(),
                    );
                }
            }
        }
    }
    found.filter(|v| !v.is_empty())
}

pub(crate) fn run_create(
    root: &Path,
    work: &Path,
    host: &str,
    port: u16,
    data_dir: &str,
    password: &str,
    statements: &[String],
) -> Result<()> {
    let path = artifact::work_path(
        work,
        &format!(
            "phpmyadmin-probes/create-{:016x}.php",
            rand::random::<u64>()
        ),
    )?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let guard = Cleanup(path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&guard.0)?;
    use std::io::Write;
    file.write_all(include_bytes!("storage_create.php"))?;
    drop(file);
    let input = serde_json::to_vec(
        &serde_json::json!({"host":host, "port":port, "data_dir":data_dir, "password":password, "statements":statements}),
    )?;
    if input.len() > 1024 * 1024 {
        return Err(blocked(
            "the approved schema creation exceeds the probe size limit",
        ));
    }
    let mut command = crate::platform::command(root.join("php/php.exe"));
    command
        .arg("-n")
        .arg("-d")
        .arg(format!("extension_dir={}", root.join("php/ext").display()))
        .args([
            "-d",
            "extension=mysqli",
            "-d",
            "display_errors=0",
            "-d",
            "log_errors=0",
            "-f",
        ])
        .arg(&guard.0)
        .env("PHP_INI_SCAN_DIR", "")
        .env_remove("MYSQL_PWD")
        .env_remove("XAMPP_TOOLBOX_DB_PASSWORD")
        .current_dir(guard.0.parent().unwrap());
    let result = storage::run_bounded(&mut command, input, std::time::Duration::from_secs(30))?;
    if result == b"wrong_server" {
        return Err(blocked(&format!(
            "the database answering on {host}:{port} is not this XAMPP's MariaDB (it doesn't report the data \
             folder {data_dir} and port {port} for a root login); no table was created. Stop the other \
             database server and start this install's MariaDB, then check storage again"
        )));
    }
    if result != b"ok" {
        return Err(blocked("missing-table creation did not complete; recheck storage before retrying. Existing schema/grants were not altered; no SQL or credentials were logged"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn creation_expects_the_installs_own_data_folder() {
        assert_eq!(
            configured_data_dir(
                "[client]\ndatadir=x\n[mysqld]\n# datadir=old\ndatadir = \"C:/x/mysql/data\" ; ok\n"
            )
            .as_deref(),
            Some("C:/x/mysql/data")
        );
        assert_eq!(configured_data_dir("[mysqld]\nport=3306\n"), None);
        let root =
            std::env::temp_dir().join(format!("xampp-pma-datadir-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
        // No my.ini, or a relative datadir: the standard folder.
        let standard = root
            .join("mysql")
            .join("data")
            .to_string_lossy()
            .into_owned();
        assert_eq!(expected_data_dir(&root), standard);
        std::fs::write(root.join("mysql/bin/my.ini"), "[mysqld]\ndatadir=data\n").unwrap();
        assert_eq!(expected_data_dir(&root), standard);
        std::fs::write(
            root.join("mysql/bin/my.ini"),
            "[mysqld]\ndatadir=\"E:/db/data\"\n",
        )
        .unwrap();
        assert_eq!(expected_data_dir(&root), "E:/db/data");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn selects_only_requested_creates_with_configured_identifiers_and_never_imports_alters_or_grants(
    ) {
        let config = Config::parse("<?php $cfg['Servers'][1]['pmadb']='customdb'; $cfg['Servers'][1]['bookmarktable']='custom`bookmark';").unwrap();
        let sql = "-- comment\nCREATE DATABASE phpmyadmin; USE phpmyadmin; CREATE TABLE IF NOT EXISTS `pma__bookmark` (id INT, label VARCHAR(20) DEFAULT 'a; /* x */ b'); ALTER TABLE pma__bookmark ADD extra INT; GRANT SELECT ON x TO y;";
        let result = create_statements(sql, &config, &["pma__bookmark".into()]).unwrap();
        assert_eq!(result.len(), 1);
        assert!(result[0].starts_with("CREATE TABLE IF NOT EXISTS `customdb`.`custom``bookmark`"));
        assert!(result[0].contains("'a; /* x */ b'"));
        assert!(!result[0].contains("ALTER") && !result[0].contains("GRANT"));
        assert!(create_statements(
            "CREATE TABLE pma__bookmark (id INT)",
            &config,
            &["pma__bookmark".into()]
        )
        .is_err());
        assert!(create_statements(
            "CREATE TABLE pma__bookmark(id INT); CREATE TABLE pma__bookmark(id INT);",
            &config,
            &["pma__bookmark".into()]
        )
        .is_err());
    }
}
