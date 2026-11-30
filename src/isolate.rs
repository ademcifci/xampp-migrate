use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};
use crate::manifest::WorkspaceLayout;
use crate::ports::assert_ports_free;
use crate::stage::staged_xampp_root;

/// Suffixes isolate appends when commenting out these Includes; also what
/// `production_config` matches to re-enable them.
pub(crate) const SSL_INCLUDE_DISABLED_NOTE: &str = "(disabled for isolated HTTP testing)";
pub(crate) const VHOSTS_INCLUDE_DISABLED_NOTE: &str = "(review first)";
/// Stock XAMPP includes `httpd-ajp.conf`, which hands `/examples` to a Tomcat
/// on port 8009. The test stack must not hand requests to another server, so
/// the include is switched off while testing and put back for production.
pub(crate) const AJP_INCLUDE_DISABLED_NOTE: &str = "(disabled for isolated testing: no proxying)";
pub(crate) const PHPMYADMIN_CONFIG: &str = "phpMyAdmin\\config.inc.php";
pub(crate) const PHPMYADMIN_ISOLATED_NOTE: &str = "xampp-toolbox isolated phpMyAdmin";

/// Pristine (pre-isolate) copies of the staged tree's config files, scoped
/// per staged version so re-staging a different version can never restore
/// another version's configs. `stage` clears it on every fresh extraction.
pub fn isolation_backup_dir(work_root: &Path, staged_version: &str) -> PathBuf {
    work_root
        .join("isolation-original-config")
        .join(staged_version)
}

pub(crate) const CONFIG_FILES: &[&str] = &[
    "apache\\conf\\httpd.conf",
    "apache\\conf\\extra\\httpd-ssl.conf",
    "apache\\conf\\extra\\httpd-xampp.conf",
    "apache\\conf\\extra\\httpd-autoindex.conf",
    "apache\\conf\\extra\\httpd-vhosts.conf",
    "mysql\\bin\\my.ini",
    "php\\php.ini",
    PHPMYADMIN_CONFIG,
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IsolateReport {
    pub created_at: chrono::DateTime<Utc>,
    pub staged_root: PathBuf,
    pub report_path: PathBuf,
    pub http_listen: String,
    pub mariadb_port: u16,
}

pub fn run_isolate(
    work_root: &Path,
    staged_version: &str,
    production_root: &Path,
) -> Result<IsolateReport> {
    crate::safety_io::separate(production_root, work_root)?;
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        work_root,
        "isolate the staged XAMPP tree",
    )?;
    let stage = staged_xampp_root(work_root, staged_version);
    let stage_canon =
        std::fs::canonicalize(&stage).map_err(|e| MigrateError::Other(e.to_string()))?;
    let prod_canon =
        std::fs::canonicalize(production_root).map_err(|e| MigrateError::Other(e.to_string()))?;
    if stage_canon == prod_canon {
        return Err(MigrateError::GateBlocked(
            "refusing to modify live installation (staged path equals production)".into(),
        ));
    }

    crate::stage::require_complete_stage(&stage)?;

    assert_ports_free(&[8080, 8443, 3307]).map_err(MigrateError::Other)?;

    if processes_under_tree(&stage)? {
        return Err(MigrateError::GateBlocked(
            "staged executables appear to be running; stop them before isolate".into(),
        ));
    }

    let layout = WorkspaceLayout::new(work_root.to_path_buf());
    let backup_dir = isolation_backup_dir(work_root, staged_version);
    std::fs::create_dir_all(&backup_dir)?;

    for rel in CONFIG_FILES {
        let from = stage.join(rel);
        let saved = backup_dir.join(rel);
        if from.is_file() {
            if let Some(parent) = saved.parent() {
                std::fs::create_dir_all(parent)?;
            }
            if !saved.is_file() {
                std::fs::copy(&from, &saved)?;
            }
        }
    }

    for rel in CONFIG_FILES {
        let from = backup_dir.join(rel);
        let to = stage.join(rel);
        if from.is_file() {
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&from, &to)?;
        }
    }

    overlay_production_apache_php_configs(&stage, production_root)?;

    for rel in CONFIG_FILES {
        let path = stage.join(rel);
        if path.is_file() {
            rewrite_xampp_paths(&path, production_root, &stage)?;
        }
    }

    let httpd_conf = stage.join("apache\\conf\\httpd.conf");
    patch_httpd_conf(&httpd_conf, &stage)?;
    patch_my_ini(&stage.join("mysql\\bin\\my.ini"))?;
    isolate_phpmyadmin(&stage, &backup_dir)?;
    // Into a file whose pristine copy was saved above, so production's
    // configs (rebuilt from those copies) never get this block.
    let xampp_conf_rel = "apache\\conf\\extra\\httpd-xampp.conf";
    let lock_target =
        if stage.join(xampp_conf_rel).is_file() && backup_dir.join(xampp_conf_rel).is_file() {
            stage.join(xampp_conf_rel)
        } else {
            httpd_conf.clone()
        };
    lock_php_auto_includes(&lock_target)?;

    // Belt-and-suspenders: the generic root rewrite above should already
    // have moved `DocumentRoot` inside the stage, but a vendor build whose
    // default value this tool doesn't recognize would otherwise surface as
    // a confusing "outside the stage" smoke-test failure minutes later,
    // after the site copy and DB import already ran. Catch it here instead,
    // while it's still cheap to fail loudly.
    let doc_root = crate::apache_smoke::document_root_from_httpd(&httpd_conf, &stage);
    if !crate::apache_smoke::document_root_inside_stage(&doc_root, &stage) {
        return Err(MigrateError::GateBlocked(format!(
            "isolation left DocumentRoot ({}) outside the staged tree ({}); the vendor httpd.conf may use \
             a path this tool doesn't recognize. Edit DocumentRoot (and its matching <Directory> block) in {} \
             to point inside the staged tree, then resume.",
            doc_root.display(),
            stage.display(),
            httpd_conf.display()
        )));
    }

    crate::jobs::report_progress("Aligning PHP DLL preloads for the test Apache");
    let preloads = crate::apache_php_preload::apply(&stage)?;
    if !preloads.is_empty() {
        crate::jobs::report_progress(&format!(
            "Apache will preload from PHP's folder: {}",
            preloads.join(", ")
        ));
    }

    require_isolated_stage(&stage)?;

    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let report_path = layout
        .reports
        .join(format!("Isolate-{stamp}"))
        .join("isolate-report.json");
    if let Some(parent) = report_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let report = IsolateReport {
        created_at: Utc::now(),
        staged_root: stage.clone(),
        report_path: report_path.clone(),
        http_listen: "127.0.0.1:8080".into(),
        mariadb_port: 3307,
    };
    crate::safety_io::atomic_write(
        &report_path,
        serde_json::to_string_pretty(&report)?.as_bytes(),
    )?;
    Ok(report)
}

