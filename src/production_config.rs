//! Production-correct configs for the promotion preview.
//!
//! `test isolate` edits the staged tree's configs in place (Apache on
//! 127.0.0.1:8080, MariaDB on 3307, paths pointed at the staged folder,
//! SSL/vhosts Includes commented out). The preview is built from that
//! tree, so without this step those test settings would be promoted to
//! production. `write_production_configs` replaces them with configs
//! rooted at production, and `production_config_problems` is the guard
//! that refuses a preview still carrying any isolate leftovers.

use regex::Regex;
use std::path::Path;

use crate::config_pack::{rewrite_staging_ports, still_references_test_port};
use crate::error::{MigrateError, Result};
use crate::isolate::{
    isolation_backup_dir, AJP_INCLUDE_DISABLED_NOTE, CONFIG_FILES, SSL_INCLUDE_DISABLED_NOTE,
    VHOSTS_INCLUDE_DISABLED_NOTE,
};
use crate::stage::staged_xampp_root;

/// Writes production-rooted versions of every isolate-managed config file
/// into `preview_root`. Source per file is the pristine pre-isolate copy
/// when one exists for this version, else the staged file. Either way the
/// isolate edits are reversed, so this is correct whether or not isolate
/// ran (or ran under an older, unversioned backup layout). Returns the
/// relative paths written.
pub fn write_production_configs(
    work_root: &Path,
    staged_version: &str,
    preview_root: &Path,
    production_root: &Path,
) -> Result<Vec<String>> {
    let staged = staged_xampp_root(work_root, staged_version);
    let pristine_dir = isolation_backup_dir(work_root, staged_version);
    let mut written = Vec::new();
    for rel in CONFIG_FILES {
        let pristine = pristine_dir.join(rel);
        let src = if pristine.is_file() {
            pristine
        } else {
            staged.join(rel)
        };
        if !src.is_file() {
            continue;
        }
        let (text, encoding) = crate::error::read_text_file(&src)?;
        if *rel == crate::isolate::PHPMYADMIN_CONFIG
            && text.contains(crate::isolate::PHPMYADMIN_ISOLATED_NOTE)
        {
            return Err(MigrateError::GateBlocked(
                "phpMyAdmin's pristine config is missing; re-stage and isolate again".into(),
            ));
        }
        let out = to_production_config(rel, &text, &staged, production_root);
        let dest = preview_root.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, encoding.encode(&out)?)?;
        written.push(rel.replace('\\', "/"));
    }
    crate::diagnostics::record(
        "configs_written",
        "production_config",
        &format!(
            "{} written to preview {} for production {}: {}",
            crate::plural(written.len(), "file"),
            preview_root.display(),
            production_root.display(),
            written.join(", ")
        ),
    );
    let _ = crate::apache_php_preload::apply_with_config_root(preview_root, production_root)?;
    Ok(written)
}

