//! What the promoted tree's configs will lose or change compared to the
//! live install. The preview gets the new version's vendor configs (rooted
//! at production) plus production's vhosts and phpMyAdmin config; anything else production
//! customized is not carried over, so it's reported for review instead.
//! That includes content outside htdocs and `mysql\data`: top-level folders
//! and files only production has, and extensions or modules only its PHP and
//! Apache have. After the swap they exist only in the rollback folder.
//!
//! [`production_fingerprint`] records what the preview was built from, so a
//! later change to production (a config edit, a PHP update, a local domain)
//! is refused before downtime instead of silently dropped.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::error::Result;

/// Production files copied into the preview unchanged.
pub const CARRIED_OVER: &[&str] = &[
    "apache\\conf\\extra\\httpd-vhosts.conf",
    "phpMyAdmin\\config.inc.php",
];

const INI_FILES: &[&str] = &["php\\php.ini", "mysql\\bin\\my.ini"];
const APACHE_CONF_DIR: &str = "apache\\conf";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChangedSetting {
    pub setting: String,
    pub current: String,
    pub new: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct FileDifferences {
    pub file: String,
    /// In the live install but not the new tree: not carried over.
    pub only_in_current: Vec<String>,
    /// New defaults the live install didn't have.
    pub only_in_new: Vec<String>,
    pub changed: Vec<ChangedSetting>,
}

impl FileDifferences {
    fn is_empty(&self) -> bool {
        self.only_in_current.is_empty() && self.only_in_new.is_empty() && self.changed.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ConfigDifferences {
    pub carried_over: Vec<String>,
    /// Files under apache/conf that only the live install has (custom
    /// certificates, extra confs): left behind by the promote.
    pub files_only_in_current: Vec<String>,
    pub files: Vec<FileDifferences>,
    /// Content outside htdocs and the data folder that only the live install
    /// has: top-level entries (`projects/`), files and folders nested in a
    /// folder both trees have (`sendmail/custom-certs.pem`, new mail under
    /// `MercuryMail/MAIL`), PHP extensions and Apache modules. Left behind in
    /// the rollback folder by the promote.
    #[serde(default)]
    pub content_only_in_current: Vec<String>,
    /// Files both trees have whose production copy differs from the new
    /// install's (`sendmail/sendmail.ini` with SMTP settings): the promote
    /// uses the new install's, so production's is left in the rollback
    /// folder. A file the new XAMPP version changed is listed too; that's
    /// for review, not necessarily a loss.
    #[serde(default)]
    pub files_differing: Vec<String>,
    /// For review only, not counted or refused: files both trees have that
    /// differ on nearly every install (top-level files like
    /// `xampp-control.ini`; settings and certificates in vendor program
    /// folders like `apache/bin/openssl.cnf`). The new install's copy is
    /// used; production's stays in the rollback folder.
    #[serde(default)]
    pub files_differing_for_review: Vec<String>,
    /// Production configs that couldn't be compared (unreadable, or not
    /// UTF-8): what they set is unknown, so it can't be said that nothing
    /// in them is lost.
    #[serde(default)]
    pub files_not_compared: Vec<String>,
    /// Recursive content fingerprint of each folder listed whole in
    /// `content_only_in_current` (entries ending `/`), keyed by that entry.
    /// The listing shows one line per folder; this is what review is bound to,
    /// so adding, changing or deleting a file under it invalidates review.
    #[serde(default)]
    pub folder_fingerprints: BTreeMap<String, String>,
}

impl ConfigDifferences {
    pub fn not_carried_over_count(&self) -> usize {
        self.files_only_in_current.len()
            + self.content_only_in_current.len()
            + self.files_differing.len()
            + self.files_not_compared.len()
            + self
                .files
                .iter()
                .map(|f| f.only_in_current.len() + f.changed.len())
                .sum::<usize>()
    }

    pub fn summary(&self) -> String {
        let changed: usize = self.files.iter().map(|f| f.changed.len()).sum();
        let lost: usize = self.files.iter().map(|f| f.only_in_current.len()).sum();
        let added: usize = self.files.iter().map(|f| f.only_in_new.len()).sum();
        let uncompared = if self.files_not_compared.is_empty() {
            String::new()
        } else {
            format!(
                "; COULDN'T COMPARE (check them by hand): {}",
                short_list(&self.files_not_compared)
            )
        };
        let differing = if self.files_differing.is_empty() {
            uncompared
        } else {
            format!(
                "; DIFFERENT from the new install's copy, which replaces them (yours stay only in the rollback \
                 folder): {}{uncompared}",
                short_list(&self.files_differing)
            )
        };
        let differing = if self.files_differing_for_review.is_empty() {
            differing
        } else {
            format!(
                "{differing}; changed in your current install, not carried over (review if you customised them): {}",
                short_list(&self.files_differing_for_review)
            )
        };
        let content = if self.content_only_in_current.is_empty() {
            differing
        } else {
            format!(
                "; NOT carried over and left only in the rollback folder: {}{differing}",
                short_list(&self.content_only_in_current)
            )
        };
        format!(
            "{} carried over; {} only in the current install, {changed} changed, \
             {}; {} under apache/conf not carried over{content}",
            self.carried_over.join(", "),
            crate::plural(lost, "setting"),
            crate::plural(added, "new default"),
            crate::plural(self.files_only_in_current.len(), "file")
        )
    }
}

/// At most 20 entries for a one-line summary; the saved report lists them all.
pub(crate) fn short_list(items: &[String]) -> String {
    const SHOWN: usize = 20;
    if items.len() <= SHOWN {
        return items.join(", ");
    }
    format!(
        "{} and {} more (see the full report)",
        items[..SHOWN].join(", "),
        items.len() - SHOWN
    )
}

/// Config text with install roots replaced by `{XAMPP}`, so the same path
/// written differently on the two sides isn't reported as a difference.
/// Besides the drive-qualified roots this also folds XAMPP's stock
/// forward-slash, drive-relative form (`"/xampp/php"`) when it starts a quoted
/// or assigned value. It is only for comparing: the path rewriter itself
/// leaves that form alone, because `/xampp` is also how URLs are written
/// (`Alias /xampp`).
pub(crate) fn normalize_roots(text: &str, production_root: &Path) -> String {
    let rewritten =
        crate::path_rewrite::rewrite_known_roots(text, Some(production_root), "{XAMPP}").0;
    let folded = crate::path_rewrite::rewrite_stock_drive_relative_root(&rewritten, "{XAMPP}");
    // `SSLSessionCache "shmcb:/xampp/apache/logs/..."`: the stock root follows
    // a provider prefix, not a quote, so it isn't folded above; left alone it
    // is listed as a difference between two spellings of the same path.
    folded
        .replace("shmcb:/xampp/", "shmcb:{XAMPP}/")
        .replace("shmcb:\\xampp\\", "shmcb:{XAMPP}/")
}

/// Copies `CARRIED_OVER` files from production into the preview.
pub fn carry_over(production_root: &Path, preview_root: &Path) -> Result<Vec<String>> {
    let mut copied = Vec::new();
    for rel in CARRIED_OVER {
        let from = production_root.join(rel);
        if !from.is_file() {
            continue;
        }
        let to = preview_root.join(rel);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&from, &to)?;
        copied.push(rel.replace('\\', "/"));
    }
    Ok(copied)
}

pub fn compare(production_root: &Path, preview_root: &Path) -> ConfigDifferences {
    let normalize = |text: &str| normalize_roots(text, production_root);
    let not_compared = std::cell::RefCell::new(Vec::<String>::new());
    // A production config that exists but can't be read as UTF-8 text is
    // listed, never silently skipped.
    let read = |root: &Path, rel: &str| match std::fs::read_to_string(root.join(rel)) {
        Ok(text) => Some(normalize(&text)),
        Err(e) => {
            if root == production_root && e.kind() != std::io::ErrorKind::NotFound {
                not_compared
                    .borrow_mut()
                    .push(format!("{} ({e})", rel.replace('\\', "/")));
            }
            None
        }
    };

    let mut files = Vec::new();
    for rel in INI_FILES {
        if let (Some(cur), Some(new)) = (read(production_root, rel), read(preview_root, rel)) {
            let diff = diff_ini(rel, &cur, &new);
            if !diff.is_empty() {
                files.push(diff);
            }
        }
    }

    let mut files_only_in_current = Vec::new();
    let current_confs = relative_files(
        &production_root.join(APACHE_CONF_DIR),
        production_root,
        &mut not_compared.borrow_mut(),
    );
    let new_confs = relative_files(
        &preview_root.join(APACHE_CONF_DIR),
        preview_root,
        &mut not_compared.borrow_mut(),
    );
    for rel in &current_confs {
        let full_rel = format!("{APACHE_CONF_DIR}\\{rel}");
        if !new_confs.contains(rel) {
            files_only_in_current.push(full_rel.replace('\\', "/"));
            continue;
        }
        let is_conf = rel.to_ascii_lowercase().ends_with(".conf");
        let carried = CARRIED_OVER
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&full_rel));
        if !is_conf || carried {
            continue;
        }
        if let (Some(cur), Some(new)) = (
            read(production_root, &full_rel),
            read(preview_root, &full_rel),
        ) {
            let diff = diff_directives(&full_rel, &cur, &new);
            if !diff.is_empty() {
                files.push(diff);
            }
        }
    }

    let content = content_differences(production_root, preview_root);
    let mut files_not_compared = not_compared.into_inner();
    files_not_compared.extend(content.unreadable);
    let folder_fingerprints = folder_fingerprints(production_root, &content.only_in_current);
    ConfigDifferences {
        folder_fingerprints,
        carried_over: CARRIED_OVER.iter().map(|c| c.replace('\\', "/")).collect(),
        files_only_in_current,
        files,
        content_only_in_current: content.only_in_current,
        files_differing: content.differing,
        files_differing_for_review: content.for_review,
        files_not_compared,
    }
}