/// What in the staged test stack would still read, run or write outside
/// it: the same checks a PHP test instance gets, applied to the stage's
/// Apache configuration (every `Include` followed; only 127.0.0.1:8080 may
/// be listened on) and `php.ini`. Production's `httpd-xampp.conf` and
/// `php.ini` are overlaid onto the stage, and only references to known
/// XAMPP roots are rewritten, so an `Alias`, log, `session.save_path` or
/// `auto_prepend_file` somewhere else would otherwise stay live.
pub(crate) fn stage_isolation_problems(stage: &Path) -> Vec<String> {
    let mut problems = stage_config_problems(stage);
    problems.extend(stage_htaccess_problems(stage));
    problems
}

/// [`stage_isolation_problems`] from the stage's Apache configuration and
/// `php.ini`.
fn stage_config_problems(stage: &Path) -> Vec<String> {
    let allowed = vec!["127.0.0.1:8080".to_string()];
    let mut problems = match crate::php_update::test_instance::isolation_problems(
        &stage.join("apache"),
        stage,
        &allowed,
        &|line: &str| line.to_string(),
    ) {
        Ok(found) => found,
        Err(e) => vec![format!(
            "the staged Apache configuration can't be checked: {e}"
        )],
    };
    // An ANSI (Windows-1252) php.ini is read as such, not refused.
    let ini = stage.join("php").join("php.ini");
    if ini.is_file() {
        match crate::error::read_text_file(&ini) {
            Ok((text, _)) => problems.extend(crate::php_update::test_instance::php_ini_problems(
                &text, stage,
            )),
            Err(e) => problems.push(format!("the staged php.ini can't be read: {e}")),
        }
    }
    problems
}

/// Every `.htaccess` the test Apache would serve from: the staged `htdocs`,
/// and the `DocumentRoot` when it is another folder inside the stage (one
/// outside the stage is refused on its own). A site copied in for testing
/// keeps its `.htaccess`, whose `php_value` lines apply under mod_php.
fn stage_htaccess_problems(stage: &Path) -> Vec<String> {
    let htdocs = stage.join("htdocs");
    let mut roots = vec![htdocs.clone()];
    let doc_root = crate::apache_smoke::document_root_from_httpd(
        &stage.join("apache").join("conf").join("httpd.conf"),
        stage,
    );
    if crate::apache_smoke::document_root_inside_stage(&doc_root, stage)
        && !crate::apache_smoke::document_root_inside_stage(&doc_root, &htdocs)
        && !crate::apache_smoke::document_root_inside_stage(&htdocs, &doc_root)
    {
        roots.push(doc_root);
    }
    roots
        .iter()
        .flat_map(|root| crate::php_update::test_instance::htaccess_problems(root, root, stage))
        .collect()
}

/// Refuses (before anything is started or written) while the test stack
/// could still reach live resources.
pub(crate) fn require_isolated_stage(stage: &Path) -> Result<()> {
    let config = stage_config_problems(stage);
    let htaccess = stage_htaccess_problems(stage);
    if config.is_empty() && htaccess.is_empty() {
        return Ok(());
    }
    let mut parts = Vec::new();
    if !config.is_empty() {
        parts.push(format!(
            "the test stack would still reach outside itself: {}. These come from your current \
             httpd-xampp.conf / php.ini (production is never edited): point them inside XAMPP, or remove \
             them, then prepare again",
            config.join("; ")
        ));
    }
    if !htaccess.is_empty() {
        parts.push(format!(
            "the test stack would still reach outside itself through a site's .htaccess: {}. Each is \
             the test copy's own file (production's is never edited). Open it, and delete that line \
             or point it at the same file inside the test copy, then try again. Wordfence's \
             \"Extended Protection\" adds an auto_prepend_file line like this; without it the test \
             copy simply runs without Wordfence's firewall",
            htaccess.join("; ")
        ));
    }
    Err(MigrateError::GateBlocked(format!(
        "{}. Nothing was started",
        parts.join(". ")
    )))
}