pub(crate) fn to_production_config(
    rel: &str,
    text: &str,
    staged_root: &Path,
    production_root: &Path,
) -> String {
    let prod_fwd = production_root.to_string_lossy().replace('\\', "/");
    let (mut out, _) = crate::path_rewrite::rewrite_known_roots(text, Some(staged_root), &prod_fwd);
    // Pristine vendor configs carry quoted `/xampp/...` filesystem paths that
    // the known-roots pass leaves alone; URL uses (`Alias /xampp`) stay.
    out = crate::path_rewrite::rewrite_stock_drive_relative_root(&out, &prod_fwd);

    if rel.ends_with("httpd.conf") {
        let listen = Regex::new(r"(?m)^[ \t]*Listen[ \t]+127\.0\.0\.1:8080[ \t]*(\r?)$").unwrap();
        out = listen.replace_all(&out, "Listen 80${1}").to_string();
        let server_name =
            Regex::new(r"(?m)^[ \t]*ServerName[ \t]+localhost:8080[ \t]*(\r?)$").unwrap();
        out = server_name
            .replace_all(&out, "ServerName localhost:80${1}")
            .to_string();
        for (include, note) in [
            ("conf/extra/httpd-ssl.conf", SSL_INCLUDE_DISABLED_NOTE),
            ("conf/extra/httpd-vhosts.conf", VHOSTS_INCLUDE_DISABLED_NOTE),
        ] {
            let re = Regex::new(&format!(
                r"(?m)^[ \t]*#[ \t]*Include[ \t]+{}[ \t]+{}[ \t]*(\r?)$",
                regex::escape(include),
                regex::escape(note)
            ))
            .unwrap();
            out = re
                .replace_all(&out, format!("Include {include}${{1}}"))
                .to_string();
        }
        let ajp = Regex::new(&format!(
            r#"(?m)^[ \t]*#[ \t]*Include[ \t]+"conf/extra/httpd-ajp\.conf"[ \t]+{}[ \t]*(\r?)$"#,
            regex::escape(AJP_INCLUDE_DISABLED_NOTE)
        ))
        .unwrap();
        out = ajp
            .replace_all(&out, "Include \"conf/extra/httpd-ajp.conf\"${1}")
            .to_string();
    }

    if rel.ends_with("my.ini") {
        out = rewrite_staging_ports(&out);
        // isolate inserts exactly this line directly under [mysqld].
        let bind =
            Regex::new(r"(?m)^\[mysqld\]\r?\nbind-address = 127\.0\.0\.1[ \t]*(\r?\n)").unwrap();
        out = bind.replace(&out, "[mysqld]${1}").to_string();
    }

    out
}

/// Everything in the preview that would make production run like the
/// isolated test stack. Empty means the preview's configs are safe to
/// promote.
pub fn production_config_problems(preview_root: &Path, work_root: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    for required in ["apache\\conf\\httpd.conf", "mysql\\bin\\my.ini"] {
        if !preview_root.join(required).is_file() {
            problems.push(format!(
                "{} is missing from the preview",
                required.replace('\\', "/")
            ));
        }
    }

    let work_shown = work_root.to_string_lossy().replace('\\', "/");
    let isolated_listen = Regex::new(r"(?mi)^[ \t]*Listen[ \t]+127\.0\.0\.1:8080\b").unwrap();
    let isolated_server_name = Regex::new(r"(?mi)^[ \t]*ServerName[ \t]+localhost:8080\b").unwrap();

    for rel in CONFIG_FILES {
        let path = preview_root.join(rel);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let shown = rel.replace('\\', "/");
        if *rel == crate::isolate::PHPMYADMIN_CONFIG
            && text.contains(crate::isolate::PHPMYADMIN_ISOLATED_NOTE)
        {
            problems.push("phpMyAdmin still uses the isolation wrapper".into());
        }
        if crate::path_rewrite::contains_root(&text, work_root) {
            problems.push(format!("{shown} references the work folder ({work_shown})"));
        }
        let drive_relative = crate::path_rewrite::drive_relative_root_references(&text);
        if !drive_relative.is_empty() {
            problems.push(format!(
                "{shown} has paths without a drive letter ({}), which Windows resolves on whatever drive is current",
                drive_relative.join(", ")
            ));
        }
        let stock_relative = crate::path_rewrite::stock_drive_relative_root_references(&text);
        if !stock_relative.is_empty() {
            problems.push(format!(
                "{shown} has stock /xampp paths without a drive letter ({}), which Windows resolves on whatever drive is current",
                stock_relative.join(", ")
            ));
        }
        if isolated_listen.is_match(&text) {
            problems.push(format!(
                "{shown} still listens on the isolated test address 127.0.0.1:8080"
            ));
        }
        if isolated_server_name.is_match(&text) {
            problems.push(format!(
                "{shown} still has the isolated ServerName localhost:8080"
            ));
        }
        if text.contains(SSL_INCLUDE_DISABLED_NOTE)
            || text.contains(VHOSTS_INCLUDE_DISABLED_NOTE)
            || text.contains(AJP_INCLUDE_DISABLED_NOTE)
        {
            problems.push(format!(
                "{shown} still has Includes commented out by test isolate"
            ));
        }
        if rel.ends_with("my.ini") && still_references_test_port(&text) {
            problems.push(format!("{shown} still uses the isolated test MariaDB port"));
        }
    }
    problems
}