/// Content entries a [`compare`] run now would list as left behind or
/// differing that `recorded` (the reviewed report) doesn't: production gained
/// them after the preview was built (new mail, a new certificate, an edited
/// `sendmail.ini`), so nobody has reviewed losing them.
pub fn content_added_since(
    production_root: &Path,
    preview_root: &Path,
    recorded: &ConfigDifferences,
) -> Vec<String> {
    let now = content_differences(production_root, preview_root);
    let mut added: Vec<String> = now
        .only_in_current
        .into_iter()
        .chain(now.differing)
        .filter(|p| {
            !recorded.content_only_in_current.contains(p) && !recorded.files_differing.contains(p)
        })
        .collect();
    // A folder listed whole summarizes everything under it: review is bound to
    // its recursive content, not to the one-line label.
    for entry in recorded
        .content_only_in_current
        .iter()
        .filter(|e| e.ends_with('/'))
    {
        let current = folder_fingerprint(&production_root.join(entry.trim_end_matches('/')));
        if recorded.folder_fingerprints.get(entry) != Some(&current) {
            added.push(format!("{entry} (contents changed)"));
        }
    }
    added
}

fn folder_fingerprints(production_root: &Path, listed: &[String]) -> BTreeMap<String, String> {
    listed
        .iter()
        .filter(|e| e.ends_with('/'))
        .map(|e| {
            (
                e.clone(),
                folder_fingerprint(&production_root.join(e.trim_end_matches('/'))),
            )
        })
        .collect()
}

/// SHA-256 over every file's relative path, size and content hash under `dir`
/// (scratch folders excluded, as in [`folder_has_files`]); `absent` if the
/// folder is gone. An unreadable entry is folded in by its error, so a change
/// in readability also changes the result.
pub(crate) fn folder_fingerprint(dir: &Path) -> String {
    if !dir.is_dir() {
        return "absent".to_string();
    }
    let mut lines = Vec::new();
    for entry in walkdir::WalkDir::new(dir)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            !(e.depth() > 0
                && e.file_type().is_dir()
                && SCRATCH_FOLDERS.contains(
                    &e.file_name()
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .as_str(),
                ))
        })
    {
        match entry {
            Ok(e) if e.file_type().is_file() => {
                let rel = e.path().strip_prefix(dir).unwrap_or(e.path());
                let hash = crate::hash::sha256_file(e.path())
                    .unwrap_or_else(|err| format!("unreadable:{err}"));
                let len = e.metadata().map(|m| m.len()).unwrap_or(0);
                lines.push(format!("{}|{len}|{hash}", rel.to_string_lossy()));
            }
            Ok(_) => {}
            Err(err) => lines.push(format!("error|{err}")),
        }
    }
    crate::hash::sha256_bytes(
        lines
            .join(
                "
",
            )
            .as_bytes(),
    )
}

/// This tool's own set-aside folders at the top of an install: not content.
const OWN_PREFIXES: &[&str] = &[
    "php-previous-",
    "php-failed-",
    "php-incoming-",
    "mysql-previous-",
    "mysql-failed-",
    "mysql-incoming-",
    "phpmyadmin-previous-",
    "phpmyadmin-failed-",
    "phpmyadmin-incoming-",
    "tomcat-previous-",
    "tomcat-failed-",
    "tomcat-incoming-",
    crate::mailpit_update::layout::PREVIOUS_PREFIX,
    crate::mailpit_update::layout::FAILED_PREFIX,
    crate::mailpit_update::layout::INCOMING_PREFIX,
    crate::component_swap::DELETING_PREFIX,
];

/// Carried by the promote (htdocs is resynced, the data folder restored; a
/// Mailpit of this tool's is carried into the preview by
/// `mailpit_update::carry`, and its messages stay in the rollback folder),
/// compared setting by setting above (`apache\conf`), or checked by
/// [`extensions_only_in`] (`php\ext`, `apache\modules`). `tmp` is scratch.
const COVERED_FOLDERS: &[&str] = &[
    "php-versions",
    "mailpit",
    "htdocs",
    "tmp",
    "mysql\\data",
    "apache\\conf",
    "php\\ext",
    "apache\\modules",
];

/// Folders, at any depth, whose contents come and go while the servers run.
const SCRATCH_FOLDERS: &[&str] = &["logs", "log", "tmp", "temp", "cache", "sessions"];