/// Keep the vendor PHP intact in the versioned backup and load it from a
/// generated wrapper. This handles closing tags and early `return` without
/// editing PHP expressions or accidentally emitting source/secret values.
pub(crate) fn isolate_phpmyadmin(stage: &Path, backup_dir: &Path) -> Result<()> {
    let original = backup_dir.join(PHPMYADMIN_CONFIG);
    if !original.is_file() {
        return Ok(());
    }
    let path = std::path::absolute(&original)?
        .to_string_lossy()
        .replace('\\', "/")
        .replace('\'', "\\'");
    let wrapper = format!(
        r#"<?php
// {PHPMYADMIN_ISOLATED_NOTE}; never promote this wrapper.
require '{path}';
$cfg['AllowArbitraryServer'] = false;
foreach (array_keys($cfg['Servers'] ?? []) as $serverId) {{
    $cfg['Servers'][$serverId]['host'] = '127.0.0.1';
    $cfg['Servers'][$serverId]['port'] = '3307';
    $cfg['Servers'][$serverId]['connect_type'] = 'tcp';
    $cfg['Servers'][$serverId]['socket'] = '';
    $cfg['Servers'][$serverId]['controlhost'] = '127.0.0.1';
    $cfg['Servers'][$serverId]['controlport'] = '3307';
}}
unset($serverId);
"#
    );
    crate::safety_io::atomic_write(&stage.join(PHPMYADMIN_CONFIG), wrapper.as_bytes())?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidateReport {
    pub passed: bool,
    pub problems: Vec<String>,
    pub apache_syntax_output: Vec<String>,
    pub report_path: PathBuf,
}

pub fn run_validate(
    work_root: &Path,
    staged_version: &str,
    production_root: &Path,
) -> Result<ValidateReport> {
    let _operation = crate::work_root_guard::assert_independent_work_root_access(
        work_root,
        "validate the staged XAMPP tree",
    )?;
    let stage = staged_xampp_root(work_root, staged_version);
    let httpd_conf = stage.join("apache\\conf\\httpd.conf");
    let my_conf = stage.join("mysql\\bin\\my.ini");

    let mut problems = Vec::new();
    let stage_fwd = stage.to_string_lossy().replace('\\', "/");
    for rel in CONFIG_FILES {
        let file = stage.join(rel);
        if !file.is_file() {
            continue;
        }
        let text = match crate::error::read_text_file(&file) {
            Ok((text, _)) => text,
            Err(e) => {
                problems.push(format!(
                    "{} can't be read to check its paths: {e}",
                    file.display()
                ));
                continue;
            }
        };
        // Production (either slash style), any other known install root, or
        // a drive-relative `\xampp\...` that resolves on the current drive.
        let foreign =
            crate::path_rewrite::foreign_root_references(&text, Some(production_root), &stage_fwd);
        if !foreign.is_empty() {
            problems.push(format!(
                "{} still references paths outside the staged tree: {}",
                file.display(),
                foreign.join(", ")
            ));
        }
    }

    problems.extend(stage_isolation_problems(&stage));

    let apache_text = match crate::error::read_text_file(&httpd_conf) {
        Ok((text, _)) => Some(text),
        Err(e) => {
            problems.push(format!("can't read Apache config: {e}"));
            None
        }
    };
    let mysql_text = match crate::error::read_text_file(&my_conf) {
        Ok((text, _)) => Some(text),
        Err(e) => {
            problems.push(format!("can't read MariaDB config: {e}"));
            None
        }
    };
    // An unreadable file already has its own problem above; don't add a
    // misleading "not found" on top of it.
    if let Some(apache_text) = &apache_text {
        if !apache_text.contains("Listen 127.0.0.1:8080") {
            problems.push("Apache Listen 127.0.0.1:8080 not found".into());
        }
        let expected_root = stage.join("apache").to_string_lossy().replace('\\', "/");
        if !apache_text.contains(&format!("ServerRoot \"{}\"", expected_root)) {
            problems.push("Apache ServerRoot does not match staged apache directory".into());
        }
    }
    if let Some(mysql_text) = &mysql_text {
        if !Regex::new(r"(?m)^\s*port\s*=\s*3307\s*$")
            .unwrap()
            .is_match(mysql_text)
        {
            problems.push("MariaDB port=3307 not found in my.ini".into());
        }
        if !Regex::new(r"(?mi)^\s*bind-address\s*=\s*127\.0\.0\.1\s*$")
            .unwrap()
            .is_match(mysql_text)
        {
            problems.push(
                "MariaDB bind-address=127.0.0.1 not found (active, uncommented) in my.ini".into(),
            );
        }
    }

    let syntax = apache_config_test(&stage, &httpd_conf);
    let mut apache_syntax_output = Vec::new();
    match syntax {
        Ok((code, lines)) => {
            apache_syntax_output = lines;
            if code != 0 {
                problems.push(format!("httpd -t exit code {}", code));
            }
        }
        Err(e) => problems.push(format!("httpd -t failed: {e}")),
    }

    let passed = problems.is_empty();
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let report_path = WorkspaceLayout::new(work_root.to_path_buf())
        .reports
        .join(format!("Validate-{stamp}"))
        .join("validate-report.json");

    if let Some(parent) = report_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let report = ValidateReport {
        passed,
        problems,
        apache_syntax_output,
        report_path,
    };
    crate::safety_io::atomic_write(
        &report.report_path,
        serde_json::to_string_pretty(&report)?.as_bytes(),
    )?;
    if !passed {
        return Err(MigrateError::GateBlocked(
            "validation failed; see validate report".into(),
        ));
    }
    Ok(report)
}

/// Production's PHP settings for the isolated test stack (extensions, paths),
/// rewritten to the staged tree next.
fn overlay_production_apache_php_configs(stage: &Path, production_root: &Path) -> Result<()> {
    for rel in ["php\\php.ini", "apache\\conf\\extra\\httpd-xampp.conf"] {
        let src = production_root.join(rel);
        let dest = stage.join(rel);
        if !src.is_file() {
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&src, &dest).map_err(|e| {
            MigrateError::Other(format!(
                "couldn't copy {} for the test stack: {e}",
                src.display()
            ))
        })?;
    }
    Ok(())
}

pub(crate) fn rewrite_xampp_paths(path: &Path, old_root: &Path, new_root: &Path) -> Result<()> {
    let (content, enc) = crate::error::read_text_file(path)?;
    let new_fwd = new_root.to_string_lossy().replace('\\', "/");
    let (out, _substitutions) =
        crate::path_rewrite::rewrite_known_roots(&content, Some(old_root), &new_fwd);
    let out = crate::path_rewrite::rewrite_stock_drive_relative_root(&out, &new_fwd);
    crate::safety_io::atomic_write(path, &enc.encode(&out)?)
        .map_err(|e| MigrateError::io_at(path, &e))?;
    Ok(())
}

pub(crate) fn patch_httpd_conf(path: &Path, stage: &Path) -> Result<()> {
    let (text, enc) = crate::error::read_text_file(path)?;
    let apache_root = stage.join("apache").to_string_lossy().replace('\\', "/");

    let mut out = text;
    let srv = Regex::new(r"(?m)^[ \t]*Define[ \t]+SRVROOT[ \t]+[^\r\n]+(\r?)$").unwrap();
    let root = Regex::new(r"(?m)^[ \t]*ServerRoot[ \t]+[^\r\n]+(\r?)$").unwrap();
    let listen = Regex::new(r"(?m)^\s*Listen\s+80\s*$").unwrap();
    let server_name = Regex::new(r"(?m)^\s*ServerName\s+localhost:80\s*$").unwrap();
    let ssl_inc = Regex::new(r"(?m)^\s*Include\s+conf/extra/httpd-ssl\.conf\s*$").unwrap();
    let vhost_inc = Regex::new(r"(?m)^\s*Include\s+conf/extra/httpd-vhosts\.conf\s*$").unwrap();
    let ajp_inc =
        Regex::new(r#"(?m)^[ \t]*Include[ \t]+"?conf/extra/httpd-ajp\.conf"?[ \t]*(\r?)$"#)
            .unwrap();

    out = srv
        .replace_all(&out, |c: &regex::Captures| {
            format!("Define SRVROOT \"{}\"{}", apache_root, &c[1])
        })
        .to_string();
    out = root
        .replace_all(&out, |c: &regex::Captures| {
            format!("ServerRoot \"{}\"{}", apache_root, &c[1])
        })
        .to_string();
    out = listen
        .replace_all(&out, "Listen 127.0.0.1:8080")
        .to_string();
    out = server_name
        .replace_all(&out, "ServerName localhost:8080")
        .to_string();
    out = ssl_inc
        .replace_all(
            &out,
            format!("# Include conf/extra/httpd-ssl.conf  {SSL_INCLUDE_DISABLED_NOTE}"),
        )
        .to_string();
    out = vhost_inc
        .replace_all(
            &out,
            format!("# Include conf/extra/httpd-vhosts.conf  {VHOSTS_INCLUDE_DISABLED_NOTE}"),
        )
        .to_string();

    out = ajp_inc
        .replace_all(
            &out,
            format!("# Include \"conf/extra/httpd-ajp.conf\"  {AJP_INCLUDE_DISABLED_NOTE}${{1}}"),
        )
        .to_string();

    crate::safety_io::atomic_write(path, &enc.encode(&out)?)
        .map_err(|e| MigrateError::io_at(path, &e))?;
    Ok(())
}

/// First line of the block [`lock_php_auto_includes`] appends.
pub(crate) const PHP_AUTO_INCLUDES_LOCKED_NOTE: &str =
    "# xampp-toolbox isolated test stack: no auto_prepend_file / auto_append_file";

/// Appends to `path` (the stage's `httpd-xampp.conf`, which loads mod_php)
/// a block that sets `auto_prepend_file` and `auto_append_file` to `none`
/// with `php_admin_value`, which a site's `.htaccess` can't override. A
/// copied site's `php_value auto_prepend_file` (Wordfence's "Extended
/// Protection" names production's `wordfence-waf.php`) then runs nothing.
/// One `<IfModule>` per mod_php name (PHP 8, 7, 5), so Apache starts
/// whichever is loaded, or none. Keeps the file's encoding and line endings;
/// a second call changes nothing.
pub(crate) fn lock_php_auto_includes(path: &Path) -> Result<()> {
    let (text, enc) = crate::error::read_text_file(path)?;
    if text.contains(PHP_AUTO_INCLUDES_LOCKED_NOTE) {
        return Ok(());
    }
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = text;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str(eol);
    }
    out.push_str(PHP_AUTO_INCLUDES_LOCKED_NOTE);
    out.push_str(eol);
    out.push_str(
        "# (a site's .htaccess can't override php_admin_value; production keeps its own file)",
    );
    out.push_str(eol);
    for module in ["php_module", "php7_module", "php5_module"] {
        out.push_str(&format!("<IfModule {module}>{eol}"));
        out.push_str(&format!("    php_admin_value auto_prepend_file none{eol}"));
        out.push_str(&format!("    php_admin_value auto_append_file none{eol}"));
        out.push_str(&format!("</IfModule>{eol}"));
    }
    crate::safety_io::atomic_write(path, &enc.encode(&out)?)
        .map_err(|e| MigrateError::io_at(path, &e))?;
    Ok(())
}

pub(crate) fn patch_my_ini(path: &Path) -> Result<()> {
    let (text, enc) = crate::error::read_text_file(path)?;
    let out = patch_my_ini_text(&text)?;
    crate::safety_io::atomic_write(path, &enc.encode(&out)?)
        .map_err(|e| MigrateError::io_at(path, &e))?;
    Ok(())
}

fn patch_my_ini_text(text: &str) -> Result<String> {
    let port = Regex::new(r"(?m)^(\s*port\s*=\s*)3306[ \t]*(\r?)$").unwrap();
    let text = port.replace_all(text, "${1}3307${2}").to_string();

    // Stock XAMPP ships bind-address commented out (e.g. `# bind-address="127.0.0.1"`,
    // `# bind-address = ::1`), so a regex anchored on an active directive never
    // matches it. Strip every bind-address line — commented or not, so we don't
    // end up with a stray duplicate directive — then insert exactly one active
    // line right after [mysqld] to force the isolated test instance to loopback.
    let bind_line = Regex::new(r"(?mi)^[ \t]*#?[ \t]*bind-address\s*=.*\r?\n?").unwrap();
    let text = bind_line.replace_all(&text, "").to_string();

    // MariaDB's server also reads [server] and [mariadb], so a my.ini with
    // only those still gets the directive (first match of the best section).
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let cr = if eol == "\r\n" { "\r" } else { "" };
    for section in ["mysqld", "server", "mariadb"] {
        let header = Regex::new(&format!(r"(?m)^\[{section}\][ \t]*\r?$")).unwrap();
        if let Some(m) = header.find(&text) {
            // The match ends before the line's `\n`; the new line goes in
            // between, using the file's own line ending.
            let head = text[..m.end()].trim_end_matches('\r');
            let rest = &text[m.end()..];
            let tail_cr = if rest.is_empty() { "" } else { cr };
            return Ok(format!(
                "{head}{eol}bind-address = 127.0.0.1{tail_cr}{rest}"
            ));
        }
    }
    Err(MigrateError::Other(
        "my.ini has no [mysqld], [server] or [mariadb] section; cannot set bind-address".into(),
    ))
}

fn apache_config_test(stage: &Path, httpd_conf: &Path) -> Result<(i32, Vec<String>)> {
    let httpd = stage.join("apache\\bin\\httpd.exe");
    let apache_dir = stage.join("apache");
    let output = crate::platform::output_with_timeout(
        crate::platform::command(&httpd).args([
            "-d",
            &apache_dir.to_string_lossy(),
            "-f",
            &httpd_conf.to_string_lossy(),
            "-t",
        ]),
        crate::platform::SHORT_TIMEOUT,
    )
    .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<String> = (stdout.lines().chain(stderr.lines()))
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .collect();
    Ok((output.status.code().unwrap_or(-1), lines))
}

fn processes_under_tree(root: &Path) -> Result<bool> {
    let root_canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut root_str = root_canon.to_string_lossy().to_lowercase();
    if let Some(stripped) = root_str.strip_prefix(r"\\?\") {
        root_str = stripped.to_string();
    }
    let root_str = format!("{}\\", root_str.trim_end_matches('\\'));
    let output = crate::platform::output_with_timeout(
        &mut crate::platform::powershell(
            "Get-CimInstance Win32_Process | Select-Object -ExpandProperty ExecutablePath",
        ),
        crate::platform::PROBE_TIMEOUT,
    )
    .map_err(|e| MigrateError::ToolMissing(e.to_string()))?;
    if !output.status.success() {
        return Err(MigrateError::Other(
            "failed to enumerate running processes".into(),
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text.lines().any(|line| {
        let l = line.trim().to_lowercase();
        !l.is_empty() && l.starts_with(&root_str)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The VM's test stack kept `DocumentRoot "/xampp/htdocs"` from the stock
    /// 8.2.0 ZIP, which Windows resolves on the current drive: production.
    #[test]
    fn stock_forward_slash_roots_are_moved_into_the_stage() {
        let base =
            std::env::temp_dir().join(format!("xampp-iso-root-{:016x}", rand::random::<u64>()));
        let stage = base.join("stage");
        std::fs::create_dir_all(stage.join("apache/conf")).unwrap();
        let conf = stage.join("apache/conf/httpd.conf");
        let stock = [
            "Define SRVROOT \"/xampp/apache\"",
            "DocumentRoot \"/xampp/htdocs\"",
            "<Directory \"/xampp/htdocs\">",
            "ScriptAlias /cgi-bin/ \"/xampp/cgi-bin/\"",
            "Alias /xampp \"/xampp/htdocs/xampp\"",
            "<Location /xampp>",
            "",
        ]
        .join("\r\n");
        std::fs::write(&conf, stock).unwrap();
        let production = std::path::Path::new("C:\\xampp");
        rewrite_xampp_paths(&conf, production, &stage).unwrap();
        patch_httpd_conf(&conf, &stage).unwrap();
        let text = std::fs::read_to_string(&conf).unwrap();
        let doc_root = crate::apache_smoke::document_root_from_httpd(&conf, &stage);
        assert!(
            crate::apache_smoke::document_root_inside_stage(&doc_root, &stage),
            "DocumentRoot {} escaped the stage:\n{text}",
            doc_root.display()
        );
        assert!(
            !text.contains("\"/xampp/htdocs\"") && !text.contains("\"/xampp/cgi-bin"),
            "{text}"
        );
        // URL paths are not folders.
        assert!(text.contains("Alias /xampp \""), "{text}");
        assert!(text.contains("<Location /xampp>"), "{text}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[ignore = "requires XAMPP_TOOLBOX_TEST_PHP_EXE; runs PHP -n on synthetic config only, no web server or DB"]
    fn phpmyadmin_wrapper_evaluates_all_server_and_control_endpoints_in_php() {
        let php =
            std::env::var_os("XAMPP_TOOLBOX_TEST_PHP_EXE").expect("set XAMPP_TOOLBOX_TEST_PHP_EXE");
        let base =
            std::env::temp_dir().join(format!("xampp-pma-runtime-{:016x}", rand::random::<u64>()));
        let stage = base.join("stage");
        // Include a quote in the backup path to exercise PHP literal escaping.
        let backup = base.join("original's configs");
        std::fs::create_dir_all(stage.join("phpMyAdmin")).unwrap();
        std::fs::create_dir_all(backup.join("phpMyAdmin")).unwrap();
        for ending in ["\n?>", "\nreturn;\n"] {
            let original = format!(
                r#"<?php
$cfg['AllowArbitraryServer'] = true;
$cfg['Servers'][1] = ['host' => 'production.invalid', 'port' => '3306', 'socket' => 'production.sock', 'controlhost' => 'other.invalid', 'controlport' => '3306'];
$cfg['Servers'][2] = $cfg['Servers'][1];
{ending}"#
            );
            std::fs::write(backup.join(PHPMYADMIN_CONFIG), &original).unwrap();
            isolate_phpmyadmin(&stage, &backup).unwrap();
            let probe = stage.join("phpMyAdmin/probe.php");
            std::fs::write(
                &probe,
                "<?php require __DIR__ . '/config.inc.php'; echo json_encode($cfg);",
            )
            .unwrap();
            let out = crate::platform::command(&php)
                .arg("-n")
                .arg("-f")
                .arg(&probe)
                .current_dir(&base)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let cfg: serde_json::Value = serde_json::from_slice(&out.stdout)
                .expect("PHP must emit only JSON, without source text or notices");
            assert_eq!(cfg["AllowArbitraryServer"], false);
            for id in ["1", "2"] {
                for (key, expected) in [
                    ("host", "127.0.0.1"),
                    ("port", "3307"),
                    ("controlhost", "127.0.0.1"),
                    ("controlport", "3307"),
                    ("socket", ""),
                    ("connect_type", "tcp"),
                ] {
                    assert_eq!(cfg["Servers"][id][key], expected);
                }
            }
            assert_eq!(
                std::fs::read_to_string(backup.join(PHPMYADMIN_CONFIG)).unwrap(),
                original
            );
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn phpmyadmin_isolation_stays_out_of_promotion_and_config_packages() {
        let base = std::env::temp_dir().join(format!(
            "xampp-pma-isolation-{:016x}",
            rand::random::<u64>()
        ));
        let work = base.join("work");
        let production = base.join("production");
        let stage = staged_xampp_root(&work, "fixture");
        let backup = isolation_backup_dir(&work, "fixture");
        let preview = base.join("preview");
        let stock = "<?php\n$cfg['Servers'][1]['host'] = 'localhost';\n$cfg['Servers'][1]['auth_type'] = 'config';\n?>";
        let custom = "<?php\n$cfg['Servers'][1]['auth_type'] = 'cookie';\n$cfg['blowfish_secret'] = 'synthetic secret';\n$cfg['Servers'][1]['controlpass'] = 'synthetic password';\n";
        for root in [&stage, &backup, &production] {
            std::fs::create_dir_all(root.join("phpMyAdmin")).unwrap();
        }
        std::fs::write(backup.join(PHPMYADMIN_CONFIG), stock).unwrap();
        std::fs::write(production.join(PHPMYADMIN_CONFIG), custom).unwrap();
        isolate_phpmyadmin(&stage, &backup).unwrap();
        let isolated = std::fs::read_to_string(stage.join(PHPMYADMIN_CONFIG)).unwrap();
        assert!(isolated.contains("['host'] = '127.0.0.1'"));
        assert!(isolated.contains("['port'] = '3307'"));
        assert!(isolated.contains("['controlport'] = '3307'"));
        crate::production_config::write_production_configs(&work, "fixture", &preview, &production)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(preview.join(PHPMYADMIN_CONFIG)).unwrap(),
            stock
        );
        let package =
            crate::config_pack::build_config_package(crate::config_pack::ConfigPackageOptions {
                work_root: work.clone(),
                staged_version: "fixture".into(),
                target_xampp_root: production.to_string_lossy().into_owned(),
            })
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(package.package_dir.join(PHPMYADMIN_CONFIG)).unwrap(),
            stock
        );
        let copied = crate::config_diff::carry_over(&production, &preview).unwrap();
        assert!(copied.iter().any(|p| p == "phpMyAdmin/config.inc.php"));
        assert_eq!(
            std::fs::read_to_string(preview.join(PHPMYADMIN_CONFIG)).unwrap(),
            custom
        );
        let report =
            serde_json::to_string(&crate::config_diff::compare(&production, &preview)).unwrap();
        assert!(!report.contains("synthetic secret"));
        assert!(!report.contains("synthetic password"));
        // Re-isolating is deterministic and leaves the saved vendor file intact.
        isolate_phpmyadmin(&stage, &backup).unwrap();
        assert_eq!(
            std::fs::read_to_string(stage.join(PHPMYADMIN_CONFIG)).unwrap(),
            isolated
        );
        assert_eq!(
            std::fs::read_to_string(backup.join(PHPMYADMIN_CONFIG)).unwrap(),
            stock
        );
        std::fs::remove_file(backup.join(PHPMYADMIN_CONFIG)).unwrap();
        assert!(crate::production_config::write_production_configs(
            &work,
            "fixture",
            &preview,
            &production
        )
        .is_err());
        assert!(crate::config_pack::build_config_package(
            crate::config_pack::ConfigPackageOptions {
                work_root: work,
                staged_version: "fixture".into(),
                target_xampp_root: production.to_string_lossy().into_owned(),
            }
        )
        .is_err());
        std::fs::remove_dir_all(base).unwrap();
    }

    // Verbatim shape of a real stock XAMPP my.ini: bind-address is shipped
    // commented out, in two variants (IPv4 and IPv6), under [mysqld].
    const STOCK_MY_INI: &str = "[client]\r\nport            = 3306\r\nsocket          = \"D:/xampp/mysql/mysql.sock\"\r\n\r\n[mysqld]\r\nport= 3306\r\nsocket = \"D:/xampp/mysql/mysql.sock\"\r\n# bind-address=\"127.0.0.1\" \r\n# bind-address = ::1          # for ipv6\r\ndatadir = \"D:/xampp/mysql/data\"\r\n";

    #[test]
    fn my_ini_patch_uses_the_files_line_ending_and_accepts_mariadb_sections() {
        let lf = patch_my_ini_text("[mysqld]\nport=3306\n").unwrap();
        assert_eq!(lf, "[mysqld]\nbind-address = 127.0.0.1\nport=3307\n");
        let mariadb = patch_my_ini_text("[client]\r\nport=3306\r\n[mariadb]\r\nx=1\r\n").unwrap();
        assert!(
            mariadb.contains("[mariadb]\r\nbind-address = 127.0.0.1\r\nx=1\r\n"),
            "{mariadb}"
        );
        assert!(!mariadb.replace("\r\n", "").contains('\n'));
        let none = patch_my_ini_text("[client]\nport=3306\n")
            .unwrap_err()
            .to_string();
        assert!(none.contains("[mysqld]"), "{none}");
    }

    #[test]
    fn dollar_in_a_path_and_ansi_configs_survive_isolation_patches() {
        let dir = std::env::temp_dir().join(format!("isolate-ansi-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let conf = dir.join("httpd.conf");
        std::fs::write(&conf, b"# caf\xE9\r\nDefine SRVROOT \"C:/xampp/apache\"\r\nServerRoot \"C:/xampp/apache\"\r\n").unwrap();
        let stage = dir.join("Work$data").join("stage");
        patch_httpd_conf(&conf, &stage).unwrap();
        let bytes = std::fs::read(&conf).unwrap();
        let expected_root = stage.join("apache").to_string_lossy().replace('\\', "/");
        let expected = format!(
            "# caf\u{e9}\r\nDefine SRVROOT \"{expected_root}\"\r\nServerRoot \"{expected_root}\"\r\n"
        );
        let want: Vec<u8> = expected.chars().map(|c| c as u32 as u8).collect();
        assert_eq!(bytes, want);
        // A non-text-clean read error names the file.
        let missing = dir.join("nope.ini");
        let err = patch_my_ini(&missing).unwrap_err().to_string();
        assert!(err.contains("nope.ini"), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn activates_bind_address_despite_commented_stock_lines() {
        let out = patch_my_ini_text(STOCK_MY_INI).unwrap();
        assert_eq!(
            out.matches("bind-address").count(),
            1,
            "expected exactly one bind-address line, got:\n{out}"
        );
        assert!(out.contains("[mysqld]\r\nbind-address = 127.0.0.1"));
        assert!(!out.to_lowercase().contains("# bind-address"));
    }

    #[test]
    fn still_rewrites_port_despite_whitespace_variants() {
        let out = patch_my_ini_text(STOCK_MY_INI).unwrap();
        assert!(out.contains("port            = 3307"));
        assert!(out.contains("port= 3307"));
    }

    #[test]
    fn errors_when_mysqld_section_missing() {
        assert!(patch_my_ini_text("port=3306\r\n").is_err());
    }

    /// Qualification against real config files, which the hand-written
    /// fixtures can't stand in for. Reads the install named by
    /// `XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT` (read only: files are copied out,
    /// nothing in it is written). The staged tree is built from the vendor's
    /// files when `XAMPP_TOOLBOX_TEST_VENDOR_XAMPP_ROOT` names an extracted
    /// vendor `xampp` folder (its config files are enough), as a real upgrade
    /// stages; otherwise from the install's own. The copy goes through the
    /// transforms `run_isolate` applies and the isolation check must find
    /// nothing: a stock install must never be refused its own test stack.
    ///
    /// With a vendor tree it then follows the configs to what would be
    /// promoted: production's configs put back (nothing of the test stack
    /// left in them), and what the review page would offer to carry, with
    /// every setting that can be carried carried.
    #[test]
    #[ignore = "needs XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT (a real install, read only)"]
    fn a_real_installs_own_configs_pass_the_isolation_check_once_isolated() {
        let real = PathBuf::from(
            std::env::var_os("XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT")
                .expect("set XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT to a real XAMPP folder"),
        );
        let vendor = std::env::var_os("XAMPP_TOOLBOX_TEST_VENDOR_XAMPP_ROOT").map(PathBuf::from);
        let base =
            std::env::temp_dir().join(format!("xampp-iso-real-{:016x}", rand::random::<u64>()));
        let stage = base.join("staged").join("xampp-9.9.9").join("xampp");
        let copy_files = |from: &Path, to: &Path| {
            for entry in walkdir::WalkDir::new(from) {
                let entry = entry.unwrap();
                if entry.file_type().is_file() {
                    let dest = to.join(entry.path().strip_prefix(from).unwrap());
                    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                    std::fs::copy(entry.path(), &dest).unwrap();
                }
            }
        };
        match &vendor {
            Some(vendor) => copy_files(vendor, &stage),
            None => {
                copy_files(
                    &real.join("apache").join("conf"),
                    &stage.join("apache").join("conf"),
                );
                for rel in ["php\\php.ini", "mysql\\bin\\my.ini"] {
                    let to = stage.join(rel);
                    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                    std::fs::copy(real.join(rel), &to).unwrap();
                }
            }
        }

        overlay_production_apache_php_configs(&stage, &real).unwrap();
        for rel in CONFIG_FILES {
            let path = stage.join(rel);
            if path.is_file() {
                rewrite_xampp_paths(&path, &real, &stage).unwrap();
            }
        }
        patch_httpd_conf(&stage.join("apache\\conf\\httpd.conf"), &stage).unwrap();
        patch_my_ini(&stage.join("mysql\\bin\\my.ini")).unwrap();

        let problems = stage_isolation_problems(&stage);
        if vendor.is_none() || !problems.is_empty() {
            let _ = std::fs::remove_dir_all(&base);
            assert!(problems.is_empty(), "{}", problems.join("\n"));
            return;
        }

        // What would be promoted: the staged tree with production's configs.
        let preview = base.join("preview");
        copy_files(&stage, &preview);
        for rel in CONFIG_FILES {
            let path = stage.join(rel);
            if let Ok(text) = std::fs::read_to_string(&path) {
                let out = crate::production_config::to_production_config(rel, &text, &stage, &real);
                std::fs::write(preview.join(rel), out).unwrap();
            }
        }
        let work = base.join("work");
        let left = crate::production_config::production_config_problems(&preview, &work);
        assert!(
            left.is_empty(),
            "the promoted configs still carry the test stack: {}",
            left.join("\n")
        );
        let httpd = std::fs::read_to_string(preview.join("apache\\conf\\httpd.conf")).unwrap();
        assert!(
            httpd
                .lines()
                .any(|l| l.trim() == "Include \"conf/extra/httpd-ajp.conf\""),
            "the Tomcat connector include is back for production"
        );
        assert!(
            crate::cutover_wizard::data_format_mismatch(&real, &preview).is_none(),
            "{:?}",
            crate::cutover_wizard::data_format_mismatch(&real, &preview)
        );

        // What the review page would offer, and carrying every setting that
        // can be carried (files and folders are left: this preview is only
        // the vendor's config files, so nearly everything else would count).
        use crate::carry_forward::{assemble, plan, save_decisions, Choice, Decisions, Kind};
        let is_setting = |k: Kind| !matches!(k, Kind::Content | Kind::ReplacedFile);
        let offered = plan(&real, &preview).unwrap();
        let unreadable: Vec<&str> = offered
            .iter()
            .filter(|c| c.id.ends_with("|unreadable"))
            .map(|c| c.title.as_str())
            .collect();
        assert!(unreadable.is_empty(), "{unreadable:#?}");
        for c in offered.iter().filter(|c| is_setting(c.kind)) {
            eprintln!(
                "{} {}{}",
                if c.carryable { "carry " } else { "LEAVE " },
                c.title,
                c.why_not
                    .as_ref()
                    .map(|w| format!("  [{w}]"))
                    .unwrap_or_default()
            );
        }
        let decisions = Decisions {
            carry_mailpit_messages: false,
            choices: offered
                .iter()
                .filter(|c| c.carryable && is_setting(c.kind))
                .map(|c| (c.id.clone(), Choice::Carry))
                .collect(),
            accepted_groups: Default::default(),
            saved_at: None,
        };
        let chosen = decisions.choices.len();
        save_decisions(&work, &decisions).unwrap();
        let report = assemble(&work, &real, &preview).unwrap();
        let skipped: Vec<String> = report
            .skipped
            .iter()
            .map(|s| format!("{}: {}", s.title, s.reason))
            .collect();
        eprintln!(
            "chosen {chosen}, carried {}, skipped {}",
            report.carried.len(),
            skipped.len()
        );
        let still: Vec<String> = plan(&real, &preview)
            .unwrap()
            .into_iter()
            .filter(|c| c.carryable && is_setting(c.kind))
            .map(|c| c.title)
            .collect();
        let _ = std::fs::remove_dir_all(&base);
        assert!(skipped.is_empty(), "{}", skipped.join("\n"));
        assert!(
            still.is_empty(),
            "carried but still listed as dropped:\n{}",
            still.join("\n")
        );
    }

    /// A staged tree whose overlaid production configs reach a live folder:
    /// an `Alias` in httpd-xampp.conf and `session.save_path` in php.ini.
    fn stage_reaching_outside(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("xampp-iso-{tag}-{:016x}", rand::random::<u64>()));
        let work = base.join("work");
        let live = base.join("live");
        std::fs::create_dir_all(live.join("projects")).unwrap();
        std::fs::write(live.join("sentinel.txt"), "live data").unwrap();
        let stage = staged_xampp_root(&work, "9.9.9");
        std::fs::create_dir_all(stage.join("apache/conf/extra")).unwrap();
        std::fs::create_dir_all(stage.join("php")).unwrap();
        let stage_fwd = stage.display().to_string().replace('\\', "/");
        let live_fwd = live.display().to_string().replace('\\', "/");
        std::fs::write(
            stage.join("apache/conf/httpd.conf"),
            format!(
                "Define SRVROOT \"{stage_fwd}/apache\"\nServerRoot \"${{SRVROOT}}\"\nListen 127.0.0.1:8080\n\
                 DocumentRoot \"{stage_fwd}/htdocs\"\nInclude conf/extra/httpd-xampp.conf\n"
            ),
        )
        .unwrap();
        std::fs::write(
            stage.join("apache/conf/extra/httpd-xampp.conf"),
            format!("Alias /projects \"{live_fwd}/projects\"\n"),
        )
        .unwrap();
        std::fs::write(
            stage.join("php/php.ini"),
            format!("[PHP]\nextension_dir=\"{stage_fwd}/php/ext\"\nsession.save_path = \"{live_fwd}/sess\"\n"),
        )
        .unwrap();
        (base, work, stage)
    }

    #[test]
    fn a_test_stack_that_reaches_a_live_folder_is_refused_before_anything_starts() {
        let (base, work, stage) = stage_reaching_outside("outside");
        let problems = stage_isolation_problems(&stage).join("\n");
        assert!(problems.contains("Alias reaches outside"), "{problems}");
        assert!(
            problems.contains("php.ini session.save_path reaches outside"),
            "{problems}"
        );
        let refused = require_isolated_stage(&stage).unwrap_err().to_string();
        assert!(
            refused.contains("would still reach outside itself")
                && refused.contains("Nothing was started"),
            "{refused}"
        );

        // Validate reports both in its saved report.
        assert!(run_validate(&work, "9.9.9", &base.join("production")).is_err());
        let report = std::fs::read_dir(work.join("reports"))
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("Validate-"))
            .map(|e| std::fs::read_to_string(e.path().join("validate-report.json")).unwrap())
            .expect("validate report");
        assert!(
            report.contains("Alias reaches outside")
                && report.contains("session.save_path reaches outside"),
            "{report}"
        );

        // The test Apache refuses before it would spawn httpd.exe (absent here).
        let error = crate::apache_smoke::start_test_apache(&work, "9.9.9")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("would still reach outside itself"),
            "{error}"
        );
        assert!(!crate::apache_smoke::test_apache_is_running(&work));
        assert_eq!(
            std::fs::read_to_string(base.join("live/sentinel.txt")).unwrap(),
            "live data"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_test_stack_that_stays_inside_itself_passes_the_isolation_check() {
        let (base, _work, stage) = stage_reaching_outside("inside");
        let stage_fwd = stage.display().to_string().replace('\\', "/");
        std::fs::write(
            stage.join("apache/conf/extra/httpd-xampp.conf"),
            format!("Alias /projects \"{stage_fwd}/htdocs/projects\"\n"),
        )
        .unwrap();
        std::fs::write(
            stage.join("php/php.ini"),
            format!("[PHP]\nsession.save_path = \"{stage_fwd}/tmp\"\nerror_log = \"{stage_fwd}/php/logs/php_error_log\"\n"),
        )
        .unwrap();
        assert_eq!(stage_isolation_problems(&stage), Vec::<String>::new());
        require_isolated_stage(&stage).unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Wordfence's "Extended Protection" block, as it writes it on Apache
    /// mod_php, naming the production site's `wordfence-waf.php`.
    fn wordfence_htaccess(waf: &str) -> String {
        format!(
            "# BEGIN WordPress\r\nRewriteEngine On\r\n# END WordPress\r\n\r\n# Wordfence WAF\r\n\
             <IfModule mod_php.c>\r\n\tphp_value auto_prepend_file '{waf}'\r\n</IfModule>\r\n\
             <Files \".user.ini\">\r\nRequire all denied\r\n</Files>\r\n# END Wordfence WAF\r\n"
        )
    }

    #[test]
    fn a_copied_sites_wordfence_htaccess_naming_production_is_refused_before_apache_starts() {
        let (base, work, stage) = stage_reaching_outside("wordfence");
        let stage_fwd = stage.display().to_string().replace('\\', "/");
        // Configs that stay inside: only the site's .htaccess reaches out.
        std::fs::write(
            stage.join("apache/conf/extra/httpd-xampp.conf"),
            format!("Alias /projects \"{stage_fwd}/htdocs/projects\"\n"),
        )
        .unwrap();
        std::fs::write(stage.join("php/php.ini"), "[PHP]\n").unwrap();
        let site = stage.join("htdocs").join("shop");
        std::fs::create_dir_all(&site).unwrap();
        let htaccess = site.join(".htaccess");
        std::fs::write(
            &htaccess,
            wordfence_htaccess("D:\\xampp\\htdocs\\shop/wordfence-waf.php"),
        )
        .unwrap();

        let problems = stage_isolation_problems(&stage).join("\n");
        assert!(
            problems.contains(&format!("{} line 7", htaccess.display()))
                && problems.contains("php_value auto_prepend_file reaches outside the copy")
                && problems.contains("wordfence-waf.php"),
            "{problems}"
        );
        let refused = require_isolated_stage(&stage).unwrap_err().to_string();
        assert!(
            refused.contains("through a site's .htaccess")
                && refused.contains(&htaccess.display().to_string())
                && refused.contains("delete that line")
                && refused.contains("Nothing was started"),
            "{refused}"
        );
        // The test Apache refuses before it would spawn httpd.exe.
        let error = crate::apache_smoke::start_test_apache(&work, "9.9.9")
            .unwrap_err()
            .to_string();
        assert!(error.contains("through a site's .htaccess"), "{error}");
        assert!(!crate::apache_smoke::test_apache_is_running(&work));

        // The same line naming the test copy's own file passes.
        std::fs::write(
            &htaccess,
            wordfence_htaccess(&format!("{}/wordfence-waf.php", site.display())),
        )
        .unwrap();
        assert_eq!(stage_isolation_problems(&stage), Vec::<String>::new());
        require_isolated_stage(&stage).unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn php_auto_includes_are_locked_for_the_test_stack_only() {
        let base =
            std::env::temp_dir().join(format!("xampp-iso-lock-{:016x}", rand::random::<u64>()));
        let work = base.join("work");
        let production = base.join("production");
        let stage = staged_xampp_root(&work, "fixture");
        let backup = isolation_backup_dir(&work, "fixture");
        let rel = "apache\\conf\\extra\\httpd-xampp.conf";
        let stock: &[u8] = b"# caf\xE9\r\nLoadModule php_module \"C:/xampp/php/php8apache2_4.dll\"\r\n<IfModule php_module>\r\n    PHPINIDir \"C:/xampp/php\"\r\n</IfModule>";
        for root in [&stage, &backup] {
            std::fs::create_dir_all(root.join("apache/conf/extra")).unwrap();
            std::fs::write(root.join(rel), stock).unwrap();
        }
        let conf = stage.join(rel);
        lock_php_auto_includes(&conf).unwrap();
        let once = std::fs::read(&conf).unwrap();
        lock_php_auto_includes(&conf).unwrap();
        assert_eq!(
            std::fs::read(&conf).unwrap(),
            once,
            "a second call changes nothing"
        );
        assert!(
            once.starts_with(stock),
            "the original text and its encoding are kept"
        );
        let (text, _) = crate::error::read_text_file(&conf).unwrap();
        assert!(
            !text.replace("\r\n", "").contains('\n'),
            "CRLF kept: {text:?}"
        );
        for module in ["php_module", "php7_module", "php5_module"] {
            assert!(
                text.contains(&format!(
                    "<IfModule {module}>\r\n    php_admin_value auto_prepend_file none\r\n    \
                     php_admin_value auto_append_file none\r\n</IfModule>"
                )),
                "{text}"
            );
        }

        // The isolation check accepts the block.
        let stage_fwd = stage.display().to_string().replace('\\', "/");
        std::fs::write(
            stage.join("apache/conf/httpd.conf"),
            format!(
                "ServerRoot \"{stage_fwd}/apache\"\nListen 127.0.0.1:8080\n\
                 DocumentRoot \"{stage_fwd}/htdocs\"\nInclude conf/extra/httpd-xampp.conf\n"
            ),
        )
        .unwrap();
        std::fs::write(
            &conf,
            format!("<IfModule php_module>\n    PHPINIDir \"{stage_fwd}/php\"\n</IfModule>\n"),
        )
        .unwrap();
        lock_php_auto_includes(&conf).unwrap();
        assert_eq!(stage_isolation_problems(&stage), Vec::<String>::new());

        // Production's configs come from the pristine copy: no block.
        let preview = base.join("preview");
        std::fs::create_dir_all(&production).unwrap();
        crate::production_config::write_production_configs(&work, "fixture", &preview, &production)
            .unwrap();
        let promoted = std::fs::read(preview.join(rel)).unwrap();
        let promoted = String::from_utf8_lossy(&promoted);
        assert!(
            !promoted.contains(PHP_AUTO_INCLUDES_LOCKED_NOTE),
            "{promoted}"
        );
        assert!(!promoted.contains("php_admin_value"), "{promoted}");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn an_ansi_php_ini_is_checked_not_refused() {
        let (base, _work, stage) = stage_reaching_outside("ansi-ini");
        let stage_fwd = stage.display().to_string().replace('\\', "/");
        std::fs::write(
            stage.join("apache/conf/extra/httpd-xampp.conf"),
            format!("Alias /projects \"{stage_fwd}/htdocs/projects\"\n"),
        )
        .unwrap();
        let mut ini = b"[PHP]\r\n; caf\xE9 (Windows-1252)\r\n".to_vec();
        ini.extend_from_slice(
            format!("error_log = \"{stage_fwd}/php/logs/php_error_log\"\r\n").as_bytes(),
        );
        std::fs::write(stage.join("php/php.ini"), &ini).unwrap();
        assert_eq!(stage_isolation_problems(&stage), Vec::<String>::new());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn isolate_refuses_a_staged_tree_that_never_finished_extracting() {
        let base =
            std::env::temp_dir().join(format!("xampp-iso-unmarked-{:016x}", rand::random::<u64>()));
        let (work, production) = (base.join("work"), base.join("production"));
        std::fs::create_dir_all(&production).unwrap();
        let stage = staged_xampp_root(&work, "9.9.9");
        std::fs::create_dir_all(stage.join("php")).unwrap();
        std::fs::write(stage.join("php/php.exe"), b"half").unwrap();
        let refused = run_isolate(&work, "9.9.9", &production)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("isn't a finished stage"), "{refused}");
        std::fs::remove_dir_all(base).unwrap();
    }
}