/// `production_config_problems` for a live production tree, plus a check
/// that its core configs actually reference that tree.
pub fn production_root_config_problems(production_root: &Path, work_root: &Path) -> Vec<String> {
    let mut problems = production_config_problems(production_root, work_root);
    for rel in [
        "apache\\conf\\httpd.conf",
        "mysql\\bin\\my.ini",
        "php\\php.ini",
    ] {
        if let Ok(text) = std::fs::read_to_string(production_root.join(rel)) {
            if !crate::path_rewrite::contains_root(&text, production_root) {
                problems.push(format!(
                    "{} never references the production root {}",
                    rel.replace('\\', "/"),
                    production_root.display()
                ));
            }
        }
    }
    problems
}

/// `production_config_problems` as a blocking error.
pub fn ensure_production_configs(preview_root: &Path, work_root: &Path) -> Result<()> {
    let problems = production_config_problems(preview_root, work_root);
    if problems.is_empty() {
        return Ok(());
    }
    Err(MigrateError::GateBlocked(format!(
        "promotion preview configs are not production-ready (re-run Assembly preview): {}",
        problems.join("; ")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const STOCK_HTTPD_CONF: &str = "Define SRVROOT \"C:/xampp/apache\"\r\n\
ServerRoot \"C:/xampp/apache\"\r\n\
Listen 80\r\n\
ServerName localhost:80\r\n\
DocumentRoot \"C:/xampp/htdocs\"\r\n\
<Directory \"C:/xampp/htdocs\">\r\n\
</Directory>\r\n\
Include conf/extra/httpd-xampp.conf\r\n\
Include conf/extra/httpd-ssl.conf\r\n\
Include conf/extra/httpd-vhosts.conf\r\n";

    const STOCK_MY_INI: &str = "[client]\r\n\
port            = 3306\r\n\
socket          = \"C:/xampp/mysql/mysql.sock\"\r\n\
\r\n\
[mysqld]\r\n\
port= 3306\r\n\
socket = \"C:/xampp/mysql/mysql.sock\"\r\n\
basedir = \"C:/xampp/mysql\"\r\n\
# bind-address=\"127.0.0.1\" \r\n\
datadir = \"C:/xampp/mysql/data\"\r\n";

    struct Fixture {
        work_root: PathBuf,
        staged: PathBuf,
        preview: PathBuf,
        production: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.work_root);
        }
    }

    /// Fake staged tree with stock configs, then the exact edits `test
    /// isolate` makes (path rewrite production -> staged, httpd/my.ini
    /// patches). Production path is never created; nothing here touches it.
    fn isolated_fixture(tag: &str) -> Fixture {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let work_root = std::env::temp_dir().join(format!("xampp-toolbox-prodcfg-{tag}-{nanos}"));
        let staged = staged_xampp_root(&work_root, "9.9.9");
        let production = PathBuf::from(r"E:\prod-xampp-test-does-not-exist");
        let httpd = staged.join("apache\\conf\\httpd.conf");
        let my_ini = staged.join("mysql\\bin\\my.ini");
        std::fs::create_dir_all(httpd.parent().unwrap()).unwrap();
        std::fs::create_dir_all(my_ini.parent().unwrap()).unwrap();
        std::fs::write(&httpd, STOCK_HTTPD_CONF).unwrap();
        std::fs::write(&my_ini, STOCK_MY_INI).unwrap();
        for path in [&httpd, &my_ini] {
            crate::isolate::rewrite_xampp_paths(path, &production, &staged).unwrap();
        }
        crate::isolate::patch_httpd_conf(&httpd, &staged).unwrap();
        crate::isolate::patch_my_ini(&my_ini).unwrap();
        let preview = work_root.join("preview");
        Fixture {
            work_root,
            staged,
            preview,
            production,
        }
    }

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    fn non_empty_lines(text: &str) -> Vec<String> {
        text.lines()
            .map(|l| l.trim_end_matches('\r').to_string())
            .filter(|l| !l.trim().is_empty())
            .collect()
    }

    #[test]
    fn a_vendor_php_ini_with_drive_relative_paths_points_at_production() {
        // XAMPP's php.ini; production isn't at a common root.
        let vendor =
            "extension_dir=\"\\xampp\\php\\ext\"\r\ninclude_path=\".;\\xampp\\php\\PEAR\"\r\n\
                      session.save_path=\"\\xampp\\tmp\"\r\n";
        let staged = Path::new(r"D:\dev\work\staged\xampp-9.9.9\xampp");
        let out = to_production_config("php\\php.ini", vendor, staged, Path::new(r"D:\dev\xampp"));
        assert!(
            out.contains(r#"extension_dir="D:\dev\xampp\php\ext""#),
            "{out}"
        );
        assert!(
            out.contains(r#"include_path=".;D:\dev\xampp\php\PEAR""#),
            "{out}"
        );
        assert!(
            out.contains(r#"session.save_path="D:\dev\xampp\tmp""#),
            "{out}"
        );
        assert!(
            crate::path_rewrite::drive_relative_root_references(&out).is_empty(),
            "{out}"
        );

        let f = isolated_fixture("drive-relative");
        std::fs::create_dir_all(f.preview.join("php")).unwrap();
        std::fs::create_dir_all(f.preview.join("apache\\conf")).unwrap();
        std::fs::create_dir_all(f.preview.join("mysql\\bin")).unwrap();
        std::fs::write(f.preview.join("apache\\conf\\httpd.conf"), "Listen 80\n").unwrap();
        std::fs::write(
            f.preview.join("mysql\\bin\\my.ini"),
            "[mysqld]\nport=3306\n",
        )
        .unwrap();
        std::fs::write(f.preview.join("php\\php.ini"), vendor).unwrap();
        let problems = production_config_problems(&f.preview, &f.work_root).join("\n");
        assert!(
            problems.contains("php/php.ini has paths without a drive letter"),
            "{problems}"
        );
    }

    /// Stock XAMPP's Tomcat connector include is switched off in the test
    /// stack (it must not hand requests to another server) and comes back,
    /// as it was, in the production configs.
    #[test]
    fn the_stock_tomcat_connector_include_is_off_while_testing_and_back_for_production() {
        for eol in ["\n", "\r\n"] {
            let base =
                std::env::temp_dir().join(format!("xampp-ajp-{:016x}", rand::random::<u64>()));
            let staged = base.join("staged");
            std::fs::create_dir_all(staged.join("apache\\conf")).unwrap();
            let httpd = staged.join("apache\\conf\\httpd.conf");
            let stock = [
                "Listen 80",
                "<IfModule mod_proxy_ajp.c>",
                "Include \"conf/extra/httpd-ajp.conf\"",
                "</IfModule>",
                "",
            ]
            .join(eol);
            std::fs::write(&httpd, &stock).unwrap();
            crate::isolate::patch_httpd_conf(&httpd, &staged).unwrap();
            let isolated = read(httpd);
            assert!(
                !isolated
                    .lines()
                    .any(|l| l.trim_start().starts_with("Include")),
                "{isolated}"
            );
            assert!(isolated.contains(AJP_INCLUDE_DISABLED_NOTE), "{isolated}");

            let back = to_production_config(
                "apache\\conf\\httpd.conf",
                &isolated,
                &staged,
                Path::new(r"D:\xampp"),
            );
            assert!(!back.contains(AJP_INCLUDE_DISABLED_NOTE), "{back}");
            assert_eq!(
                non_empty_lines(&back),
                [
                    "Listen 80",
                    "<IfModule mod_proxy_ajp.c>",
                    "Include \"conf/extra/httpd-ajp.conf\"",
                    "</IfModule>"
                ]
            );
            assert_eq!(back.contains("\r\n"), eol == "\r\n", "line endings kept");
            let _ = std::fs::remove_dir_all(base);
        }
    }

    #[test]
    fn isolated_preview_is_rejected_by_the_guard() {
        let f = isolated_fixture("guard");
        for rel in ["apache\\conf\\httpd.conf", "mysql\\bin\\my.ini"] {
            let dest = f.preview.join(rel);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::copy(f.staged.join(rel), dest).unwrap();
        }
        let problems = production_config_problems(&f.preview, &f.work_root);
        let all = problems.join("\n");
        assert!(all.contains("127.0.0.1:8080"), "{all}");
        assert!(all.contains("work folder"), "{all}");
        assert!(all.contains("isolated test MariaDB port"), "{all}");
        assert!(all.contains("commented out by test isolate"), "{all}");
        assert!(ensure_production_configs(&f.preview, &f.work_root).is_err());
    }

    #[test]
    fn reverses_isolate_edits_from_staged_files_when_no_pristine_backup() {
        let f = isolated_fixture("no-pristine");
        let written =
            write_production_configs(&f.work_root, "9.9.9", &f.preview, &f.production).unwrap();
        assert!(written.contains(&"apache/conf/httpd.conf".to_string()));
        assert!(written.contains(&"mysql/bin/my.ini".to_string()));

        let httpd = read(f.preview.join("apache\\conf\\httpd.conf"));
        let expected = STOCK_HTTPD_CONF.replace("C:/xampp", "E:/prod-xampp-test-does-not-exist");
        assert_eq!(non_empty_lines(&httpd), non_empty_lines(&expected));

        let my_ini = read(f.preview.join("mysql\\bin\\my.ini"));
        assert!(!my_ini.contains("3307"), "{my_ini}");
        assert!(my_ini.contains("port= 3306"), "{my_ini}");
        assert!(!my_ini.contains("bind-address = 127.0.0.1"), "{my_ini}");
        assert!(
            my_ini.contains("datadir = \"E:/prod-xampp-test-does-not-exist/mysql/data\""),
            "{my_ini}"
        );

        assert!(production_config_problems(&f.preview, &f.work_root).is_empty());
    }

    #[test]
    fn prefers_pristine_backup_for_this_version() {
        let f = isolated_fixture("pristine");
        let pristine = isolation_backup_dir(&f.work_root, "9.9.9");
        for (rel, text) in [
            ("apache\\conf\\httpd.conf", STOCK_HTTPD_CONF),
            ("mysql\\bin\\my.ini", STOCK_MY_INI),
        ] {
            let p = pristine.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        write_production_configs(&f.work_root, "9.9.9", &f.preview, &f.production).unwrap();

        let httpd = read(f.preview.join("apache\\conf\\httpd.conf"));
        assert_eq!(
            httpd,
            STOCK_HTTPD_CONF.replace("C:/xampp", "E:/prod-xampp-test-does-not-exist")
        );
        let my_ini = read(f.preview.join("mysql\\bin\\my.ini"));
        // Pristine source keeps the stock commented bind-address line that
        // isolate strips, proving the backup (not the staged file) was used.
        assert!(my_ini.contains("# bind-address=\"127.0.0.1\""), "{my_ini}");
        assert!(production_config_problems(&f.preview, &f.work_root).is_empty());
    }

    #[test]
    fn guard_flags_missing_core_configs() {
        let f = isolated_fixture("missing");
        std::fs::create_dir_all(&f.preview).unwrap();
        let problems = production_config_problems(&f.preview, &f.work_root).join("\n");
        assert!(
            problems.contains("apache/conf/httpd.conf is missing"),
            "{problems}"
        );
        assert!(
            problems.contains("mysql/bin/my.ini is missing"),
            "{problems}"
        );
    }

    #[test]
    fn work_folder_check_ignores_production_paths_sharing_a_prefix() {
        let f = isolated_fixture("prefix");
        write_production_configs(&f.work_root, "9.9.9", &f.preview, &f.production).unwrap();
        // "E:\prod-xampp" is a string prefix of the production root used in
        // the fixture, but not a path root of it.
        let problems = production_config_problems(&f.preview, Path::new(r"E:\prod-xampp"));
        assert!(problems.is_empty(), "{problems:?}");
    }

    #[test]
    fn production_root_check_passes_promoted_configs_and_flags_foreign_roots() {
        let f = isolated_fixture("prod-root");
        write_production_configs(&f.work_root, "9.9.9", &f.preview, &f.production).unwrap();
        // The preview stands in for production after a promote: its configs
        // are rooted at f.production, so checked against that root they pass...
        let as_if_promoted = production_root_config_problems(&f.preview, &f.work_root);
        assert_eq!(
            as_if_promoted
                .iter()
                .filter(|p| p.contains("never references"))
                .count(),
            2,
            "preview path isn't the configs' root, so both should be flagged: {as_if_promoted:?}"
        );
        // ...and a tree whose configs point at its own root is clean.
        let own_root = f.work_root.join("own-root");
        write_production_configs(&f.work_root, "9.9.9", &own_root, &own_root).unwrap();
        let problems = production_root_config_problems(&own_root, Path::new(r"Q:\unrelated-work"));
        assert!(problems.is_empty(), "{problems:?}");
    }

    #[test]
    fn transform_is_a_no_op_on_already_production_configs() {
        let prod = Path::new(r"D:\xampp");
        let staged = Path::new(r"D:\work\staged\xampp-9.9.9\xampp");
        let httpd = STOCK_HTTPD_CONF.replace("C:/xampp", "D:/xampp");
        assert_eq!(
            to_production_config("apache\\conf\\httpd.conf", &httpd, staged, prod),
            httpd
        );
        let my_ini = STOCK_MY_INI.replace("C:/xampp", "D:/xampp");
        assert_eq!(
            to_production_config("mysql\\bin\\my.ini", &my_ini, staged, prod),
            my_ini
        );
    }

    #[test]
    fn stock_forward_slash_xampp_paths_are_rewritten_and_urls_kept() {
        let vendor = "ServerRoot \"C:/xampp/apache\"\r\n\
DocumentRoot \"/xampp/htdocs\"\r\n\
<Directory \"/xampp/htdocs\">\r\n\
Alias /xampp \"/xampp/htdocs/xampp\"\r\n\
<Location /xampp>\r\n\
LoadFile \"/xampp/php/libpq.dll\"\r\n";
        let staged = Path::new(r"D:\work\staged\xampp-9.9.9\xampp");
        for prod in [r"E:\custom-folder", r"D:\dev\xampp", r"C:\xampp"] {
            let out =
                to_production_config("apache\\conf\\httpd.conf", vendor, staged, Path::new(prod));
            let fwd = prod.replace('\\', "/");
            assert!(
                out.contains(&format!("DocumentRoot \"{fwd}/htdocs\"")),
                "{out}"
            );
            assert!(
                out.contains(&format!("<Directory \"{fwd}/htdocs\">")),
                "{out}"
            );
            assert!(
                out.contains(&format!("LoadFile \"{fwd}/php/libpq.dll\"")),
                "{out}"
            );
            // URL arguments are not filesystem paths.
            assert!(
                out.contains(&format!("Alias /xampp \"{fwd}/htdocs/xampp\"")),
                "{out}"
            );
            assert!(out.contains("<Location /xampp>"), "{out}");
            assert!(
                crate::path_rewrite::stock_drive_relative_root_references(&out).is_empty(),
                "{out}"
            );
        }
    }

    #[test]
    fn guard_rejects_unresolved_stock_forward_slash_paths() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let work = std::env::temp_dir().join(format!("xampp-toolbox-prodcfg-guard-{nanos}"));
        let preview = work.join("preview");
        let httpd = preview.join("apache\\conf\\httpd.conf");
        let my_ini = preview.join("mysql\\bin\\my.ini");
        std::fs::create_dir_all(httpd.parent().unwrap()).unwrap();
        std::fs::create_dir_all(my_ini.parent().unwrap()).unwrap();
        std::fs::write(
            &httpd,
            "DocumentRoot \"/xampp/htdocs\"\nAlias /xampp \"E:/p/htdocs/x\"\n",
        )
        .unwrap();
        std::fs::write(&my_ini, "[mysqld]\nport=3306\n").unwrap();
        let problems = production_config_problems(&preview, &work.join("work"));
        let _ = std::fs::remove_dir_all(&work);
        assert!(
            problems.iter().any(|p| p.contains("stock /xampp paths")),
            "{problems:?}"
        );
        // Only the filesystem value is reported, not the URL alias.
        assert!(
            !problems.iter().any(|p| p.contains("Alias")),
            "{problems:?}"
        );
    }
}