/// Folders the new XAMPP's own program files replace wholesale. A file only
/// production has there is normally an old vendor file the new version
/// dropped (a DLL, a Perl module, a phpMyAdmin class), so only settings and
/// certificates are listed; the main configs are compared setting by
/// setting above, and phpMyAdmin's config is carried.
const PROGRAM_FOLDERS: &[&str] = &[
    "apache",
    "php",
    "mysql",
    "perl",
    "phpmyadmin",
    "tomcat",
    "install",
    "licenses",
    "locale",
    "src",
    "contrib",
    "img",
];

/// The operator's own content inside a program folder.
const CONTENT_IN_PROGRAM_FOLDERS: &[&str] = &["tomcat\\webapps"];

/// The applications Tomcat ships in `webapps`: vendor defaults, not the
/// operator's own content (anything else in `webapps` is theirs).
const STOCK_TOMCAT_WEBAPPS: &[&str] = &[
    "tomcat\\webapps\\root",
    "tomcat\\webapps\\docs",
    "tomcat\\webapps\\examples",
    "tomcat\\webapps\\host-manager",
    "tomcat\\webapps\\manager",
];

/// Vendor-managed code with no operator settings (phpMyAdmin's composer
/// `vendor` tree and `libraries`), plus Tomcat's stock apps: a file the new
/// version lacks is a dropped vendor file, not something lost.
const VENDOR_MANAGED_FOLDERS: &[&str] = &["phpmyadmin\\vendor", "phpmyadmin\\libraries"];

/// Files the XAMPP installer writes at the top of an install (uninstaller,
/// control-panel state, helper scripts). A ZIP-based install doesn't have
/// them; they're listed for review, not counted as lost content.
const INSTALLER_FILES: &[&str] = &[
    "ctlscript.bat",
    "killprocess.bat",
    "uninstall.dat",
    "uninstall.exe",
    "properties.ini",
    "xampp_shell.bat",
    "xampp-control.ini",
    "xampp-control.log",
    "img",
];

fn is_vendor_managed(rel_lower: &str) -> bool {
    under(rel_lower, VENDOR_MANAGED_FOLDERS) || under(rel_lower, STOCK_TOMCAT_WEBAPPS)
}

/// Settings and certificates, listed even in program folders.
pub(crate) const SETTINGS_EXTENSIONS: &[&str] = &[
    "ini",
    "conf",
    "cnf",
    "cfg",
    "config",
    "xml",
    "properties",
    "pem",
    "crt",
    "cer",
    "der",
    "key",
    "p12",
    "pfx",
    "htpasswd",
    "htaccess",
];

/// Program and documentation files a new vendor version is expected to
/// change; a copy that differs from the new install's isn't listed.
const VENDOR_FILE_EXTENSIONS: &[&str] = &[
    "exe", "dll", "so", "ocx", "sys", "pdb", "lib", "chm", "hlp", "txt", "md", "htm", "html",
    "pdf", "png", "gif", "jpg", "jpeg", "ico", "bmp",
];

#[derive(Default)]
struct ContentDifferences {
    only_in_current: Vec<String>,
    differing: Vec<String>,
    unreadable: Vec<String>,
    /// See [`ConfigDifferences::files_differing_for_review`].
    for_review: Vec<String>,
}

fn extension_in(name: &str, list: &[&str]) -> bool {
    let lower = name.to_ascii_lowercase();
    // `.htaccess` / `.htpasswd` are all extension.
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    list.contains(&ext)
}

fn under(rel_lower: &str, folders: &[&str]) -> bool {
    folders.iter().any(|f| {
        rel_lower == *f
            || rel_lower
                .strip_prefix(f)
                .is_some_and(|rest| rest.starts_with('\\'))
    })
}

pub(crate) fn is_program_area(rel_lower: &str) -> bool {
    (under(rel_lower, PROGRAM_FOLDERS) && !under(rel_lower, CONTENT_IN_PROGRAM_FOLDERS))
        || under(rel_lower, STOCK_TOMCAT_WEBAPPS)
}

/// [`top_level_only_in`] and [`extensions_only_in`], plus everything production has nested in folders
/// both trees have: files (or whole folders) the preview lacks, and files
/// whose content differs from the preview's. Program folders contribute only
/// their settings files the preview lacks (see [`PROGRAM_FOLDERS`]).
fn content_differences(production_root: &Path, preview_root: &Path) -> ContentDifferences {
    let mut out = ContentDifferences::default();
    for name in top_level_only_in(production_root, preview_root) {
        if INSTALLER_FILES.contains(&name.trim_end_matches('/').to_ascii_lowercase().as_str()) {
            out.for_review.push(name);
        } else {
            out.only_in_current.push(name);
        }
    }
    let Ok(entries) = std::fs::read_dir(production_root) else {
        return out;
    };
    let (mut tops, mut top_files) = (Vec::new(), Vec::new());
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        match entry.file_type() {
            Ok(t) if t.is_dir() => tops.push(name),
            Ok(t) if t.is_file() => top_files.push(name),
            _ => {}
        }
    }
    tops.sort();
    top_files.sort();
    // Top-level files (xampp-control.ini, properties.ini, the .bat helpers)
    // differ on nearly every install: listed for review only.
    for name in top_files {
        let lower = name.to_ascii_lowercase();
        let new = preview_root.join(&name);
        if OWN_PREFIXES.iter().any(|p| lower.starts_with(p))
            || extension_in(&name, VENDOR_FILE_EXTENSIONS)
            || extension_in(&name, &["log"])
            || !new.is_file()
        {
            continue;
        }
        review_if_differs(
            &production_root.join(&name),
            &new,
            production_root,
            &name,
            &mut out,
        );
    }
    let mut nested = Vec::new();
    for top in tops {
        let lower = top.to_ascii_lowercase();
        // A folder only production has is listed whole by top_level_only_in.
        if OWN_PREFIXES.iter().any(|p| lower.starts_with(p))
            || under(&lower, COVERED_FOLDERS)
            || !preview_root.join(&top).is_dir()
        {
            continue;
        }
        scan_shared_folder(production_root, preview_root, &top, &mut nested, &mut out);
    }
    out.only_in_current.extend(nested);
    apache_conf_files_differing(production_root, preview_root, &mut out);
    let extensions = extensions_only_in(production_root, preview_root, &mut out.unreadable);
    out.only_in_current.extend(extensions);
    out
}

/// Settings and key files under `apache\conf` besides the `.conf` files
/// (which are compared setting by setting in [`compare`]): certificates,
/// keys, `openssl.cnf`, `mime.types`, `magic`.
const APACHE_CONF_KEY_EXTENSIONS: &[&str] = &[
    "crt", "key", "pem", "cer", "der", "crl", "csr", "cnf", "types", "p12", "pfx",
];
const APACHE_CONF_KEY_NAMES: &[&str] = &["magic", "mime.types"];

fn is_apache_conf_key_file(name: &str) -> bool {
    APACHE_CONF_KEY_NAMES.contains(&name.to_ascii_lowercase().as_str())
        || extension_in(name, APACHE_CONF_KEY_EXTENSIONS)
}

/// Files under `apache\conf` both trees have, that aren't `.conf` files, whose
/// name marks them as settings or keys and whose production copy differs: a
/// hand-installed `ssl.crt\server.crt` / `ssl.key\server.key` (a trusted
/// localhost certificate) or an edited `mime.types`. The promote would use the
/// new install's stock copy, so they're listed as differing, which offers
/// "use my copy". Unreadable listings are reported by [`compare`] already.
fn apache_conf_files_differing(
    production_root: &Path,
    preview_root: &Path,
    out: &mut ContentDifferences,
) {
    let dir = production_root.join(APACHE_CONF_DIR);
    if !dir.is_dir() {
        return;
    }
    for entry in walkdir::WalkDir::new(&dir)
        .min_depth(1)
        .sort_by_file_name()
        .into_iter()
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if !is_apache_conf_key_file(&name) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(production_root) else {
            continue;
        };
        let rel_lower = rel
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        if CARRIED_OVER
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&rel_lower))
        {
            continue;
        }
        let new = preview_root.join(rel);
        if !new.is_file() {
            // Only production has it: listed by `compare` as left behind.
            continue;
        }
        let shown = rel.to_string_lossy().replace('\\', "/");
        match same_content(entry.path(), &new, production_root) {
            Ok(true) => {}
            Ok(false) => out.differing.push(shown),
            Err(e) => out.unreadable.push(format!("{shown} ({e})")),
        }
    }
}

fn scan_shared_folder(
    production_root: &Path,
    preview_root: &Path,
    top: &str,
    only_in_current: &mut Vec<String>,
    out: &mut ContentDifferences,
) {
    let shown = |rel: &Path| rel.to_string_lossy().replace('\\', "/");
    let mut walk = walkdir::WalkDir::new(production_root.join(top))
        .min_depth(1)
        .sort_by_file_name()
        .into_iter();
    while let Some(entry) = walk.next() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                // Unlisted content can't be said to carry over.
                let at = e
                    .path()
                    .and_then(|p| p.strip_prefix(production_root).ok())
                    .map(shown)
                    .unwrap_or_else(|| format!("{top}/"));
                out.unreadable.push(format!("{at} ({e})"));
                continue;
            }
        };
        let Ok(rel) = entry.path().strip_prefix(production_root) else {
            continue;
        };
        let rel_lower = rel
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        let name = entry.file_name().to_string_lossy();
        let program = is_program_area(&rel_lower);
        if entry.file_type().is_dir() {
            if under(&rel_lower, COVERED_FOLDERS)
                || SCRATCH_FOLDERS.contains(&name.to_ascii_lowercase().as_str())
            {
                walk.skip_current_dir();
            } else if !program && !preview_root.join(rel).is_dir() {
                // A whole folder only production has: one entry, not every file.
                if folder_has_files(entry.path()) {
                    only_in_current.push(format!("{}/", shown(rel)));
                }
                walk.skip_current_dir();
            }
            continue;
        }
        if !entry.file_type().is_file()
            || INI_FILES
                .iter()
                .chain(CARRIED_OVER)
                .any(|c| c.eq_ignore_ascii_case(&rel_lower))
        {
            continue;
        }
        if program && !extension_in(&name, SETTINGS_EXTENSIONS) {
            if !preview_root.join(rel).is_file() && !is_vendor_managed(&rel_lower) {
                only_in_current.push(shown(rel));
            }
            continue;
        }
        let new = preview_root.join(rel);
        if !new.is_file() {
            if !is_vendor_managed(&rel_lower) {
                only_in_current.push(shown(rel));
            }
            continue;
        }
        if program {
            // Vendor settings (apache/bin/openssl.cnf) usually change with
            // the version: listed for review only.
            review_if_differs(entry.path(), &new, production_root, &shown(rel), out);
            continue;
        }
        if extension_in(&name, VENDOR_FILE_EXTENSIONS) {
            continue;
        }
        match same_content(entry.path(), &new, production_root) {
            Ok(true) => {}
            Ok(false) => out.differing.push(shown(rel)),
            Err(e) => out.unreadable.push(format!("{} ({e})", shown(rel))),
        }
    }
}

/// Adds `shown` to the review-only list when production's copy differs (or
/// can't be read); never to the counted lists.
fn review_if_differs(
    current: &Path,
    new: &Path,
    production_root: &Path,
    shown: &str,
    out: &mut ContentDifferences,
) {
    match same_content(current, new, production_root) {
        Ok(true) => {}
        Ok(false) => out.for_review.push(shown.to_string()),
        Err(e) => out
            .for_review
            .push(format!("{shown} (couldn't be read: {e})")),
    }
}

fn folder_has_files(dir: &Path) -> bool {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_entry(|e| {
            !(e.file_type().is_dir()
                && SCRATCH_FOLDERS.contains(
                    &e.file_name()
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .as_str(),
                ))
        })
        // An unreadable entry may hold content: count it.
        .any(|e| e.map_or(true, |e| e.file_type().is_file()))
}

/// Same bytes, or (for small text) the same once install paths and line
/// endings are normalized: a vendor file relocated to production's folder
/// isn't a difference.
fn same_content(current: &Path, new: &Path, production_root: &Path) -> std::io::Result<bool> {
    const TEXT_LIMIT: u64 = 1024 * 1024;
    let (cur_len, new_len) = (
        std::fs::metadata(current)?.len(),
        std::fs::metadata(new)?.len(),
    );
    if cur_len == new_len && crate::hash::sha256_file(current)? == crate::hash::sha256_file(new)? {
        return Ok(true);
    }
    if cur_len > TEXT_LIMIT || new_len > TEXT_LIMIT {
        return Ok(false);
    }
    let normalize = |bytes: Vec<u8>| {
        String::from_utf8(bytes)
            .ok()
            .map(|text| normalize_roots(&text, production_root).replace("\r\n", "\n"))
    };
    Ok(
        match (
            normalize(std::fs::read(current)?),
            normalize(std::fs::read(new)?),
        ) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        },
    )
}

/// Top-level entries the promote doesn't carry and the preview doesn't have.
/// `htdocs` (resynced) is carried; this tool's own leftovers aren't content.
fn top_level_only_in(production_root: &Path, preview_root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(production_root) {
        let mut names: Vec<String> = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for name in names {
            let lower = name.to_ascii_lowercase();
            if lower == "htdocs" || OWN_PREFIXES.iter().any(|p| lower.starts_with(p)) {
                continue;
            }
            if !preview_root.join(&name).exists() {
                let dir = production_root.join(&name).is_dir();
                out.push(if dir { format!("{name}/") } else { name });
            }
        }
    }
    out
}

/// Files under `php\ext` / `apache\modules` only production has.
fn extensions_only_in(
    production_root: &Path,
    preview_root: &Path,
    unreadable: &mut Vec<String>,
) -> Vec<String> {
    let mut out = Vec::new();
    for dir in ["php\\ext", "apache\\modules"] {
        let new = relative_files(&preview_root.join(dir), preview_root, unreadable);
        for rel in relative_files(&production_root.join(dir), production_root, unreadable) {
            if !new.iter().any(|n| n.eq_ignore_ascii_case(&rel)) {
                out.push(format!(
                    "{}/{}",
                    dir.replace('\\', "/"),
                    rel.replace('\\', "/")
                ));
            }
        }
    }
    out
}

/// What the preview took from production, by path relative to the install:
/// a SHA-256 or `absent`. Covers the configs it rewrites or carries, this
/// tool's HTTPS and local-domain files, and each component's program (a PHP,
/// MariaDB or phpMyAdmin update changes it). An unreadable file is an error.
pub fn production_fingerprint(production_root: &Path) -> Result<BTreeMap<String, String>> {
    let mut paths: BTreeSet<String> = BTreeSet::new();
    paths.extend(CARRIED_OVER.iter().map(|p| p.to_string()));
    paths.extend(crate::isolate::CONFIG_FILES.iter().map(|p| p.to_string()));
    paths.extend(INI_FILES.iter().map(|p| p.to_string()));
    for rel in crate::local_https::apache_conf::SSL_CONFIGS {
        paths.insert(format!("{APACHE_CONF_DIR}\\{}", rel.replace('/', "\\")));
    }
    paths.insert(format!(
        "{APACHE_CONF_DIR}\\{}",
        crate::local_sites::conf::SITES_CONF.replace('/', "\\")
    ));
    for path in crate::local_https::production_apply_paths(production_root) {
        if let Ok(rel) = path.strip_prefix(production_root) {
            paths.insert(rel.to_string_lossy().replace('/', "\\"));
        }
    }
    // A Mailpit set up by this tool is carried into the preview from here.
    paths.insert(format!(
        "{}\\{}",
        crate::mailpit_update::layout::DIR_NAME,
        crate::mailpit_update::layout::JSON_NAME
    ));
    paths.extend(
        [
            "php\\php.exe",
            "mysql\\bin\\mysqld.exe",
            "phpMyAdmin\\libraries\\classes\\Version.php",
            "phpMyAdmin\\src\\Version.php",
        ]
        .map(str::to_string),
    );
    let mut out = BTreeMap::new();
    for rel in paths {
        let path = production_root.join(&rel);
        let value = match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => crate::hash::sha256_file(&path)?,
            Ok(_) => "not a file".to_string(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => "absent".to_string(),
            Err(e) => {
                return Err(crate::error::MigrateError::GateBlocked(format!(
                    "{} can't be read to check it against the preview ({e})",
                    path.display()
                )))
            }
        };
        out.insert(rel.replace('\\', "/"), value);
    }
    Ok(out)
}

/// Paths whose content differs from `recorded` (or that `recorded` lacks).
pub fn production_drift(
    production_root: &Path,
    recorded: &BTreeMap<String, String>,
) -> Result<Vec<String>> {
    let now = production_fingerprint(production_root)?;
    Ok(now
        .iter()
        .filter(|(rel, value)| recorded.get(*rel) != Some(value))
        .map(|(rel, _)| rel.clone())
        .collect())
}

/// Files under `dir`, relative to it. What couldn't be read is added to
/// `unreadable` (forward slashes, relative to `report_root`), never skipped
/// silently: it would otherwise be left in the rollback folder unlisted. A
/// missing `dir` has no files.
fn relative_files(
    dir: &Path,
    report_root: &Path,
    unreadable: &mut Vec<String>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if !dir.exists() {
        return out;
    }
    for entry in walkdir::WalkDir::new(dir) {
        match entry {
            Ok(e) if e.file_type().is_file() => {
                if let Ok(rel) = e.path().strip_prefix(dir) {
                    out.insert(rel.to_string_lossy().to_string());
                }
            }
            Ok(_) => {}
            Err(e) => {
                let path = e.path().unwrap_or(dir);
                let shown = path
                    .strip_prefix(report_root)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace('\\', "/");
                unreadable.push(format!("{shown} (couldn't be read: {e})"));
            }
        }
    }
    out
}

/// Active `key = value` lines per `[section]`. Repeated keys (php.ini's
/// `extension=`) keep every value.
fn parse_ini(text: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let (key, value) = match line.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (line, ""),
        };
        let value = value.trim_matches('"').to_string();
        out.entry(format!("[{section}] {}", key.to_ascii_lowercase()))
            .or_default()
            .insert(value);
    }
    out
}

fn diff_ini(rel: &str, current: &str, new: &str) -> FileDifferences {
    let cur = parse_ini(current);
    let new = parse_ini(new);
    let show = |vals: &BTreeSet<String>| vals.iter().cloned().collect::<Vec<_>>().join(", ");
    let mut diff = FileDifferences {
        file: rel.replace('\\', "/"),
        ..Default::default()
    };
    for (key, cur_vals) in &cur {
        match new.get(key) {
            None => diff
                .only_in_current
                .push(format!("{key} = {}", show(cur_vals))),
            Some(new_vals) if new_vals != cur_vals => {
                if cur_vals.len() > 1 || new_vals.len() > 1 {
                    // Multi-valued (e.g. extension=): report entries, not one blob.
                    for v in cur_vals.difference(new_vals) {
                        diff.only_in_current.push(format!("{key} = {v}"));
                    }
                    for v in new_vals.difference(cur_vals) {
                        diff.only_in_new.push(format!("{key} = {v}"));
                    }
                } else {
                    diff.changed.push(ChangedSetting {
                        setting: key.clone(),
                        current: show(cur_vals),
                        new: show(new_vals),
                    });
                }
            }
            _ => {}
        }
    }
    for (key, new_vals) in &new {
        if !cur.contains_key(key) {
            diff.only_in_new.push(format!("{key} = {}", show(new_vals)));
        }
    }
    diff
}

/// Apache configs as a set of active directive lines (whitespace
/// collapsed, order ignored).
fn directive_lines(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

fn diff_directives(rel: &str, current: &str, new: &str) -> FileDifferences {
    let cur = directive_lines(current);
    let new = directive_lines(new);
    FileDifferences {
        file: rel.replace('\\', "/"),
        only_in_current: cur.difference(&new).cloned().collect(),
        only_in_new: new.difference(&cur).cloned().collect(),
        changed: Vec::new(),
    }
}

pub fn save(diff: &ConfigDifferences, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(diff)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("xampp-toolbox-cfgdiff-{tag}-{nanos}"))
    }

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn differing_certificates_and_keys_under_apache_conf_are_listed_identical_ones_are_not() {
        let root = temp_root("apachekeys");
        let (prod, preview) = (root.join("prod"), root.join("preview"));
        write(&prod, "apache/conf/ssl.crt/server.crt", "MY CERT");
        write(&preview, "apache/conf/ssl.crt/server.crt", "STOCK CERT");
        write(&prod, "apache/conf/ssl.key/server.key", "MY KEY");
        write(&preview, "apache/conf/ssl.key/server.key", "STOCK KEY");
        write(&prod, "apache/conf/magic", "0 string edited");
        write(&preview, "apache/conf/magic", "0 string stock");
        write(&prod, "apache/conf/openssl.cnf", "[req]\n");
        write(&preview, "apache/conf/openssl.cnf", "[req]\n");
        write(&prod, "apache/conf/ssl.csr/server.csr", "SAME");
        write(&preview, "apache/conf/ssl.csr/server.csr", "SAME");
        // Not a settings or key file: not listed even though it differs.
        write(&prod, "apache/conf/readme.txt", "mine");
        write(&preview, "apache/conf/readme.txt", "stock");

        let d = compare(&prod, &preview);
        assert_eq!(
            d.files_differing,
            [
                "apache/conf/magic",
                "apache/conf/ssl.crt/server.crt",
                "apache/conf/ssl.key/server.key",
            ],
        );
        assert!(
            d.files_only_in_current.is_empty(),
            "{:?}",
            d.files_only_in_current
        );
        // Recorded as reviewed: nothing new; a later certificate change is.
        assert!(content_added_since(&prod, &preview, &d).is_empty());
        write(&prod, "apache/conf/ssl.csr/server.csr", "CHANGED");
        assert_eq!(
            content_added_since(&prod, &preview, &d),
            ["apache/conf/ssl.csr/server.csr"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ini_diff_separates_lost_changed_and_new_settings() {
        let current = "[PHP]\r\nmemory_limit=512M\r\nupload_max_filesize = 64M\r\nextension=gd\r\nextension=intl\r\n; comment=1\r\n";
        let new = "[PHP]\r\nmemory_limit = 128M\r\nextension=gd\r\nextension=zip\r\nzend.exception_ignore_args = On\r\n";
        let d = diff_ini("php\\php.ini", current, new);
        assert_eq!(d.file, "php/php.ini");
        assert_eq!(
            d.changed,
            vec![ChangedSetting {
                setting: "[php] memory_limit".into(),
                current: "512M".into(),
                new: "128M".into()
            }]
        );
        assert!(d
            .only_in_current
            .contains(&"[php] upload_max_filesize = 64M".to_string()));
        assert!(d
            .only_in_current
            .contains(&"[php] extension = intl".to_string()));
        assert!(d.only_in_new.contains(&"[php] extension = zip".to_string()));
        assert!(d
            .only_in_new
            .contains(&"[php] zend.exception_ignore_args = On".to_string()));
        assert!(!d.only_in_current.iter().any(|s| s.contains("comment")));
    }

    #[test]
    fn same_settings_with_different_paths_and_spacing_are_not_differences() {
        let prod = temp_root("same");
        let preview = temp_root("same-preview");
        let prod_fwd = prod.to_string_lossy().replace('\\', "/");
        // Production references its own root; the preview was rewritten to
        // the same root (see production_config), so both normalize equally.
        write(
            &prod,
            "mysql\\bin\\my.ini",
            &format!("[mysqld]\r\ndatadir = \"{prod_fwd}/mysql/data\"\r\n"),
        );
        write(
            &preview,
            "mysql\\bin\\my.ini",
            &format!("[mysqld]\r\ndatadir=\"{prod_fwd}/mysql/data\"\r\n"),
        );
        write(
            &prod,
            "apache\\conf\\httpd.conf",
            "Listen 80\r\nServerName   localhost:80\r\n",
        );
        write(
            &preview,
            "apache\\conf\\httpd.conf",
            "Listen 80\r\nServerName localhost:80\r\n",
        );
        let d = compare(&prod, &preview);
        assert!(d.files.is_empty(), "{:?}", d.files);
        assert!(d.files_only_in_current.is_empty());
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    #[test]
    fn reports_custom_apache_files_and_directives_but_not_carried_vhosts() {
        let prod = temp_root("apache");
        let preview = temp_root("apache-preview");
        write(
            &prod,
            "apache\\conf\\httpd.conf",
            "Listen 80\r\nLoadModule rewrite_module modules/mod_rewrite.so\r\n",
        );
        write(
            &preview,
            "apache\\conf\\httpd.conf",
            "Listen 80\r\n#LoadModule rewrite_module modules/mod_rewrite.so\r\n",
        );
        write(&prod, "apache\\conf\\ssl.crt\\mysite.crt", "cert");
        write(
            &prod,
            "apache\\conf\\extra\\httpd-vhosts.conf",
            "<VirtualHost *:80>\r\n</VirtualHost>\r\n",
        );
        write(
            &preview,
            "apache\\conf\\extra\\httpd-vhosts.conf",
            "# stock\r\n",
        );

        let d = compare(&prod, &preview);
        assert_eq!(
            d.files_only_in_current,
            vec!["apache/conf/ssl.crt/mysite.crt".to_string()]
        );
        let httpd = d
            .files
            .iter()
            .find(|f| f.file == "apache/conf/httpd.conf")
            .unwrap();
        assert_eq!(
            httpd.only_in_current,
            vec!["LoadModule rewrite_module modules/mod_rewrite.so".to_string()]
        );
        assert!(
            !d.files
                .iter()
                .any(|f| f.file.ends_with("httpd-vhosts.conf")),
            "carried over, so not reported"
        );
        assert_eq!(d.not_carried_over_count(), 2);
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    #[test]
    fn the_stock_forward_slash_root_is_the_same_path_as_the_production_root() {
        let prod = temp_root("stockroot-prod");
        let preview = temp_root("stockroot-preview");
        let fwd = prod.display().to_string().replace(char::from(92), "/");
        let production_conf = [
            format!("LoadFile \"{fwd}/php/php8ts.dll\""),
            format!("Alias /xampp \"{fwd}/htdocs/xampp\""),
        ];
        write(
            &prod,
            "apache/conf/extra/httpd-xampp.conf",
            &production_conf.join("\n"),
        );
        let stock_conf = [
            "LoadFile \"/xampp/php/php8ts.dll\"",
            "Alias /xampp \"/xampp/htdocs/xampp\"",
        ];
        write(
            &preview,
            "apache/conf/extra/httpd-xampp.conf",
            &stock_conf.join("\n"),
        );
        let d = compare(&prod, &preview);
        assert!(d.files.is_empty(), "{:?}", d.files);
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    #[test]
    fn stock_vendor_files_and_installer_leftovers_are_not_counted_as_lost() {
        let prod = temp_root("vendor-prod");
        let preview = temp_root("vendor-preview");
        for root in [&prod, &preview] {
            for dir in [
                "htdocs",
                "tmp",
                "mysql/data",
                "tomcat/webapps/ROOT",
                "phpMyAdmin/vendor",
            ] {
                std::fs::create_dir_all(root.join(dir)).unwrap();
            }
        }
        // Vendor defaults the new version lacks or changed.
        write(&prod, "tomcat/webapps/ROOT/tomcat.css", "old");
        write(&preview, "tomcat/webapps/ROOT/tomcat.css", "new");
        write(&prod, "tomcat/webapps/ROOT/WEB-INF/web.xml", "old");
        write(&prod, "phpMyAdmin/vendor/pragmarx/phpunit.xml", "x");
        write(&prod, "uninstall.exe", "x");
        write(&prod, "xampp-control.ini", "x");
        // The operator's own content.
        write(&prod, "tomcat/webapps/myapp/index.jsp", "mine");
        write(&prod, "tenon-bulk.zip", "mine");
        let d = compare(&prod, &preview);
        assert_eq!(
            d.content_only_in_current,
            ["tenon-bulk.zip", "tomcat/webapps/myapp/"]
        );
        assert!(d.files_differing.is_empty(), "{:?}", d.files_differing);
        assert!(d
            .files_differing_for_review
            .contains(&"uninstall.exe".to_string()));
        assert_eq!(d.not_carried_over_count(), 2, "{d:?}");
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    #[test]
    fn content_only_production_has_is_reported_not_silently_left_behind() {
        let prod = temp_root("content-prod");
        let preview = temp_root("content-preview");
        for root in [&prod, &preview] {
            for dir in ["htdocs", "php/ext", "apache/modules", "mysql/bin", "tmp"] {
                std::fs::create_dir_all(root.join(dir)).unwrap();
            }
            write(root, "php/ext/php_mysqli.dll", "x");
        }
        std::fs::create_dir_all(prod.join("projects/shop")).unwrap();
        std::fs::create_dir_all(prod.join("php-previous-1a2b")).unwrap();
        std::fs::create_dir_all(prod.join("tomcat-incoming-9.0.124")).unwrap();
        std::fs::create_dir_all(prod.join("tomcat-previous-8.5.96")).unwrap();
        for own in [
            "mailpit-incoming-1.35.0",
            "mailpit-previous-1.34.0",
            "mailpit-failed-20261128-101500",
        ] {
            std::fs::create_dir_all(prod.join(own)).unwrap();
        }
        write(&prod, "php/ext/php_xdebug.dll", "x");
        write(&prod, "apache/modules/mod_custom.so", "x");
        write(&prod, "htdocs/only-in-prod.php", "x");
        let diff = compare(&prod, &preview);
        assert_eq!(
            diff.content_only_in_current,
            [
                "projects/",
                "php/ext/php_xdebug.dll",
                "apache/modules/mod_custom.so"
            ]
        );
        assert!(diff.summary().contains("projects/"), "{}", diff.summary());
        assert!(diff.not_carried_over_count() >= 3);
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    /// Both trees have `sendmail/` and `MercuryMail/`; only production
    /// customized `sendmail.ini`, added a certificate there and received
    /// mail. All of it would be left only in the rollback folder.
    #[test]
    fn nested_content_in_a_shared_folder_is_reported() {
        let prod = temp_root("nested-prod");
        let preview = temp_root("nested-preview");
        for root in [&prod, &preview] {
            write(root, "sendmail/sendmail.exe", "vendor program");
            write(root, "sendmail/README.txt", "vendor readme");
            write(root, "MercuryMail/MAIL/admin/welcome.cnm", "stock message");
            write(
                root,
                "MercuryMail/mercury.ini",
                "[Mercury]\r\nhost=localhost\r\n",
            );
        }
        write(
            &preview,
            "sendmail/sendmail.ini",
            "[sendmail]\r\nsmtp_server=localhost\r\n",
        );
        write(
            &prod,
            "sendmail/sendmail.ini",
            "[sendmail]\r\nsmtp_server=smtp.example.com\r\nauth_username=dev\r\n",
        );
        write(
            &prod,
            "sendmail/certs/custom-certs.pem",
            "-----BEGIN CERTIFICATE-----",
        );
        write(
            &prod,
            "MercuryMail/MAIL/admin/new-message.cnm",
            "mail after the backup",
        );
        write(&prod, "MercuryMail/MAIL/bob/first.cnm", "a new mailbox");

        let d = compare(&prod, &preview);
        assert_eq!(
            d.content_only_in_current,
            [
                "MercuryMail/MAIL/admin/new-message.cnm",
                "MercuryMail/MAIL/bob/",
                "sendmail/certs/",
            ],
        );
        assert_eq!(d.files_differing, ["sendmail/sendmail.ini"]);
        assert_eq!(d.not_carried_over_count(), 4);
        assert!(
            d.summary().contains("sendmail/sendmail.ini"),
            "{}",
            d.summary()
        );
        assert!(d.summary().contains("sendmail/certs/"), "{}", d.summary());

        // Reviewed as is: nothing new. Mail arriving later is.
        assert!(content_added_since(&prod, &preview, &d).is_empty());
        write(
            &prod,
            "MercuryMail/MAIL/admin/later.cnm",
            "after the preview",
        );
        assert_eq!(
            content_added_since(&prod, &preview, &d),
            ["MercuryMail/MAIL/admin/later.cnm"]
        );
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    /// PR-06: review of a folder listed whole is bound to what is under it.
    #[test]
    fn changes_under_a_summarized_folder_invalidate_review() {
        let prod = temp_root("pr06-prod");
        let preview = temp_root("pr06-preview");
        write(&prod, "MercuryMail/mercury.ini", "[Mercury]");
        write(&preview, "MercuryMail/mercury.ini", "[Mercury]");
        write(&prod, "MercuryMail/MAIL/user/old.msg", "old message");
        let d = compare(&prod, &preview);
        assert_eq!(d.content_only_in_current, ["MercuryMail/MAIL/"]);
        assert!(content_added_since(&prod, &preview, &d).is_empty());

        write(&prod, "MercuryMail/MAIL/user/new.msg", "new message");
        assert_eq!(content_added_since(&prod, &preview, &d).len(), 1);
        std::fs::remove_file(prod.join("MercuryMail/MAIL/user/new.msg")).unwrap();
        assert!(content_added_since(&prod, &preview, &d).is_empty());

        write(&prod, "MercuryMail/MAIL/user/old.msg", "edited message");
        assert_eq!(content_added_since(&prod, &preview, &d).len(), 1);
        write(&prod, "MercuryMail/MAIL/user/old.msg", "old message");
        std::fs::remove_file(prod.join("MercuryMail/MAIL/user/old.msg")).unwrap();
        assert_eq!(content_added_since(&prod, &preview, &d).len(), 1);
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    #[test]
    fn packages_modules_and_helper_libraries_are_counted_as_content_requiring_review() {
        let prod = temp_root("packages-prod");
        let preview = temp_root("packages-preview");
        for folder in ["php", "perl"] {
            std::fs::create_dir_all(preview.join(folder)).unwrap();
        }
        let files = [
            "php/pear/.registry/mail.reg",
            "php/pear/Mail.php",
            "perl/site/lib/Custom.pm",
            "php/CORE_RL_helper.dll",
        ];
        for file in files {
            write(&prod, file, "operator addition");
        }
        let diff = compare(&prod, &preview);
        for file in files {
            assert!(
                diff.content_only_in_current.iter().any(|p| p == file),
                "missing {file}: {:?}",
                diff.content_only_in_current
            );
        }
        assert!(diff.not_carried_over_count() >= files.len());
        let _ = std::fs::remove_dir_all(prod);
        let _ = std::fs::remove_dir_all(preview);
    }

    /// Vendor files present in both builds, relocated settings and scratch
    /// files aren't reported; missing program files still require review.
    #[test]
    fn identical_vendor_and_scratch_files_are_not_reported() {
        let prod = temp_root("quiet-prod");
        let preview = temp_root("quiet-preview");
        let prod_fwd = prod.to_string_lossy().replace('\\', "/");
        for root in [&prod, &preview] {
            write(
                root,
                "sendmail/sendmail.ini",
                "[sendmail]\r\nsmtp_server=localhost\r\n",
            );
            write(
                root,
                "FileZillaFTP/FileZilla Server.xml",
                "<FileZillaServer/>",
            );
            for dir in [
                "htdocs",
                "apache/logs",
                "tmp",
                "php/extras",
                "phpMyAdmin/libraries",
                "perl/lib",
                "mysql/data",
            ] {
                std::fs::create_dir_all(root.join(dir)).unwrap();
            }
        }
        // Relocated by the installer: the same file once paths are normalized.
        write(
            &prod,
            "MercuryMail/mercury.ini",
            &format!("path={prod_fwd}/MercuryMail\r\n"),
        );
        write(
            &preview,
            "MercuryMail/mercury.ini",
            "path=C:/xampp/MercuryMail\n",
        );
        // A new vendor sendmail.exe and docs: expected to change.
        write(&prod, "sendmail/sendmail.exe", "old build");
        write(&preview, "sendmail/sendmail.exe", "new build");
        // Files missing from the new program folders need an explicit decision:
        // they could be installed packages, modules or helper DLLs.
        write(&prod, "phpMyAdmin/libraries/Old.php", "x");
        write(&prod, "perl/lib/Old.pm", "x");
        write(&prod, "apache/bin/libssl-1_1-x64.dll", "x");
        // Scratch and carried content.
        write(&prod, "apache/logs/error.log", "x");
        write(&prod, "MercuryMail/LOGS/today.log", "x");
        write(&prod, "tmp/sess_1", "x");
        write(&prod, "htdocs/site/index.php", "x");
        write(&prod, "mysql/data/ibdata1", "x");
        write(&prod, "mysql/bin/my.ini", "[mysqld]\r\nport=3307\r\n");
        write(&preview, "mysql/bin/my.ini", "[mysqld]\r\nport=3306\r\n");

        let d = compare(&prod, &preview);
        assert!(
            d.content_only_in_current == ["apache/bin/libssl-1_1-x64.dll", "perl/lib/Old.pm"],
            "{:?}",
            d.content_only_in_current
        );
        assert!(d.files_differing.is_empty(), "{:?}", d.files_differing);
        assert!(
            d.files_not_compared.is_empty(),
            "{:?}",
            d.files_not_compared
        );
        // my.ini is compared setting by setting, not as a whole file.
        assert!(d.files.iter().any(|f| f.file == "mysql/bin/my.ini"));

        // A certificate only production has is listed, program folder or not.
        write(
            &prod,
            "php/extras/ssl/cacert.pem",
            "-----BEGIN CERTIFICATE-----",
        );
        assert_eq!(
            compare(&prod, &preview).content_only_in_current,
            [
                "apache/bin/libssl-1_1-x64.dll",
                "perl/lib/Old.pm",
                "php/extras/ssl/cacert.pem"
            ]
        );
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    /// Files that differ on nearly every install are listed for review, but
    /// neither counted nor refused (nor treated as new content later).
    #[test]
    fn top_level_and_vendor_settings_changes_are_listed_for_review_only() {
        let prod = temp_root("review-prod");
        let preview = temp_root("review-preview");
        let prod_fwd = prod.to_string_lossy().replace('\\', "/");
        for root in [&prod, &preview] {
            write(root, "readme_en.txt", "vendor readme");
            write(root, "xampp-control.exe", "vendor program");
            write(root, "tomcat/conf/server.xml", "<Server/>");
        }
        write(
            &prod,
            "xampp-control.ini",
            "[Common]\r\nEditor=code.exe\r\n",
        );
        write(
            &preview,
            "xampp-control.ini",
            "[Common]\r\nEditor=notepad.exe\r\n",
        );
        // Relocated by the installer only: not a change.
        write(
            &prod,
            "apache_start.bat",
            &format!("{prod_fwd}/apache/bin/httpd.exe\r\n"),
        );
        write(
            &preview,
            "apache_start.bat",
            "C:/xampp/apache/bin/httpd.exe\n",
        );
        write(&prod, "apache/bin/openssl.cnf", "default_bits = 4096\n");
        write(&preview, "apache/bin/openssl.cnf", "default_bits = 2048\n");
        write(
            &prod,
            "tomcat/conf/tomcat-users.xml",
            "<user name=\"dev\"/>",
        );
        write(&preview, "tomcat/conf/tomcat-users.xml", "<tomcat-users/>");
        write(&prod, "xampp-control.log", "today");
        write(&preview, "xampp-control.log", "yesterday");
        write(&prod, "apache/logs/error.log", "x");

        let d = compare(&prod, &preview);
        assert_eq!(
            d.files_differing_for_review,
            [
                "xampp-control.ini",
                "apache/bin/openssl.cnf",
                "tomcat/conf/tomcat-users.xml",
            ]
        );
        assert!(d.files_differing.is_empty(), "{:?}", d.files_differing);
        assert!(
            d.content_only_in_current.is_empty(),
            "{:?}",
            d.content_only_in_current
        );
        assert!(
            d.files_not_compared.is_empty(),
            "{:?}",
            d.files_not_compared
        );
        assert_eq!(d.not_carried_over_count(), 0);
        assert!(
            d.summary().contains("review if you customised them")
                && d.summary().contains("xampp-control.ini"),
            "{}",
            d.summary()
        );
        // Not a reason to refuse before the stop either.
        assert!(content_added_since(&prod, &preview, &ConfigDifferences::default()).is_empty());
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    #[test]
    fn a_config_that_isnt_utf8_is_listed_not_skipped() {
        let prod = temp_root("ansi-prod");
        let preview = temp_root("ansi-preview");
        std::fs::create_dir_all(prod.join("php")).unwrap();
        std::fs::write(
            prod.join("php/php.ini"),
            b"; D\xe9veloppement\nextension=xdebug\n",
        )
        .unwrap();
        write(&preview, "php/php.ini", "memory_limit=128M\n");
        let diff = compare(&prod, &preview);
        assert!(
            diff.files_not_compared
                .iter()
                .any(|f| f.starts_with("php/php.ini")),
            "{:?}",
            diff.files_not_compared
        );
        assert!(
            diff.summary().contains("COULDN'T COMPARE"),
            "{}",
            diff.summary()
        );
        assert!(diff.not_carried_over_count() >= 1);
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }

    #[test]
    fn a_change_to_production_after_the_preview_is_detected() {
        let prod = temp_root("drift-prod");
        write(
            &prod,
            "apache/conf/extra/httpd-vhosts.conf",
            "<VirtualHost *:80>\n</VirtualHost>\n",
        );
        write(&prod, "php/php.ini", "memory_limit=128M\n");
        let recorded = production_fingerprint(&prod).unwrap();
        assert!(production_drift(&prod, &recorded).unwrap().is_empty());
        write(
            &prod,
            "apache/conf/extra/httpd-vhosts.conf",
            "<VirtualHost *:80>\nServerName shop.test\n</VirtualHost>\n",
        );
        write(&prod, "php/php.exe", "updated PHP");
        assert_eq!(
            production_drift(&prod, &recorded).unwrap(),
            ["apache/conf/extra/httpd-vhosts.conf", "php/php.exe"]
        );
        let _ = std::fs::remove_dir_all(&prod);
    }

    #[test]
    fn carry_over_copies_production_vhosts_into_the_preview() {
        let prod = temp_root("carry");
        let preview = temp_root("carry-preview");
        write(
            &prod,
            "apache\\conf\\extra\\httpd-vhosts.conf",
            "<VirtualHost *:80>\r\nServerName shop.test\r\n</VirtualHost>\r\n",
        );
        write(
            &preview,
            "apache\\conf\\extra\\httpd-vhosts.conf",
            "# stock\r\n",
        );
        let copied = carry_over(&prod, &preview).unwrap();
        assert_eq!(
            copied,
            vec!["apache/conf/extra/httpd-vhosts.conf".to_string()]
        );
        let text = std::fs::read_to_string(preview.join("apache\\conf\\extra\\httpd-vhosts.conf"))
            .unwrap();
        assert!(text.contains("shop.test"));
        let _ = std::fs::remove_dir_all(&prod);
        let _ = std::fs::remove_dir_all(&preview);
    }
}
