//! Carrying forward what a full upgrade would otherwise drop.
//!
//! The promoted install is the new vendor tree plus a few things carried from
//! production. Everything else production has (extensions you enabled, an
//! `Alias` for one of your sites, a character set in `my.ini`, a certificate
//! folder, `php7/`) is left only in the rollback folder. The differences
//! report lists those; this module turns each one into a *candidate* the
//! person can decide on:
//!
//! * **Carry**: the item is added to the promotion preview, so the swap brings
//!   it along (a setting is merged into the new file, a Windows file or folder
//!   is copied in).
//! * **Leave**: the person will handle it (or doesn't need it); the upgrade
//!   may go ahead and the item stays in the rollback folder.
//!
//! Choices are saved in the work folder and applied every time the Assembly
//! preview is built. Because a carried item is *in* the preview, the
//! differences report simply stops listing it, so "what is still undecided"
//! is whatever the next report still shows.
//!
//! Safety rules, all enforced here and not in the screens:
//! * a setting is only carried where the new install can use it (an
//!   extension needs its DLL in the new PHP; a Windows file a directive names
//!   must exist, or be carried along with it; MariaDB options are limited to
//!   a list of well-known ones, since an option a newer server doesn't know
//!   stops it starting);
//! * nothing carried overwrites a vendor file unless the person chose "use my
//!   copy" for that exact file;
//! * program binaries from the old install (`php\ext`, `apache\modules`)
//!   are never carried: they belong to the old version;
//! * links are refused, and a failed carry is reported, never half-applied.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{MigrateError, Result};

pub const DECISIONS_FILE: &str = "carry-decisions.json";
const PLAN_FILE: &str = "carry-plan.json";
const APPLIED_FILE: &str = "carry-applied.json";

/// What the person chose for one candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Carry,
    Leave,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Decisions {
    #[serde(default)]
    pub carry_mailpit_messages: bool,
    #[serde(default)]
    pub choices: BTreeMap<String, Choice>,
    #[serde(default)]
    pub accepted_groups: BTreeSet<String>,
    #[serde(default)]
    pub saved_at: Option<DateTime<Utc>>,
}

fn cutover_dir(work_root: &Path) -> PathBuf {
    work_root.join("cutover-wizard")
}

pub fn decisions_path(work_root: &Path) -> PathBuf {
    cutover_dir(work_root).join(DECISIONS_FILE)
}

/// No file: nothing decided. A file that can't be read is an error, so a
/// damaged record is never taken for "no decisions".
pub fn load_decisions(work_root: &Path) -> Result<Decisions> {
    let path = decisions_path(work_root);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
            MigrateError::GateBlocked(format!(
                "{} is damaged; delete it and choose again. Nothing was changed",
                path.display()
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Decisions::default()),
        Err(e) => Err(MigrateError::GateBlocked(format!(
            "{} can't be read ({e}); nothing was changed",
            path.display()
        ))),
    }
}

pub fn save_decisions(work_root: &Path, decisions: &Decisions) -> Result<()> {
    std::fs::create_dir_all(cutover_dir(work_root))?;
    crate::safety_io::atomic_write(
        &decisions_path(work_root),
        &serde_json::to_vec_pretty(decisions)?,
    )?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A `php.ini` setting (an extension, a limit).
    PhpSetting,
    /// A `my.ini` option.
    DatabaseSetting,
    /// One Apache directive.
    ApacheDirective,
    /// A whole `<VirtualHost>`, `<Directory>` or similar block.
    ApacheBlock,
    /// A file or folder only production has.
    Content,
    /// A file both installs have, where the person's copy differs.
    ReplacedFile,
}

/// One thing the upgrade would drop, and what carrying it would do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    #[default]
    Decide,
    Routine,
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidate {
    /// Stable across rebuilds of the preview: derived from the content, so a
    /// changed production never keeps an old decision alive.
    pub id: String,
    pub kind: Kind,
    /// The file it belongs to, relative to the install (forward slashes).
    pub file: String,
    pub title: String,
    /// What exactly would be added (the lines, or what is copied).
    pub detail: String,
    pub carryable: bool,
    /// Why it can't be carried (then only "leave" is possible).
    pub why_not: Option<String>,
    /// Candidates that are carried along with this one (a carried virtual
    /// host brings the certificate files it names).
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub tier: Tier,
    #[serde(default)]
    pub recommend: Option<Choice>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub folder: Option<String>,
}

enum Payload {
    Ini {
        file: String,
        section: String,
        key: String,
        raw: String,
        multi: bool,
    },
    Apache {
        file: String,
        parent: Vec<String>,
        node: Node,
    },
    Content {
        path: String,
        replace: bool,
    },
}

struct Planned {
    candidate: Candidate,
    payload: Payload,
}

// ------------------------------------------------------------------ Apache

#[derive(Debug, Clone)]
struct Node {
    /// First logical line, whitespace collapsed and install roots folded.
    head: String,
    /// The construct's physical lines as written.
    raw: Vec<String>,
    start: usize,
    end: usize,
    /// `Some` for a block (`<VirtualHost ...>`), with its inner constructs.
    children: Option<Vec<Node>>,
}

fn parse_apache(
    text: &str,
    normalize: &dyn Fn(&str) -> String,
) -> std::result::Result<Vec<Node>, String> {
    struct Frame {
        head: String,
        start: usize,
        children: Vec<Node>,
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut stack: Vec<Frame> = Vec::new();
    let mut top: Vec<Node> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let start = i;
        let mut logical = lines[i].trim().to_string();
        while logical.ends_with('\\') && i + 1 < lines.len() {
            logical.pop();
            logical = logical.trim_end().to_string();
            i += 1;
            logical.push(' ');
            logical.push_str(lines[i].trim());
        }
        let end = i;
        i += 1;
        if logical.is_empty() || logical.starts_with('#') {
            continue;
        }
        let head = normalize(&logical.split_whitespace().collect::<Vec<_>>().join(" "));
        let raw = || {
            lines[start..=end]
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        };
        if logical.starts_with("</") {
            let frame = stack
                .pop()
                .ok_or_else(|| format!("line {}: a closing tag with no opening one", start + 1))?;
            let node = Node {
                head: frame.head,
                raw: lines[frame.start..=end]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
                start: frame.start,
                end,
                children: Some(frame.children),
            };
            match stack.last_mut() {
                Some(parent) => parent.children.push(node),
                None => top.push(node),
            }
        } else if logical.starts_with('<') {
            stack.push(Frame {
                head,
                start,
                children: Vec::new(),
            });
        } else {
            let node = Node {
                head,
                raw: raw(),
                start,
                end,
                children: None,
            };
            match stack.last_mut() {
                Some(parent) => parent.children.push(node),
                None => top.push(node),
            }
        }
    }
    if let Some(open) = stack.last() {
        return Err(format!(
            "line {}: a block that is never closed",
            open.start + 1
        ));
    }
    Ok(top)
}

struct Found {
    parent: Vec<String>,
    node: Node,
}

const ACCESS_GROUP: &str = "Access control (replace complete rule set)";

fn access_rule(node: &Node) -> bool {
    let key = node
        .head
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        key.as_str(),
        "require" | "allow" | "deny" | "order" | "satisfy" | "authmerging"
    ) || key.starts_with("<require")
}

/// What `prod` has that `new` lacks, descending into blocks both have (so a
/// block's own `Listen`-style lines are never duplicated by carrying the
/// whole block).
fn diff_nodes(prod: &[Node], new: &[Node], parent: &mut Vec<String>, out: &mut Vec<Found>) {
    let old_rules: Vec<_> = prod.iter().filter(|n| access_rule(n)).collect();
    let new_rules: Vec<_> = new.iter().filter(|n| access_rule(n)).collect();
    let signature = |rules: &[&Node]| {
        rules
            .iter()
            .flat_map(|n| n.raw.iter())
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
    };
    if signature(&old_rules) != signature(&new_rules) {
        out.push(Found {
            parent: parent.clone(),
            node: Node {
                head: ACCESS_GROUP.into(),
                raw: old_rules.iter().flat_map(|n| n.raw.clone()).collect(),
                start: 0,
                end: 0,
                children: None,
            },
        });
    }
    for p in prod {
        if access_rule(p) {
            continue;
        }
        match &p.children {
            None => {
                if !new.iter().any(|n| n.children.is_none() && n.head == p.head) {
                    out.push(Found {
                        parent: parent.clone(),
                        node: p.clone(),
                    });
                }
            }
            Some(kids) => match new
                .iter()
                .find(|n| n.children.is_some() && n.head == p.head)
            {
                Some(twin) => {
                    parent.push(p.head.clone());
                    diff_nodes(kids, twin.children.as_deref().unwrap_or(&[]), parent, out);
                    parent.pop();
                }
                None => out.push(Found {
                    parent: parent.clone(),
                    node: p.clone(),
                }),
            },
        }
    }
}

fn locate<'a>(nodes: &'a [Node], path: &[String]) -> Option<&'a Node> {
    let (first, rest) = path.split_first()?;
    let node = nodes
        .iter()
        .find(|n| n.children.is_some() && &n.head == first)?;
    if rest.is_empty() {
        Some(node)
    } else {
        locate(node.children.as_deref()?, rest)
    }
}

fn eol_of(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn join_lines(lines: &[String], eol: &str, ends_with_newline: bool) -> String {
    let mut out = lines.join(eol);
    if ends_with_newline {
        out.push_str(eol);
    }
    out
}

/// Text with `new_lines` inserted before physical line `at` (the end of the
/// file when `at` is past the last line), keeping the file's line endings.
fn insert_lines(text: &str, at: usize, new_lines: &[String]) -> String {
    let eol = eol_of(text);
    let ends = text.is_empty() || text.ends_with('\n');
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let at = at.min(lines.len());
    for (offset, line) in new_lines.iter().enumerate() {
        lines.insert(at + offset, line.clone());
    }
    join_lines(
        &lines,
        eol,
        ends || !text.ends_with('\n') && text.is_empty(),
    )
}

/// The production directive's lines as the promoted install needs them: its
/// own roots in drive-qualified, forward-slash form (the stock `/xampp/...`
/// form resolves on whatever drive is current).
fn for_production(lines: &[String], production: &Path) -> Vec<String> {
    let root = production.to_string_lossy().replace('\\', "/");
    lines
        .iter()
        .map(|l| {
            let rewritten = crate::path_rewrite::rewrite_known_roots(l, Some(production), &root).0;
            crate::path_rewrite::rewrite_stock_drive_relative_root(&rewritten, &root)
        })
        .collect()
}

const CARRIED_NOTE: &str = "# carried over from your previous install by XAMPP Toolbox";

fn apply_apache(
    preview_text: &str,
    found: &Found,
    production: &Path,
    normalize: &dyn Fn(&str) -> String,
) -> std::result::Result<String, String> {
    let nodes = parse_apache(preview_text, normalize)?;
    let parent = if found.parent.is_empty() {
        None
    } else {
        Some(locate(&nodes, &found.parent).ok_or("the block it belongs to isn't in the new file")?)
    };
    let scope: &[Node] = match parent {
        Some(p) => p.children.as_deref().unwrap_or(&[]),
        None => &nodes,
    };
    let raw = for_production(&found.node.raw, production);

    if found.node.head == ACCESS_GROUP {
        let mut lines: Vec<String> = preview_text.lines().map(str::to_string).collect();
        for rule in scope.iter().filter(|n| access_rule(n)) {
            for line in lines.iter_mut().take(rule.end + 1).skip(rule.start) {
                *line = format!("# replaced access rule: {line}");
            }
        }
        let text = join_lines(&lines, eol_of(preview_text), preview_text.ends_with('\n'));
        let mut block = vec![CARRIED_NOTE.to_string()];
        block.extend(raw);
        return Ok(insert_lines(
            &text,
            parent.map_or(lines.len(), |p| p.end),
            &block,
        ));
    }

    // A single directive the new file has commented out: switch it on where
    // it is, rather than adding a second copy.
    if found.node.children.is_none() && raw.len() == 1 {
        let (from, to) = match parent {
            Some(p) => (p.start + 1, p.end),
            None => (0, preview_text.lines().count()),
        };
        let lines: Vec<&str> = preview_text.lines().collect();
        for (index, line) in lines.iter().enumerate().take(to).skip(from) {
            let trimmed = line.trim();
            let Some(rest) = trimmed.strip_prefix('#') else {
                continue;
            };
            let rest = rest.trim_start_matches('#').trim();
            if !rest.is_empty()
                && normalize(&rest.split_whitespace().collect::<Vec<_>>().join(" "))
                    == found.node.head
            {
                let eol = eol_of(preview_text);
                let ends = preview_text.ends_with('\n');
                let mut all: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
                let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
                all[index] = format!("{indent}{}", raw[0].trim());
                return Ok(join_lines(&all, eol, ends));
            }
        }
    }

    let mut block = vec![CARRIED_NOTE.to_string()];
    block.extend(raw);
    // LoadModule lines go with the other LoadModule lines.
    let after_modules = (found.node.children.is_none()
        && found
            .node
            .head
            .to_ascii_lowercase()
            .starts_with("loadmodule "))
    .then(|| {
        scope
            .iter()
            .filter(|n| {
                n.children.is_none() && n.head.to_ascii_lowercase().starts_with("loadmodule ")
            })
            .map(|n| n.end + 1)
            .max()
    })
    .flatten();
    let at = match (after_modules, parent) {
        (Some(after), _) => after,
        (None, Some(p)) => p.end,
        (None, None) => preview_text.lines().count(),
    };
    Ok(insert_lines(preview_text, at, &block))
}

// --------------------------------------------------------------------- INI

#[derive(Debug, Clone)]
struct IniEntry {
    section: String,
    key: String,
    value: String,
    raw: String,
}

fn ini_key(key: &str) -> String {
    key.trim().to_ascii_lowercase().replace('-', "_")
}

fn ini_entries(text: &str, normalize: &dyn Fn(&str) -> String) -> Vec<IniEntry> {
    let mut out = Vec::new();
    let mut section = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let (key, value) = match trimmed.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (trimmed, ""),
        };
        out.push(IniEntry {
            section: section.clone(),
            key: ini_key(key),
            value: normalize(value).trim_matches('"').to_string(),
            raw: trimmed.to_string(),
        });
    }
    out
}

fn is_extension_key(key: &str) -> bool {
    key == "extension" || key == "zend_extension"
}

/// Same extension spelled `gd`, `php_gd` or `php_gd.dll`.
fn same_value(key: &str, a: &str, b: &str) -> bool {
    if is_extension_key(key) {
        crate::php_update::extensions::extension_key(a)
            == crate::php_update::extensions::extension_key(b)
    } else {
        a.trim().eq_ignore_ascii_case(b.trim())
    }
}

/// MariaDB options that are safe to carry to a newer server. One it doesn't
/// know stops it starting, so anything not listed has to be added by hand
/// (and tested) after the upgrade.
const SAFE_MY_INI_OPTIONS: &[&str] = &[
    "bind_address",
    "skip_networking",
    "character_set_server",
    "collation_server",
    "default_character_set",
    "character_set_client_handshake",
    "skip_character_set_client_handshake",
    "max_allowed_packet",
    "net_buffer_length",
    "innodb_buffer_pool_size",
    "innodb_log_file_size",
    "innodb_page_size",
    "innodb_data_file_path",
    "innodb_file_per_table",
    "innodb_flush_log_at_trx_commit",
    "innodb_lock_wait_timeout",
    "sql_mode",
    "max_connections",
    "max_user_connections",
    "wait_timeout",
    "interactive_timeout",
    "connect_timeout",
    "lower_case_table_names",
    "tmp_table_size",
    "max_heap_table_size",
    "key_buffer_size",
    "table_open_cache",
    "thread_cache_size",
    "read_buffer_size",
    "sort_buffer_size",
    "join_buffer_size",
    "bulk_insert_buffer_size",
    "local_infile",
    "skip_name_resolve",
    "event_scheduler",
    "time_zone",
    "default_time_zone",
    "explicit_defaults_for_timestamp",
    "slow_query_log",
    "long_query_time",
];

fn ini_candidates(
    rel: &str,
    production_text: &str,
    preview_text: &str,
    preview: &Path,
    normalize: &dyn Fn(&str) -> String,
) -> Vec<Planned> {
    let prod = ini_entries(production_text, normalize);
    let new = ini_entries(preview_text, normalize);
    let is_php = rel.eq_ignore_ascii_case("php/php.ini");
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for p in &prod {
        let same_key = |e: &&IniEntry| e.section == p.section && e.key == p.key;
        let new_values: Vec<&IniEntry> = new.iter().filter(same_key).collect();
        if new_values
            .iter()
            .any(|n| same_value(&p.key, &n.value, &p.value))
        {
            continue;
        }
        let prod_count = prod
            .iter()
            .filter(|e| e.section == p.section && e.key == p.key)
            .count();
        let multi = is_extension_key(&p.key) || prod_count > 1 || new_values.len() > 1;
        let shown = format!("[{}] {} = {}", p.section, p.key, p.value);
        if !seen.insert(shown.clone()) {
            continue;
        }
        let (title, kind) = if is_php {
            let title = if is_extension_key(&p.key) {
                format!("Enable PHP extension {}", p.value)
            } else if !new_values.is_empty() && !multi {
                format!(
                    "php.ini: keep your {} (yours {}, the new install {})",
                    p.key, p.value, new_values[0].value
                )
            } else {
                format!("php.ini: {shown}")
            };
            (title, Kind::PhpSetting)
        } else {
            let title = if !new_values.is_empty() && !multi {
                format!(
                    "MariaDB: keep your {} (yours {}, the new install {})",
                    p.key, p.value, new_values[0].value
                )
            } else {
                format!("MariaDB setting: {shown}")
            };
            (title, Kind::DatabaseSetting)
        };
        let mut why_not = None;
        if is_php && is_extension_key(&p.key) {
            let name = p.value.trim();
            let present = if name.contains(['/', '\\']) {
                resolve_in_install(name, preview).is_some_and(|path| path.exists())
            } else {
                preview
                    .join("php")
                    .join("ext")
                    .join(crate::php_update::prepare::extension_file_name(name))
                    .is_file()
            };
            if !present {
                why_not = Some(format!(
                    "the new PHP doesn't have {} in its ext folder; get the build that matches the new PHP and enable it by hand",
                    crate::php_update::prepare::extension_file_name(name)
                ));
            }
        }
        if !is_php && !SAFE_MY_INI_OPTIONS.contains(&p.key.as_str()) {
            why_not = Some(
                "this option can't be checked against the new MariaDB, and one it doesn't know stops it starting; add it by hand after the upgrade if you still need it"
                    .into(),
            );
        }
        out.push(Planned {
            candidate: Candidate {
                id: format!("ini|{rel}|{shown}"),
                kind,
                file: rel.to_string(),
                title,
                detail: p.raw.clone(),
                carryable: why_not.is_none(),
                why_not,
                requires: Vec::new(),
                tier: Tier::Decide,
                recommend: None,
                reason: String::new(),
                folder: None,
            },
            payload: Payload::Ini {
                file: rel.to_string(),
                section: p.section.clone(),
                key: p.key.clone(),
                raw: p.raw.clone(),
                multi,
            },
        });
    }
    out
}

/// `key = value` merged into `text`'s `[section]`.
fn set_ini_value(
    text: &str,
    section: &str,
    key: &str,
    raw: &str,
    multi: bool,
    value: &str,
) -> String {
    let eol = eol_of(text);
    let ends = text.ends_with('\n');
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    // Section ranges: [start of body, end exclusive).
    let mut body: Option<(usize, usize)> = None;
    let mut current: Option<usize> = None;
    let mut cur_section = String::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            if let Some(start) = current.take() {
                if cur_section == section {
                    body = Some((start, i));
                }
            }
            cur_section = t[1..t.len() - 1].trim().to_ascii_lowercase();
            current = Some(i + 1);
        }
    }
    if let Some(start) = current {
        if cur_section == section && body.is_none() {
            body = Some((start, lines.len()));
        }
    }
    let Some((start, end)) = body else {
        if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push(format!("[{section}]"));
        lines.push(raw.to_string());
        return join_lines(&lines, eol, true);
    };
    let key_of = |line: &str| -> Option<(bool, String, String)> {
        let t = line.trim();
        let (commented, t) = match t.strip_prefix([';', '#']) {
            Some(rest) => (true, rest.trim_start_matches([';', '#']).trim()),
            None => (false, t),
        };
        let (k, v) = t.split_once('=')?;
        Some((
            commented,
            ini_key(k),
            v.trim().trim_matches('"').to_string(),
        ))
    };
    let mut last_active_same_key: Option<usize> = None;
    let mut commented_same: Option<usize> = None;
    let mut active_same: Option<usize> = None;
    for (i, line) in lines.iter().enumerate().take(end).skip(start) {
        let Some((commented, k, v)) = key_of(line) else {
            continue;
        };
        if k != key {
            continue;
        }
        if commented {
            if multi && same_value(key, &v, value) || !multi {
                commented_same.get_or_insert(i);
            }
        } else {
            last_active_same_key = Some(i);
            if !multi || same_value(key, &v, value) {
                active_same.get_or_insert(i);
            }
        }
    }
    if multi {
        if active_same.is_some() {
            return text.to_string();
        }
        if let Some(i) = commented_same {
            lines[i] = raw.to_string();
        } else {
            let at = last_active_same_key.map(|i| i + 1).unwrap_or_else(|| {
                // End of the section's body, before its trailing blank lines.
                let mut at = end;
                while at > start && lines[at - 1].trim().is_empty() {
                    at -= 1;
                }
                at
            });
            lines.insert(at, raw.to_string());
        }
    } else if let Some(i) = active_same {
        lines[i] = raw.to_string();
    } else if let Some(i) = commented_same {
        lines.insert(i + 1, raw.to_string());
    } else {
        let mut at = end;
        while at > start && lines[at - 1].trim().is_empty() {
            at -= 1;
        }
        lines.insert(at, raw.to_string());
    }
    join_lines(&lines, eol, ends || text.is_empty())
}

// ----------------------------------------------------------------- Content

/// A path as a config names it, inside the install: `{XAMPP}/x`, a path under
/// the install root, or (for relative values) under Apache's folder.
fn resolve_in_install(value: &str, root: &Path) -> Option<PathBuf> {
    let value = value.trim().trim_matches('"').replace('\\', "/");
    if let Some(rest) = value.strip_prefix("{XAMPP}/") {
        return Some(root.join(rest));
    }
    let root_fwd = root.to_string_lossy().replace('\\', "/");
    if value.len() > root_fwd.len()
        && value[..root_fwd.len()].eq_ignore_ascii_case(&root_fwd)
        && value.as_bytes()[root_fwd.len()] == b'/'
    {
        return Some(root.join(&value[root_fwd.len() + 1..]));
    }
    let bytes = value.as_bytes();
    let absolute = value.starts_with('/') || (bytes.len() > 1 && bytes[1] == b':');
    (!absolute).then(|| root.join("apache").join(value))
}

fn safe_relative(path: &str) -> bool {
    let p = Path::new(path.trim_end_matches('/'));
    !path.is_empty()
        && !p.is_absolute()
        && p.components().all(|c| matches!(c, Component::Normal(_)))
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_type().is_symlink() || meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn content_candidate(path: &str, replace: bool) -> Planned {
    let is_dir = path.ends_with('/');
    let lower = path.to_ascii_lowercase();
    // A binary from the old PHP or Apache belongs to that version.
    let program = ["php/", "perl/", "apache/", "mysql/"]
        .iter()
        .any(|p| lower.starts_with(p));
    let binary = [".dll", ".exe", ".so", ".lib", ".pdb"]
        .iter()
        .any(|ext| lower.ends_with(ext));
    let why_not = (lower.starts_with("php/ext/") || lower.starts_with("apache/modules/") || (program && binary)).then(|| {
        "this is a program file of the old version and won't work with the new one; get the build that matches the new version".to_string()
    });
    let title = if replace {
        format!("Use your copy of {path} instead of the new version's")
    } else if is_dir {
        format!("Copy the folder {path} into the new install")
    } else {
        format!("Copy {path} into the new install")
    };
    Planned {
        candidate: Candidate {
            id: format!("{}|{path}", if replace { "replace" } else { "content" }),
            kind: if replace {
                Kind::ReplacedFile
            } else {
                Kind::Content
            },
            file: path.trim_end_matches('/').to_string(),
            title,
            detail: if replace && is_certificate_or_key(&lower) {
                "Your certificate or key differs from the one the new XAMPP ships. If you installed your own (for example a trusted certificate for https://localhost), keep yours; otherwise HTTPS serves the new version's stock certificate.".into()
            } else if replace {
                "Your file overwrites the new install's. Pick this only if you changed it on purpose; a newer default is usually better.".into()
            } else {
                "Copied from your current install as it is now.".into()
            },
            carryable: why_not.is_none(),
            why_not,
            requires: Vec::new(),
            tier: Tier::Decide,
            recommend: None,
            reason: String::new(),
            folder: None,
        },
        payload: Payload::Content {
            path: path.to_string(),
            replace,
        },
    }
}

type FolderTimes = BTreeMap<PathBuf, (Option<std::time::SystemTime>, usize, usize)>;

fn classify(c: &mut Candidate, production: &Path, preview: &Path, times: &mut FolderTimes) {
    c.folder = None;
    if !c.carryable {
        c.tier = Tier::Info;
        c.recommend = None;
        c.reason = c.why_not.clone().unwrap_or_default();
        return;
    }
    c.tier = Tier::Decide;
    c.recommend = Some(Choice::Carry);
    c.reason = match c.kind {
        Kind::PhpSetting | Kind::DatabaseSetting => "You changed this setting.",
        Kind::ApacheDirective | Kind::ApacheBlock => "Your site may need this setting.",
        Kind::ReplacedFile if is_certificate_or_key(&c.file.to_ascii_lowercase()) => {
            "Keep yours if you installed your own certificate or key."
        }
        Kind::ReplacedFile => "You changed this file.",
        Kind::Content => "The new install does not have your file or folder.",
    }
    .into();
    if c.kind != Kind::Content {
        return;
    }
    let parts: Vec<&str> = c.file.split('/').collect();
    if parts.len() < 3
        || !crate::config_diff::is_program_area(&c.file.replace('/', "\\").to_ascii_lowercase())
    {
        return;
    }
    let parent = Path::new(&c.file).parent().unwrap_or(Path::new(""));
    let ext = Path::new(&c.file)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let settings = [
        "ini", "conf", "cnf", "cfg", "config", "xml", "yaml", "yml", "json", "key", "crt", "pem",
    ]
    .contains(&ext.as_str())
        || crate::config_diff::SETTINGS_EXTENSIONS.contains(&ext.as_str());
    let source = production.join(&c.file);
    let modified = std::fs::metadata(&source).and_then(|m| m.modified()).ok();
    let (latest, latest_count, count) =
        *times.entry(production.join(parent)).or_insert_with(|| {
            let mut latest = None;
            let mut latest_count = 0;
            let mut count = 0;
            for time in std::fs::read_dir(production.join(parent))
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| {
                    let m = e.metadata().ok()?;
                    if !m.is_file() {
                        return None;
                    }
                    m.modified().ok()
                })
            {
                count += 1;
                match latest {
                    Some(t) if t > time => {}
                    Some(t) if t == time => latest_count += 1,
                    _ => {
                        latest = Some(time);
                        latest_count = 1;
                    }
                }
            }
            (latest, latest_count, count)
        });
    let newer = count > 1 && latest_count == 1 && modified.is_some() && modified == latest;
    if preview.join(parent).is_dir() || settings || newer {
        c.recommend = None;
        c.reason = "This may be your own file.".into();
    } else {
        c.tier = Tier::Routine;
        c.recommend = Some(Choice::Leave);
        c.reason = "The new version ships its own copy.".into();
        c.folder = Some(format!("{}/{}/", parts[0], parts[1]));
    }
}

/// A certificate or private key (by extension), lower-cased path.
fn is_certificate_or_key(lower: &str) -> bool {
    lower.rsplit_once('.').is_some_and(|(_, ext)| {
        matches!(ext, "crt" | "key" | "pem" | "cer" | "der" | "p12" | "pfx")
    })
}

fn copy_tree(src: &Path, dst: &Path, replace: bool) -> Result<()> {
    let meta = std::fs::symlink_metadata(src)?;
    if is_link(&meta) {
        return Err(MigrateError::GateBlocked(format!(
            "{} is a link, which isn't copied",
            src.display()
        )));
    }
    let copy_file = |from: &Path, to: &Path| -> Result<()> {
        if to.exists() && !replace {
            return Err(MigrateError::GateBlocked(format!(
                "{} already exists in the new install and isn't replaced",
                to.display()
            )));
        }
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // A private key keeps its restricted permissions in the preview too.
        if from
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("key"))
        {
            crate::safety_io::atomic_write_private(to, &std::fs::read(from)?)?;
        } else {
            std::fs::copy(from, to)?;
        }
        Ok(())
    };
    if !meta.is_dir() {
        return copy_file(src, dst);
    }
    std::fs::create_dir_all(dst)?;
    for entry in walkdir::WalkDir::new(src).min_depth(1).follow_links(false) {
        crate::jobs::check_cancelled()?;
        let entry = entry.map_err(|e| MigrateError::Other(e.to_string()))?;
        let meta = entry
            .metadata()
            .map_err(|e| MigrateError::Other(e.to_string()))?;
        if is_link(&meta) {
            return Err(MigrateError::GateBlocked(format!(
                "{} is a link, which isn't copied",
                entry.path().display()
            )));
        }
        let rel = entry.path().strip_prefix(src).unwrap_or(entry.path());
        let target = dst.join(rel);
        if meta.is_dir() {
            std::fs::create_dir_all(&target)?;
        } else if meta.is_file() {
            copy_file(entry.path(), &target)?;
        }
    }
    Ok(())
}

// -------------------------------------------------------------------- Plan

/// Directives whose value names a file or folder the new install must have.
const FILE_DIRECTIVES: &[(&str, usize)] = &[
    ("loadfile", 1),
    ("loadmodule", 2),
    ("include", 1),
    ("includeoptional", 1),
    ("sslcertificatefile", 1),
    ("sslcertificatekeyfile", 1),
    ("sslcertificatechainfile", 1),
    ("sslcacertificatefile", 1),
    ("phpinidir", 1),
];

fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = line.trim().chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' {
            chars.next();
            let mut w = String::new();
            for ch in chars.by_ref() {
                if ch == '"' {
                    break;
                }
                w.push(ch);
            }
            out.push(w);
        } else {
            let mut w = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                w.push(ch);
                chars.next();
            }
            out.push(w);
        }
    }
    out
}

/// What a construct's file-naming directives need: problems (a file the new
/// install won't have, and that isn't being carried), and the candidates it
/// would carry along.
fn path_needs(
    node: &Node,
    production: &Path,
    preview: &Path,
    content_ids: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut problems = Vec::new();
    let mut requires = Vec::new();
    let mut leaves: Vec<&Node> = Vec::new();
    fn collect<'a>(n: &'a Node, out: &mut Vec<&'a Node>) {
        match &n.children {
            Some(kids) => kids.iter().for_each(|k| collect(k, out)),
            None => out.push(n),
        }
    }
    collect(node, &mut leaves);
    for leaf in leaves {
        let parts = words(&leaf.head);
        let Some(directive) = parts.first().map(|d| d.to_ascii_lowercase()) else {
            continue;
        };
        let Some((_, index)) = FILE_DIRECTIVES.iter().find(|(d, _)| *d == directive) else {
            continue;
        };
        let Some(value) = parts.get(*index) else {
            continue;
        };
        let wildcard = value.contains(['*', '?']);
        let target = if wildcard {
            Path::new(value)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
        } else {
            Some(value.clone())
        };
        let Some(target) = target else { continue };
        let Some(path) = resolve_in_install(&target, preview) else {
            // Outside the install: must exist where it is.
            if !Path::new(target.trim_matches('"')).exists() && !wildcard {
                problems.push(format!("{} names {target}, which isn't there", parts[0]));
            }
            continue;
        };
        if path.exists() {
            continue;
        }
        let rel = path
            .strip_prefix(preview)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let covering = content_ids.iter().find(|id| {
            id.strip_prefix("content|").is_some_and(|p| {
                rel.eq_ignore_ascii_case(p.trim_end_matches('/'))
                    || (p.ends_with('/')
                        && rel
                            .to_ascii_lowercase()
                            .starts_with(&p.to_ascii_lowercase()))
            })
        });
        match covering {
            Some(id) => requires.push(id.clone()),
            None => {
                let _ = production;
                problems.push(format!(
                    "{} names {rel}, which the new install doesn't have",
                    parts[0]
                ));
            }
        }
    }
    requires.sort();
    requires.dedup();
    (problems, requires)
}

/// `Listen 127.0.0.1:8080` and `ServerName localhost:8080`: what isolating
/// the test stack writes, and what `production_config_problems` refuses.
fn is_test_stack_value(head: &str) -> bool {
    let head = head
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    head == "listen 127.0.0.1:8080" || head == "servername localhost:8080"
}

fn short_hash(text: &str) -> String {
    crate::hash::sha256_bytes(text.as_bytes())
        .chars()
        .take(12)
        .collect()
}

fn read_text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Everything the upgrade would drop, as candidates, found by comparing
/// production with `preview` as it is now.
fn plan_internal(production: &Path, preview: &Path) -> Result<Vec<Planned>> {
    let differences = crate::config_diff::compare(production, preview);
    let normalize = |t: &str| crate::config_diff::normalize_roots(t, production);
    let mut planned: Vec<Planned> = Vec::new();

    for path in differences
        .content_only_in_current
        .iter()
        .chain(differences.files_only_in_current.iter())
    {
        planned.push(content_candidate(path, false));
    }
    for path in &differences.files_differing {
        planned.push(content_candidate(path, true));
    }
    let content_ids: Vec<String> = planned
        .iter()
        .filter(|p| {
            matches!(p.payload, Payload::Content { replace: false, .. }) && p.candidate.carryable
        })
        .map(|p| p.candidate.id.clone())
        .collect();

    for rel in ["php/php.ini", "mysql/bin/my.ini"] {
        let (Some(prod), Some(new)) = (
            read_text(&production.join(rel)),
            read_text(&preview.join(rel)),
        ) else {
            continue;
        };
        planned.extend(ini_candidates(rel, &prod, &new, preview, &normalize));
    }

    for f in differences
        .files
        .iter()
        .filter(|f| f.file.starts_with("apache/conf/"))
    {
        let (Some(prod), Some(new)) = (
            read_text(&production.join(&f.file)),
            read_text(&preview.join(&f.file)),
        ) else {
            continue;
        };
        let parsed =
            parse_apache(&prod, &normalize).and_then(|p| Ok((p, parse_apache(&new, &normalize)?)));
        let (prod_nodes, new_nodes) = match parsed {
            Ok(both) => both,
            Err(why) => {
                planned.push(Planned {
                    candidate: Candidate {
                        id: format!("apache|{}|unreadable", f.file),
                        kind: Kind::ApacheBlock,
                        file: f.file.clone(),
                        title: format!("{}: your settings can't be compared", f.file),
                        detail: why.clone(),
                        carryable: false,
                        why_not: Some(format!(
                            "the file's structure couldn't be read ({why}); check it by hand after the upgrade"
                        )),
                        requires: Vec::new(),
                tier: Tier::Decide, recommend: None, reason: String::new(), folder: None,
                    },
                    payload: Payload::Content {
                        path: f.file.clone(),
                        replace: false,
                    },
                });
                continue;
            }
        };
        let mut found = Vec::new();
        diff_nodes(&prod_nodes, &new_nodes, &mut Vec::new(), &mut found);
        for item in found {
            let is_block = item.node.children.is_some();
            let (problems, requires) = path_needs(&item.node, production, preview, &content_ids);
            let identity = format!("{}|{}", item.parent.join(">"), item.node.raw.join("\n"));
            let head_shown = item.node.head.replace("{XAMPP}", "<XAMPP>");
            let mut detail: Vec<&str> = item.node.raw.iter().map(String::as_str).take(30).collect();
            if item.node.raw.len() > 30 {
                detail.push("...");
            }
            let mut why_not = (!problems.is_empty()).then(|| problems.join("; "));
            if !item.parent.is_empty()
                && item.node.head != ACCESS_GROUP
                && access_control(&item.node)
            {
                why_not = Some("access-control rules must be reviewed and replaced as a complete set in the new block before starting Apache; adding them to the vendor rules can allow network access".into());
            }
            // The isolated test stack's own address, left in a config by an
            // earlier upgrade: the promote check refuses a new install that
            // has it, so carrying it would only make the rebuild fail.
            if !is_block && is_test_stack_value(&item.node.head) {
                why_not = Some(
                    "this is the address the test stack uses, left in your file by an earlier upgrade; the new \
                     install's own value is the right one"
                        .into(),
                );
            }
            planned.push(Planned {
                candidate: Candidate {
                    id: format!("apache|{}|{}", f.file, short_hash(&identity)),
                    kind: if is_block {
                        Kind::ApacheBlock
                    } else {
                        Kind::ApacheDirective
                    },
                    file: f.file.clone(),
                    title: if is_block {
                        format!("{}: {head_shown} ({} lines)", f.file, item.node.raw.len())
                    } else {
                        format!("{}: {head_shown}", f.file)
                    },
                    detail: detail.join("\n"),
                    carryable: why_not.is_none(),
                    why_not,
                    requires,
                    tier: Tier::Decide,
                    recommend: None,
                    reason: String::new(),
                    folder: None,
                },
                payload: Payload::Apache {
                    file: f.file.clone(),
                    parent: item.parent,
                    node: item.node,
                },
            });
        }
    }
    let mut times = FolderTimes::new();
    for item in &mut planned {
        classify(&mut item.candidate, production, preview, &mut times);
    }
    planned.sort_by(|a, b| a.candidate.id.cmp(&b.candidate.id));
    planned.dedup_by(|a, b| a.candidate.id == b.candidate.id);
    Ok(planned)
}

fn access_control(node: &Node) -> bool {
    let key = node
        .head
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        key.as_str(),
        "require" | "allow" | "deny" | "order" | "satisfy" | "authmerging"
    ) || key.starts_with("<require")
        || node
            .children
            .as_ref()
            .is_some_and(|children| children.iter().any(access_control))
}

pub fn plan(production: &Path, preview: &Path) -> Result<Vec<Candidate>> {
    Ok(plan_internal(production, preview)?
        .into_iter()
        .map(|p| p.candidate)
        .collect())
}

// ------------------------------------------------------------------- Apply

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skipped {
    pub id: String,
    pub title: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApplyReport {
    pub carried: Vec<String>,
    pub skipped: Vec<Skipped>,
}

fn apply_planned(
    planned: &[Planned],
    decisions: &Decisions,
    production: &Path,
    preview: &Path,
) -> ApplyReport {
    let normalize = |t: &str| crate::config_diff::normalize_roots(t, production);
    let by_id: BTreeMap<&str, &Planned> = planned
        .iter()
        .map(|p| (p.candidate.id.as_str(), p))
        .collect();
    let mut chosen: BTreeSet<String> = decisions
        .choices
        .iter()
        .filter(|(_, c)| **c == Choice::Carry)
        .map(|(id, _)| id.clone())
        .filter(|id| {
            by_id
                .get(id.as_str())
                .is_some_and(|p| p.candidate.tier != Tier::Info)
        })
        .collect();
    // What a chosen item needs comes with it, whatever was chosen for that.
    loop {
        let needed: Vec<String> = chosen
            .iter()
            .filter_map(|id| by_id.get(id.as_str()))
            .flat_map(|p| p.candidate.requires.clone())
            .filter(|id| !chosen.contains(id) && by_id.contains_key(id.as_str()))
            .collect();
        if needed.is_empty() {
            break;
        }
        chosen.extend(needed);
    }
    let mut report = ApplyReport::default();
    let order = |p: &Planned| match p.payload {
        Payload::Content { .. } => 0,
        Payload::Ini { .. } => 1,
        Payload::Apache { .. } => 2,
    };
    let mut selected: Vec<&Planned> = chosen
        .iter()
        .filter_map(|id| by_id.get(id.as_str()).copied())
        .collect();
    selected.sort_by_key(|p| (order(p), p.candidate.id.clone()));
    for p in selected {
        let skip = |report: &mut ApplyReport, reason: String| {
            report.skipped.push(Skipped {
                id: p.candidate.id.clone(),
                title: p.candidate.title.clone(),
                reason,
            })
        };
        if !p.candidate.carryable {
            skip(&mut report, p.candidate.why_not.clone().unwrap_or_default());
            continue;
        }
        let outcome: std::result::Result<(), String> = match &p.payload {
            Payload::Content { path, replace } => (|| {
                if !safe_relative(path) {
                    return Err("the path leaves the install".to_string());
                }
                let rel = path.trim_end_matches('/');
                let (src, dst) = (production.join(rel), preview.join(rel));
                let existed = dst.exists();
                copy_tree(&src, &dst, *replace).map_err(|e| {
                    if !existed {
                        let _ = if dst.is_dir() {
                            std::fs::remove_dir_all(&dst)
                        } else {
                            std::fs::remove_file(&dst)
                        };
                    }
                    e.to_string()
                })
            })(),
            Payload::Ini {
                file,
                section,
                key,
                raw,
                multi,
            } => (|| {
                let path = preview.join(file);
                let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                let raw_line = for_production(std::slice::from_ref(raw), production).remove(0);
                let value = raw_line
                    .split_once('=')
                    .map(|(_, v)| v.trim().trim_matches('"').to_string())
                    .unwrap_or_default();
                let updated = set_ini_value(&text, section, key, &raw_line, *multi, &value);
                crate::safety_io::atomic_write(&path, updated.as_bytes()).map_err(|e| e.to_string())
            })(),
            Payload::Apache { file, parent, node } => (|| {
                let path = preview.join(file);
                let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                let found = Found {
                    parent: parent.clone(),
                    node: node.clone(),
                };
                let updated = apply_apache(&text, &found, production, &normalize)?;
                crate::safety_io::atomic_write(&path, updated.as_bytes()).map_err(|e| e.to_string())
            })(),
        };
        match outcome {
            Ok(()) => report.carried.push(p.candidate.id.clone()),
            Err(reason) => skip(&mut report, reason),
        }
    }
    report
}

/// Run by Assembly preview, on the freshly built preview: records what there
/// is to decide (before anything is carried), then applies the saved choices.
pub fn assemble(work_root: &Path, production: &Path, preview: &Path) -> Result<ApplyReport> {
    let planned = plan_internal(production, preview)?;
    let candidates: Vec<&Candidate> = planned.iter().map(|p| &p.candidate).collect();
    std::fs::create_dir_all(cutover_dir(work_root))?;
    crate::safety_io::atomic_write(
        &cutover_dir(work_root).join(PLAN_FILE),
        &serde_json::to_vec_pretty(&candidates)?,
    )?;
    let decisions = load_decisions(work_root)?;
    let report = apply_planned(&planned, &decisions, production, preview);
    crate::safety_io::atomic_write(
        &cutover_dir(work_root).join(APPLIED_FILE),
        &serde_json::to_vec_pretty(&report)?,
    )?;
    crate::diagnostics::record(
        "carry_forward_applied",
        "cutover_wizard",
        &format!(
            "{}; carried {}, skipped {}",
            crate::plural(planned.len(), "candidate"),
            report.carried.len(),
            report.skipped.len()
        ),
    );
    Ok(report)
}

// -------------------------------------------------------------------- View

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Nothing chosen yet.
    Undecided,
    /// Chosen, and in the preview now.
    Carried,
    /// Chosen to leave.
    Left,
    /// Chosen to carry, but it isn't in the preview (it couldn't be carried,
    /// or the choice hasn't been applied yet).
    NotApplied,
}

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    #[serde(flatten)]
    pub candidate: Candidate,
    pub state: State,
    /// Why a chosen carry didn't happen.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FolderSummary {
    pub folder: String,
    pub count: usize,
    pub settled: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanView {
    pub decide_open: usize,
    pub routine_groups_open: usize,
    pub info: usize,
    pub folders: Vec<FolderSummary>,
    /// None when this install has no recognised Mailpit.
    pub carry_mailpit_messages: Option<bool>,
    pub items: Vec<Item>,
    /// Items the upgrade would still drop without the person having said so.
    pub unsettled: usize,
    /// The preview or saved candidate list is out of date. Assembly preview
    /// must run again before deciding on the current settings and content.
    pub needs_rebuild: bool,
    /// Worse: the staged tree itself was made by an older version (no
    /// completion marker), so the new install can't be rebuilt from it. The
    /// preparation has to be run again ("Start over").
    pub needs_restart: bool,
}

fn saved_plan(work_root: &Path) -> Result<Vec<Candidate>> {
    let path = cutover_dir(work_root).join(PLAN_FILE);
    let bytes = std::fs::read(&path).map_err(|_| {
        MigrateError::GateBlocked(
            "the preview hasn't been built, so there is nothing to decide yet".into(),
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|_| {
        MigrateError::GateBlocked(format!(
            "{} is damaged; build the preview again",
            path.display()
        ))
    })
}

fn applied_report(work_root: &Path) -> ApplyReport {
    std::fs::read(cutover_dir(work_root).join(APPLIED_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// What to show: every candidate found when the preview was built, and where
/// each stands now.
pub fn view(work_root: &Path, production: &Path, preview: &Path) -> Result<PlanView> {
    let mut all = saved_plan(work_root)?;
    let decisions = load_decisions(work_root)?;
    let mut times = FolderTimes::new();
    for c in &mut all {
        if c.reason.is_empty() {
            classify(c, production, preview, &mut times);
        }
    }
    let current = plan(production, preview)?;
    let remaining: BTreeSet<String> = current.iter().map(|c| c.id.clone()).collect();
    // A fresh candidate must not be invisible while the upgrade gate asks
    // for its decision. Rebuild first so choices refer to a saved plan.
    let additions: Vec<Candidate> = current
        .into_iter()
        .filter(|c| !all.iter().any(|old| old.id == c.id))
        .collect();
    let needs_rebuild = !additions.is_empty();
    all.extend(additions);
    let applied = applied_report(work_root);
    let mut decide_open = 0;
    let mut info = 0;
    let mut folders: BTreeMap<String, (usize, bool)> = BTreeMap::new();
    let items: Vec<Item> = all
        .into_iter()
        .map(|candidate| {
            let choice = decisions.choices.get(&candidate.id).copied();
            let still_there = remaining.contains(&candidate.id);
            let (state, problem) = match (choice, still_there) {
                (Some(Choice::Leave), true) => (State::Left, None),
                // Carried along with something that needs it, whatever was
                // chosen: it is in the preview, so that's what is shown.
                (Some(Choice::Leave), false) | (Some(Choice::Carry), false) => {
                    (State::Carried, None)
                }
                (Some(Choice::Carry), true) => (
                    State::NotApplied,
                    applied
                        .skipped
                        .iter()
                        .find(|s| s.id == candidate.id)
                        .map(|s| s.reason.clone()),
                ),
                (None, false) => (State::Carried, None),
                (None, true) => (State::Undecided, None),
            };
            let (state, problem) = if candidate.tier == Tier::Info {
                (State::Left, None)
            } else {
                (state, problem)
            };
            let open = matches!(state, State::Undecided | State::NotApplied);
            match candidate.tier {
                Tier::Info => info += 1,
                Tier::Decide => {
                    if open {
                        decide_open += 1;
                    }
                }
                Tier::Routine => {
                    if let Some(folder) = &candidate.folder {
                        let entry = folders.entry(folder.clone()).or_insert((0, true));
                        entry.0 += 1;
                        entry.1 &= !open;
                    }
                }
            }
            Item {
                candidate,
                state,
                problem,
            }
        })
        .collect();
    let folders: Vec<FolderSummary> = folders
        .into_iter()
        .map(|(folder, (count, settled))| FolderSummary {
            folder,
            count,
            settled,
        })
        .collect();
    let routine_groups_open = folders.iter().filter(|f| !f.settled).count();
    Ok(PlanView {
        decide_open,
        routine_groups_open,
        info,
        unsettled: decide_open + routine_groups_open,
        folders,
        carry_mailpit_messages: crate::mailpit_update::carry::recognised(production)
            .map(|_| decisions.carry_mailpit_messages),
        items,
        needs_rebuild,
        needs_restart: false,
    })
}

/// The candidates the upgrade would still drop that nobody has said "leave"
/// to: what keeps the automatic upgrade from starting.
pub fn unsettled(work_root: &Path, production: &Path, preview: &Path) -> Result<Vec<Candidate>> {
    let decisions = load_decisions(work_root)?;
    Ok(plan(production, preview)?
        .into_iter()
        .filter(|c| c.tier != Tier::Info && decisions.choices.get(&c.id) != Some(&Choice::Leave))
        .collect())
}

/// Carried files and folders whose production copy no longer matches what
/// was copied into the preview. A carried item leaves the differences report,
/// so the report-based drift check can't see it change; the promote would
/// otherwise bring the stale copy. Each entry is shown as the report shows
/// content (`php7/`, `tenon-bulk.zip`).
pub fn stale_carried_content(work_root: &Path, production: &Path, preview: &Path) -> Vec<String> {
    let mut stale = Vec::new();
    for id in applied_report(work_root).carried {
        let Some(path) = id.strip_prefix("content|") else {
            continue;
        };
        if !safe_relative(path) {
            continue;
        }
        let rel = path.trim_end_matches('/');
        let (src, dst) = (production.join(rel), preview.join(rel));
        let same = if path.ends_with('/') {
            crate::config_diff::folder_fingerprint(&src)
                == crate::config_diff::folder_fingerprint(&dst)
        } else {
            match (
                crate::hash::sha256_file(&src),
                crate::hash::sha256_file(&dst),
            ) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            }
        };
        if !same {
            stale.push(format!("{path} (changed since it was carried)"));
        }
    }
    stale
}

/// Saves `choices` (ids not in the last plan are dropped, a "carry" for
/// something that can't be carried is refused) and rebuilds the preview with
/// them, so the next view shows the result.
pub fn apply_choices(work_root: &Path, choices: BTreeMap<String, Choice>) -> Result<PlanView> {
    apply_choices_with_mailpit(work_root, choices, None)
}

/// An omitted Mailpit choice preserves the saved value on rebuild.
pub fn apply_choices_with_mailpit(
    work_root: &Path,
    choices: BTreeMap<String, Choice>,
    carry_mailpit_messages: Option<bool>,
) -> Result<PlanView> {
    apply_choices_with_groups(work_root, choices, carry_mailpit_messages, Vec::new())
}

pub fn apply_choices_with_groups(
    work_root: &Path,
    choices: BTreeMap<String, Choice>,
    carry_mailpit_messages: Option<bool>,
    accept_groups: Vec<String>,
) -> Result<PlanView> {
    crate::work_root_guard::assert_wizard_step_may_start(work_root)?;
    let initial = crate::cutover_wizard::ensure_session(work_root)?;
    crate::safety_io::separate(&initial.production_root, work_root)?;
    let _production = crate::safety_io::operation_lock(&initial.production_root)?;
    let _session = crate::cutover_wizard::lock::acquire_session_lock(work_root)?;
    let mut session = crate::cutover_wizard::ensure_session(work_root)?;
    if session.created_at != initial.created_at
        || session.revision != initial.revision
        || crate::safety_io::normalized(&session.work_root)?
            != crate::safety_io::normalized(work_root)?
    {
        return Err(MigrateError::GateBlocked(
            "session changed or belongs to another work folder; reload before changing choices. Nothing was changed".into(),
        ));
    }
    if session.promote_live_completed {
        return Err(MigrateError::GateBlocked(
            "the new install has been swapped in, so the choices can't change now; the preview they apply to is spent"
                .into(),
        ));
    }
    crate::phpmyadmin_update::storage_repair::ensure_no_pending(work_root)?;
    crate::component_swap::ensure_no_component_update_open(work_root)?;
    if crate::cutover_wizard::recovery_pending(&session)? || session.accepted_at.is_some() {
        return Err(MigrateError::GateBlocked(
            "recover the upgrade or start a new session before changing choices. Nothing was changed".into(),
        ));
    }
    if let Some(run) = crate::autopilot::load_run(work_root)? {
        if run.cutover.as_ref().is_some_and(|c| {
            !c.rehearsal
                && matches!(
                    c.state,
                    crate::autopilot::CutoverState::Running
                        | crate::autopilot::CutoverState::Interrupted
                        | crate::autopilot::CutoverState::NeedsRollback
                        | crate::autopilot::CutoverState::SiteRegressions
                        | crate::autopilot::CutoverState::Completed
                )
        }) {
            return Err(MigrateError::GateBlocked(
                "the upgrade has started; recover it before changing choices. Nothing was changed"
                    .into(),
            ));
        }
    }
    crate::install_registry::ensure_no_other_open_work(
        &session.production_root,
        work_root,
        crate::install_registry::Scope::Upgrade,
    )?;
    if !crate::cutover_wizard::step_completed(
        &session,
        crate::cutover_wizard::WizardStepId::RunGates,
    ) {
        return Err(MigrateError::GateBlocked(
            "cutover pre-flight gates have not completed; run RunGates before changing choices. Nothing was changed".into(),
        ));
    }
    // No list yet (a preview built by an older version): nothing to
    // validate, and the rebuild below makes the list.
    let mut known = if cutover_dir(work_root).join(PLAN_FILE).is_file() {
        saved_plan(work_root)?
    } else {
        Vec::new()
    };
    let mut times = FolderTimes::new();
    for c in &mut known {
        if c.reason.is_empty() {
            classify(
                c,
                &session.production_root,
                &work_root
                    .join("cutover-wizard")
                    .join("promotion-preview")
                    .join(&session.staged_version),
                &mut times,
            );
        }
    }
    let previous = load_decisions(work_root)?;
    let mut kept: BTreeMap<String, Choice> = if accept_groups.is_empty() {
        BTreeMap::new()
    } else {
        previous
            .choices
            .iter()
            .filter(|(id, choice)| {
                known
                    .iter()
                    .any(|c| c.id == **id && (c.carryable || **choice == Choice::Leave))
            })
            .map(|(id, choice)| (id.clone(), *choice))
            .collect()
    };
    for (id, choice) in choices {
        let Some(candidate) = known.iter().find(|c| c.id == id) else {
            continue;
        };
        if choice == Choice::Carry && !candidate.carryable {
            return Err(MigrateError::GateBlocked(format!(
                "\"{}\" can't be carried: {}. Nothing was changed",
                candidate.title,
                candidate.why_not.clone().unwrap_or_default()
            )));
        }
        kept.insert(id, choice);
    }
    let accepted_groups = accept_recommendations(&known, &previous, &mut kept, accept_groups);
    if let Some(reason) = split_certificate_pair(&known, &kept) {
        return Err(MigrateError::GateBlocked(format!(
            "{reason}. Nothing was changed"
        )));
    }
    let messages =
        carry_mailpit_messages.unwrap_or(load_decisions(work_root)?.carry_mailpit_messages);
    if messages {
        crate::mailpit_update::carry::require_stopped(
            &crate::module_process::LiveProcesses,
            &session.production_root,
        )?;
    }
    save_decisions(
        work_root,
        &Decisions {
            carry_mailpit_messages: messages,
            choices: kept,
            accepted_groups,
            saved_at: Some(Utc::now()),
        },
    )?;
    let ctx = crate::cutover_wizard::WizardContext {
        allow_production_writes: false,
        allow_production_reads: false,
        authorization: None,
        db_password: None,
    };
    crate::cutover_wizard::run_step_locked(
        &mut session,
        crate::cutover_wizard::WizardStepId::AssemblyPreview,
        &ctx,
    )?;
    let preview = work_root
        .join("cutover-wizard")
        .join("promotion-preview")
        .join(&session.staged_version);
    let mut shown = view(work_root, &session.production_root, &preview)?;
    if crate::cutover_wizard::ensure_production_matches_preview(&session).is_err() {
        shown.needs_rebuild = true;
    }
    Ok(shown)
}

/// The replaced file a "replace|" candidate id names, lower-cased.
fn replaced_file(id: &str) -> Option<String> {
    id.strip_prefix("replace|")
        .map(|p| p.replace('\\', "/").to_ascii_lowercase())
}

/// A certificate and its private key (same file name, `.crt`/`.cer` and
/// `.key`, both offered as replaced files) where one is carried and the
/// other explicitly left. Apache won't start with a mismatched pair, so the
/// upgrade would end in a failed start and a rollback. An undecided half is
/// allowed while choosing: the upgrade refuses undecided items anyway.
fn split_certificate_pair(
    known: &[Candidate],
    choices: &BTreeMap<String, Choice>,
) -> Option<String> {
    let stem_ext = |file: &str| -> Option<(String, String)> {
        let name = file.rsplit('/').next()?;
        let (stem, ext) = name.rsplit_once('.')?;
        Some((stem.to_owned(), ext.to_owned()))
    };
    for cert in known {
        let Some(cert_file) = replaced_file(&cert.id) else {
            continue;
        };
        let Some((stem, ext)) = stem_ext(&cert_file) else {
            continue;
        };
        if !matches!(ext.as_str(), "crt" | "cer") {
            continue;
        }
        for key in known {
            let Some(key_file) = replaced_file(&key.id) else {
                continue;
            };
            if stem_ext(&key_file) != Some((stem.clone(), "key".into())) {
                continue;
            }
            let (c, k) = (choices.get(&cert.id), choices.get(&key.id));
            let split = matches!(
                (c, k),
                (Some(Choice::Carry), Some(Choice::Leave))
                    | (Some(Choice::Leave), Some(Choice::Carry))
            );
            if split {
                return Some(format!(
                    "{cert_file} and {key_file} are a certificate and its key: keep both of yours or use both of the \
                     new install's. Apache won't start with one from each, so the upgrade would roll back"
                ));
            }
        }
    }
    None
}

fn accept_recommendations(
    known: &[Candidate],
    previous: &Decisions,
    kept: &mut BTreeMap<String, Choice>,
    accept_groups: Vec<String>,
) -> BTreeSet<String> {
    let mut accepted_groups = previous.accepted_groups.clone();
    for group in accept_groups {
        let mut found = false;
        for c in known
            .iter()
            .filter(|c| c.tier == Tier::Routine && c.folder.as_deref() == Some(group.as_str()))
        {
            found = true;
            if let Some(choice) = previous.choices.get(&c.id).copied().or(c.recommend) {
                kept.entry(c.id.clone()).or_insert(choice);
            }
        }
        if found {
            accepted_groups.insert(group);
        }
    }
    accepted_groups
}

/// What the person chose to leave (so it stays only in the rollback folder),
/// as "file: title", from the saved plan. For the warning before the old
/// install is deleted. No plan saved: nothing was offered, so nothing left.
pub fn left_items(work_root: &Path) -> Result<Vec<String>> {
    if !cutover_dir(work_root).join(PLAN_FILE).is_file() {
        return Ok(Vec::new());
    }
    let plan = saved_plan(work_root)?;
    let decisions = load_decisions(work_root)?;
    Ok(plan
        .into_iter()
        .filter(|c| decisions.choices.get(&c.id) == Some(&Choice::Leave))
        .map(|c| format!("{}: {}", c.file, c.title))
        .collect())
}

/// The view for the saved session, for the screens.
pub fn current_view(work_root: &Path) -> Result<PlanView> {
    let session = crate::cutover_wizard::ensure_session(work_root)?;
    let preview = work_root
        .join("cutover-wizard")
        .join("promotion-preview")
        .join(&session.staged_version);
    if !preview.is_dir() {
        return Err(MigrateError::GateBlocked(
            "the preview hasn't been built, so there is nothing to decide yet".into(),
        ));
    }
    if !cutover_dir(work_root).join(PLAN_FILE).is_file() {
        // Rebuilding assembles the new install from the staged tree, which
        // must be a finished stage; one from an older version isn't, and
        // offering a rebuild that is refused would be a dead end.
        let staged = work_root
            .join("staged")
            .join(format!("xampp-{}", session.staged_version))
            .join("xampp");
        let stage_ok = crate::stage::stage_is_complete(&staged);
        return Ok(PlanView {
            carry_mailpit_messages: None,
            items: Vec::new(),
            unsettled: 0,
            decide_open: 0,
            routine_groups_open: 0,
            info: 0,
            folders: Vec::new(),
            needs_rebuild: stage_ok,
            needs_restart: !stage_ok,
        });
    }
    let mut shown = view(work_root, &session.production_root, &preview)?;
    if crate::cutover_wizard::ensure_production_matches_preview(&session).is_err() {
        shown.needs_rebuild = true;
    }
    Ok(shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_candidate_is_visible_and_requires_a_rebuild() {
        let (base, prod, preview) = fixture(false);
        let work = base.join("work");
        assemble(&work, &prod, &preview).unwrap();
        let before = view(&work, &prod, &preview).unwrap();
        assert!(!before.needs_rebuild);
        write(&prod, "new-project/file.txt", "new content", false);
        let shown = view(&work, &prod, &preview).unwrap();
        assert!(shown.needs_rebuild);
        assert_eq!(shown.unsettled, before.unsettled + 1);
        assert!(shown
            .items
            .iter()
            .any(|i| i.candidate.id == "content|new-project/" && i.state == State::Undecided));
        assert_eq!(
            shown.unsettled,
            unsettled(&work, &prod, &preview).unwrap().len()
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn choosing_refuses_shared_work_or_install_contention_before_any_write() {
        let base = temp("choices-contention");
        let (work, prod) = (base.join("work"), base.join("prod"));
        std::fs::create_dir_all(&prod).unwrap();
        crate::cutover_wizard::start_session(
            work.clone(),
            prod.clone(),
            "9.9.9".into(),
            base.join("old"),
            false,
        )
        .unwrap();
        let session_path = crate::cutover_wizard::session_path(&work);
        let before = std::fs::read(&session_path).unwrap();
        for target in [&work, &prod] {
            let target = target.clone();
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let holder = std::thread::spawn(move || {
                let _lock = crate::safety_io::operation_lock(&target).unwrap();
                ready_tx.send(()).unwrap();
                done_rx.recv().unwrap();
            });
            ready_rx.recv().unwrap();
            let result = apply_choices(&work, BTreeMap::new());
            done_tx.send(()).unwrap();
            holder.join().unwrap();
            assert!(result.is_err());
            assert!(!decisions_path(&work).exists());
            assert_eq!(std::fs::read(&session_path).unwrap(), before);
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn choosing_refuses_component_or_storage_recovery_before_saving() {
        let base = temp("choices-recovery");
        let (work, prod) = (base.join("work"), base.join("prod"));
        std::fs::create_dir_all(&prod).unwrap();
        crate::cutover_wizard::start_session(
            work.clone(),
            prod,
            "9.9.9".into(),
            base.join("old"),
            false,
        )
        .unwrap();
        for (rel, body) in [
            ("php-update-journal.json", r#"{"step":"switched"}"#),
            ("phpmyadmin-storage-repair.json", "broken recovery evidence"),
        ] {
            write(&work, rel, body, false);
            let refused = apply_choices(&work, BTreeMap::new())
                .unwrap_err()
                .to_string();
            assert!(
                refused.contains("still open") || refused.contains("storage repair journal"),
                "{refused}"
            );
            assert!(!decisions_path(&work).exists());
            std::fs::remove_file(work.join(rel)).unwrap();
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    fn temp(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("xampp-carry-{tag}-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(root: &Path, rel: &str, text: &str, crlf: bool) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = if crlf {
            text.replace('\n', "\r\n")
        } else {
            text.to_string()
        };
        std::fs::write(path, text).unwrap();
    }

    /// The differences found on the VM, in miniature: production has what the
    /// new vendor tree lacks (enabled extensions, a charset, an `Alias` for a
    /// site, a custom HTTPS virtual host with its certificate, `php7/`).
    fn fixture(crlf: bool) -> (PathBuf, PathBuf, PathBuf) {
        let base = temp("tree");
        let (prod, preview) = (base.join("prod"), base.join("preview"));
        let p = prod.to_string_lossy().replace('\\', "/");

        write(&prod, "php/php.ini", "[PHP]\nextension=curl\nextension=gd\nextension=intl\nextension=sqlite3\nextension=zip\nmemory_limit=128M\n[mail function]\nmail.mixed_lf_and_crlf=Off\n", crlf);
        write(&preview, "php/php.ini", "[PHP]\nextension=curl\n;extension=gd\n;extension=intl\n;extension=sqlite3\n;extension=zip\nmemory_limit=128M\n[mail function]\n;mail.add_x_header=Off\n[mysqli]\nmysqli.reconnect=Off\n", crlf);
        for dll in ["curl", "gd", "intl", "sqlite3", "zip"] {
            write(&preview, &format!("php/ext/php_{dll}.dll"), "dll", false);
        }

        write(&prod, "mysql/bin/my.ini", "[client]\nport=3306\ndefault-character-set=utf8mb4\n[mysqld]\nport=3306\ncharacter-set-server=utf8mb4\ncollation-server=utf8mb4_general_ci\nquery_cache_size=16M\n", crlf);
        write(
            &preview,
            "mysql/bin/my.ini",
            "[client]\nport=3306\n[mysqld]\nport=3306\n[mysqldump]\nquick\n",
            crlf,
        );

        write(&prod, "apache/conf/httpd.conf", "Listen 80\nLoadModule rewrite_module modules/mod_rewrite.so\nLoadModule version_module modules/mod_version.so\nInclude conf/extra/httpd-multilang-errordoc.conf\n", crlf);
        write(&preview, "apache/conf/httpd.conf", "Listen 80\nLoadModule rewrite_module modules/mod_rewrite.so\n#LoadModule version_module modules/mod_version.so\n#Include conf/extra/httpd-multilang-errordoc.conf\n", crlf);
        write(&preview, "apache/modules/mod_version.so", "so", false);
        write(
            &prod,
            "apache/conf/extra/httpd-multilang-errordoc.conf",
            "# errordocs\n",
            false,
        );
        write(
            &preview,
            "apache/conf/extra/httpd-multilang-errordoc.conf",
            "# errordocs\n",
            false,
        );

        let xampp_conf = |alias: bool| {
            let mut t = String::from("Alias /phpmyadmin \"{P}/phpMyAdmin/\"\n<Directory \"{P}/phpMyAdmin\">\n    AllowOverride AuthConfig\n</Directory>\n");
            if alias {
                t.push_str("Alias /crm \"{P}/htdocs/agency/crm/public_html/\"\n<Directory \"{P}/htdocs/agency/crm/public_html\">\n    AllowOverride All\n    Require all granted\n</Directory>\n");
            }
            t.replace("{P}", &p)
        };
        write(
            &prod,
            "apache/conf/extra/httpd-xampp.conf",
            &xampp_conf(true),
            crlf,
        );
        write(
            &preview,
            "apache/conf/extra/httpd-xampp.conf",
            &xampp_conf(false),
            crlf,
        );
        write(
            &prod,
            "htdocs/agency/crm/public_html/index.php",
            "<?php",
            false,
        );

        let ssl = |custom: bool, stock_cache: bool| {
            let cache = if stock_cache {
                "SSLSessionCache \"shmcb:/xampp/apache/logs/ssl_scache(512000)\"".to_string()
            } else {
                format!("SSLSessionCache \"shmcb:{p}/apache/logs/ssl_scache(512000)\"")
            };
            let mut t = format!("Listen 443\n{cache}\n<VirtualHost _default_:443>\n    DocumentRoot \"{p}/htdocs\"\n    SSLEngine on\n    SSLCertificateFile \"conf/ssl.crt/server.crt\"\n</VirtualHost>\n");
            if custom {
                t.push_str("<VirtualHost *:443>\n    ServerName localhost\n    ServerAlias *.localost\n    SSLEngine on\n    SSLCertificateFile \"ssl/localhost/server.crt\"\n    SSLCertificateKeyFile \"ssl/localhost/server.key\"\n</VirtualHost>\n");
            }
            t
        };
        write(
            &prod,
            "apache/conf/extra/httpd-ssl.conf",
            &ssl(true, false),
            crlf,
        );
        write(
            &preview,
            "apache/conf/extra/httpd-ssl.conf",
            &ssl(false, true),
            crlf,
        );
        write(&prod, "apache/ssl/cert.conf", "[req]\n", false);
        write(&prod, "apache/ssl/localhost/server.crt", "CERT", false);
        write(&prod, "apache/ssl/localhost/server.key", "KEY", false);

        write(&prod, "php7/php.exe", "old php", false);
        write(&prod, "tenon-bulk.zip", "zip bytes", false);
        (base, prod, preview)
    }

    fn by_title<'a>(plan: &'a [Candidate], needle: &str) -> &'a Candidate {
        plan.iter()
            .find(|c| c.title.contains(needle))
            .unwrap_or_else(|| {
                panic!(
                    "no candidate with {needle:?}: {:#?}",
                    plan.iter().map(|c| &c.title).collect::<Vec<_>>()
                )
            })
    }

    fn carry_all(plan: &[Candidate]) -> Decisions {
        Decisions {
            carry_mailpit_messages: false,
            choices: plan
                .iter()
                .filter(|c| c.carryable)
                .map(|c| (c.id.clone(), Choice::Carry))
                .collect(),
            accepted_groups: Default::default(),
            saved_at: None,
        }
    }

    #[test]
    fn what_the_upgrade_would_drop_is_listed_with_what_carrying_each_needs() {
        let (base, prod, preview) = fixture(false);
        let plan = plan(&prod, &preview).unwrap();

        // Files and folders.
        for path in [
            "php7/",
            "tenon-bulk.zip",
            "apache/ssl/cert.conf",
            "apache/ssl/localhost/server.crt",
            "apache/ssl/localhost/server.key",
        ] {
            let c = plan
                .iter()
                .find(|c| c.id == format!("content|{path}"))
                .unwrap_or_else(|| panic!("{path}"));
            assert!(c.carryable && c.kind == Kind::Content, "{path}");
        }
        // The settings.
        assert!(by_title(&plan, "Enable PHP extension gd").carryable);
        assert!(by_title(&plan, "Enable PHP extension zip").carryable);
        assert!(by_title(&plan, "mail.mixed_lf_and_crlf").carryable);
        assert!(by_title(&plan, "default_character_set = utf8mb4").carryable);
        assert!(by_title(&plan, "character_set_server = utf8mb4").carryable);
        let query_cache = by_title(&plan, "query_cache_size");
        assert!(
            !query_cache.carryable,
            "an option that may not exist in the new MariaDB"
        );
        assert!(query_cache
            .why_not
            .as_deref()
            .unwrap()
            .contains("stops it starting"));
        // Apache: the site's alias and its directory block, the module and the include.
        assert!(by_title(&plan, "Alias /crm").carryable);
        assert!(
            by_title(
                &plan,
                "<Directory \"<XAMPP>/htdocs/agency/crm/public_html\">"
            )
            .carryable
        );
        assert!(by_title(&plan, "LoadModule version_module").carryable);
        assert!(by_title(&plan, "Include conf/extra/httpd-multilang-errordoc.conf").carryable);
        // The HTTPS virtual host brings its certificate files with it.
        let vhost = by_title(&plan, "<VirtualHost *:443>");
        assert!(
            vhost.carryable && vhost.kind == Kind::ApacheBlock,
            "{vhost:?}"
        );
        assert_eq!(
            vhost.requires,
            [
                "content|apache/ssl/localhost/server.crt",
                "content|apache/ssl/localhost/server.key"
            ]
        );
        // The same cache path spelled two ways is not a difference.
        assert!(
            plan.iter().all(|c| !c.title.contains("SSLSessionCache")),
            "{:#?}",
            plan.iter().map(|c| &c.title).collect::<Vec<_>>()
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn carrying_everything_puts_it_in_the_preview_and_leaves_production_alone() {
        for crlf in [false, true] {
            let (base, prod, preview) = fixture(crlf);
            let production_before = crate::config_diff::production_fingerprint(&prod).unwrap();
            let planned = plan_internal(&prod, &preview).unwrap();
            let candidates: Vec<Candidate> = planned.iter().map(|p| p.candidate.clone()).collect();
            let report = apply_planned(&planned, &carry_all(&candidates), &prod, &preview);
            assert!(report.skipped.is_empty(), "{:?}", report.skipped);

            let read = |rel: &str| std::fs::read_to_string(preview.join(rel)).unwrap();
            let eol = if crlf { "\r\n" } else { "\n" };
            // php.ini: the commented extensions are switched on where they were, once.
            let ini = read("php/php.ini");
            for ext in ["gd", "intl", "sqlite3", "zip"] {
                assert_eq!(
                    ini.matches(&format!("\nextension={ext}")).count(),
                    1,
                    "{ext}: {ini}"
                );
                assert!(!ini.contains(&format!(";extension={ext}")), "{ext}: {ini}");
            }
            assert!(ini.contains("mail.mixed_lf_and_crlf=Off"), "{ini}");
            assert!(
                !ini.replace("\r\n", "").contains('\n') || !crlf,
                "line endings kept"
            );
            // my.ini: each option in its own group.
            let my = read("mysql/bin/my.ini");
            let client = my.split("[mysqld]").next().unwrap();
            assert!(client.contains("default-character-set=utf8mb4"), "{my}");
            let mysqld = my
                .split("[mysqld]")
                .nth(1)
                .unwrap()
                .split("[mysqldump]")
                .next()
                .unwrap();
            assert!(
                mysqld.contains("character-set-server=utf8mb4")
                    && mysqld.contains("collation-server=utf8mb4_general_ci"),
                "{my}"
            );
            assert!(
                !my.contains("query_cache_size"),
                "the unchecked option is not carried"
            );
            // httpd.conf: switched on in place, no second copy.
            let httpd = read("apache/conf/httpd.conf");
            assert!(
                httpd.contains(&format!(
                    "{eol}LoadModule version_module modules/mod_version.so"
                )),
                "{httpd}"
            );
            assert_eq!(httpd.matches("version_module").count(), 1, "{httpd}");
            assert_eq!(
                httpd.matches("httpd-multilang-errordoc.conf").count(),
                1,
                "{httpd}"
            );
            assert!(
                !httpd.contains("#Include conf/extra/httpd-multilang"),
                "{httpd}"
            );
            // httpd-xampp.conf: the alias and the directory block, once each.
            let xampp = read("apache/conf/extra/httpd-xampp.conf");
            assert_eq!(xampp.matches("Alias /crm").count(), 1, "{xampp}");
            assert_eq!(
                xampp.matches("htdocs/agency/crm/public_html\">").count(),
                1,
                "{xampp}"
            );
            assert!(xampp.contains(CARRIED_NOTE), "{xampp}");
            // httpd-ssl.conf: the custom host, and the files it names are there.
            let ssl = read("apache/conf/extra/httpd-ssl.conf");
            assert_eq!(ssl.matches("<VirtualHost *:443>").count(), 1, "{ssl}");
            assert_eq!(
                ssl.matches("Listen 443").count(),
                1,
                "no duplicate Listen: {ssl}"
            );
            assert_eq!(read("apache/ssl/localhost/server.crt"), "CERT");
            assert_eq!(read("apache/ssl/localhost/server.key"), "KEY");
            assert_eq!(read("php7/php.exe"), "old php");
            assert_eq!(read("tenon-bulk.zip"), "zip bytes");
            // Nothing is left to decide, and production is byte for byte as it was.
            let remaining: Vec<String> = plan(&prod, &preview)
                .unwrap()
                .into_iter()
                .map(|c| c.title)
                .collect();
            assert_eq!(
                remaining,
                ["MariaDB setting: [mysqld] query_cache_size = 16M"],
                "{remaining:?}"
            );
            assert_eq!(
                crate::config_diff::production_fingerprint(&prod).unwrap(),
                production_before
            );
            std::fs::remove_dir_all(base).unwrap();
        }
    }

    /// Pass 14 L3: carrying a certificate without its key (or the key
    /// without the certificate) is refused; both, neither, or one still
    /// undecided is fine.
    #[test]
    fn a_certificate_and_its_key_cant_be_split() {
        let base = temp("certpair");
        let (prod, preview) = (base.join("prod"), base.join("preview"));
        write(&prod, "apache/conf/ssl.crt/server.crt", "MY CERT", false);
        write(&prod, "apache/conf/ssl.key/server.key", "MY KEY", false);
        write(
            &preview,
            "apache/conf/ssl.crt/server.crt",
            "STOCK CERT",
            false,
        );
        write(
            &preview,
            "apache/conf/ssl.key/server.key",
            "STOCK KEY",
            false,
        );
        let known: Vec<Candidate> = plan_internal(&prod, &preview)
            .unwrap()
            .into_iter()
            .map(|p| p.candidate)
            .collect();
        let (crt, key) = (
            "replace|apache/conf/ssl.crt/server.crt".to_string(),
            "replace|apache/conf/ssl.key/server.key".to_string(),
        );
        let pick = |c: Option<Choice>, k: Option<Choice>| {
            let mut m = BTreeMap::new();
            if let Some(c) = c {
                m.insert(crt.clone(), c);
            }
            if let Some(k) = k {
                m.insert(key.clone(), k);
            }
            split_certificate_pair(&known, &m)
        };
        let refused = pick(Some(Choice::Carry), Some(Choice::Leave)).unwrap();
        assert!(
            refused.contains("server.crt") && refused.contains("server.key"),
            "{refused}"
        );
        assert!(pick(Some(Choice::Leave), Some(Choice::Carry)).is_some());
        assert!(pick(Some(Choice::Carry), Some(Choice::Carry)).is_none());
        assert!(pick(Some(Choice::Leave), Some(Choice::Leave)).is_none());
        assert!(pick(Some(Choice::Carry), None).is_none());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_hand_installed_localhost_certificate_is_offered_and_carried_over_the_stock_one() {
        let base = temp("stockcert");
        let (prod, preview) = (base.join("prod"), base.join("preview"));
        write(
            &prod,
            "apache/conf/ssl.crt/server.crt",
            "MY TRUSTED CERT",
            false,
        );
        write(&prod, "apache/conf/ssl.key/server.key", "MY KEY", false);
        write(
            &preview,
            "apache/conf/ssl.crt/server.crt",
            "STOCK CERT",
            false,
        );
        write(
            &preview,
            "apache/conf/ssl.key/server.key",
            "STOCK KEY",
            false,
        );
        // Identical in both: nothing to decide.
        write(&prod, "apache/conf/mime.types", "text/html html\n", false);
        write(
            &preview,
            "apache/conf/mime.types",
            "text/html html\n",
            false,
        );

        let planned = plan_internal(&prod, &preview).unwrap();
        let ids: Vec<&str> = planned.iter().map(|p| p.candidate.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "replace|apache/conf/ssl.crt/server.crt",
                "replace|apache/conf/ssl.key/server.key"
            ],
        );
        for p in &planned {
            assert!(
                p.candidate.carryable && p.candidate.kind == Kind::ReplacedFile,
                "{:?}",
                p.candidate
            );
            assert!(
                p.candidate.detail.contains("https://localhost"),
                "{}",
                p.candidate.detail
            );
        }
        let candidates: Vec<Candidate> = planned.iter().map(|p| p.candidate.clone()).collect();
        let report = apply_planned(&planned, &carry_all(&candidates), &prod, &preview);
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
        let read = |rel: &str| std::fs::read_to_string(preview.join(rel)).unwrap();
        assert_eq!(read("apache/conf/ssl.crt/server.crt"), "MY TRUSTED CERT");
        assert_eq!(read("apache/conf/ssl.key/server.key"), "MY KEY");
        assert!(plan_internal(&prod, &preview).unwrap().is_empty());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn choosing_a_virtual_host_carries_its_certificate_files_with_it() {
        let (base, prod, preview) = fixture(false);
        let planned = plan_internal(&prod, &preview).unwrap();
        let vhost = planned
            .iter()
            .find(|p| p.candidate.title.contains("<VirtualHost *:443>"))
            .unwrap();
        let mut decisions = Decisions::default();
        decisions
            .choices
            .insert(vhost.candidate.id.clone(), Choice::Carry);
        // The certificate files themselves were left, yet are carried along.
        decisions.choices.insert(
            "content|apache/ssl/localhost/server.crt".into(),
            Choice::Leave,
        );
        let report = apply_planned(&planned, &decisions, &prod, &preview);
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
        assert!(preview.join("apache/ssl/localhost/server.crt").is_file());
        assert!(preview.join("apache/ssl/localhost/server.key").is_file());
        assert!(!preview.join("php7").exists(), "only what was chosen");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn what_cannot_be_carried_is_refused_and_nothing_is_half_applied() {
        let (base, prod, preview) = fixture(false);
        // An extension DLL from the old PHP, an old LoadFile, a missing DLL.
        write(&prod, "php/ext/php_old.dll", "old build", false);
        write(
            &prod,
            "apache/conf/extra/httpd-xampp.conf",
            &format!(
                "{}\nLoadFile \"{}/php/libeay32.dll\"\n",
                std::fs::read_to_string(prod.join("apache/conf/extra/httpd-xampp.conf")).unwrap(),
                prod.to_string_lossy().replace('\\', "/")
            ),
            false,
        );
        let current = std::fs::read_to_string(prod.join("php/php.ini")).unwrap();
        std::fs::write(
            prod.join("php/php.ini"),
            format!("{current}extension=mysterious\n"),
        )
        .unwrap();
        let plan = plan(&prod, &preview).unwrap();
        let dll = by_title(&plan, "php/ext/php_old.dll");
        assert!(!dll.carryable && dll.why_not.as_deref().unwrap().contains("old version"));
        let load_file = by_title(&plan, "LoadFile");
        assert!(
            !load_file.carryable
                && load_file
                    .why_not
                    .as_deref()
                    .unwrap()
                    .contains("libeay32.dll"),
            "{load_file:?}"
        );
        let mystery = by_title(&plan, "Enable PHP extension mysterious");
        assert!(
            !mystery.carryable
                && mystery
                    .why_not
                    .as_deref()
                    .unwrap()
                    .contains("php_mysterious.dll")
        );

        // Old choices for informational items are ignored, never applied.
        let planned = plan_internal(&prod, &preview).unwrap();
        let mut decisions = Decisions::default();
        for c in [dll, load_file, mystery] {
            decisions.choices.insert(c.id.clone(), Choice::Carry);
        }
        let report = apply_planned(&planned, &decisions, &prod, &preview);
        assert!(
            report.carried.is_empty() && report.skipped.is_empty(),
            "{report:?}"
        );
        assert!(!preview.join("php/ext/php_old.dll").exists());
        assert!(!std::fs::read_to_string(preview.join("php/php.ini"))
            .unwrap()
            .contains("mysterious"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_link_is_never_copied_into_the_preview() {
        let (base, prod, preview) = fixture(false);
        let target = base.join("elsewhere");
        std::fs::create_dir_all(&target).unwrap();
        write(&target, "secret.txt", "private", false);
        // A junction inside a folder that would be carried.
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(prod.join("php7").join("linked"))
            .arg(&target)
            .output();
        if status.is_ok_and(|o| o.status.success()) {
            let planned = plan_internal(&prod, &preview).unwrap();
            let mut decisions = Decisions::default();
            decisions
                .choices
                .insert("content|php7/".into(), Choice::Carry);
            let report = apply_planned(&planned, &decisions, &prod, &preview);
            assert!(report.carried.is_empty(), "{report:?}");
            assert!(report.skipped[0].reason.contains("link"), "{report:?}");
            assert!(
                !preview.join("php7").exists(),
                "the partial copy is removed"
            );
            assert!(!preview.join("php7/linked/secret.txt").exists());
            let _ = std::process::Command::new("cmd")
                .args(["/C", "rmdir"])
                .arg(prod.join("php7").join("linked"))
                .output();
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn group_acceptance_is_explicit_and_keeps_overrides() {
        let base = temp("groups");
        let old = base.join("old");
        let work = base.join("work");
        write(&old, "php/pear/legacy/one.php", "x", false);
        write(&old, "php/pear/legacy/two.php", "x", false);
        let mut known: Vec<_> = ["one.php", "two.php"]
            .iter()
            .map(|name| {
                let mut c = content_candidate(&format!("php/pear/legacy/{name}"), false).candidate;
                c.tier = Tier::Routine;
                c.recommend = Some(Choice::Leave);
                c.folder = Some("php/pear/".into());
                c
            })
            .collect();
        let mut previous = Decisions::default();
        previous.choices.insert(known[0].id.clone(), Choice::Carry);
        let mut kept = BTreeMap::new();
        let accepted =
            accept_recommendations(&known, &previous, &mut kept, vec!["php/pear/".into()]);
        assert_eq!(kept[&known[0].id], Choice::Carry);
        assert_eq!(kept[&known[1].id], Choice::Leave);
        let decisions = Decisions {
            choices: kept,
            accepted_groups: accepted,
            ..Default::default()
        };
        save_decisions(&work, &decisions).unwrap();
        let loaded = load_decisions(&work).unwrap();
        assert!(loaded.accepted_groups.contains("php/pear/"));
        known.push(content_candidate("php/pear/legacy/new.php", false).candidate);
        assert!(!loaded.choices.contains_key(&known[2].id));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[ignore = "requires CARRY_S0_ROOT with old/xampp, old74/xampp and new/xampp vendor trees"]
    fn cross_version_vendor_tiers() {
        let root = PathBuf::from(std::env::var_os("CARRY_S0_ROOT").expect("set CARRY_S0_ROOT"));
        for (old, expected) in [("old", [9, 9, 194]), ("old74", [13, 9, 258])] {
            let production = root.join(old).join("xampp");
            let preview = root.join("new").join("xampp");
            let candidates = plan(&production, &preview).unwrap();
            let counts = [Tier::Decide, Tier::Routine, Tier::Info]
                .map(|tier| candidates.iter().filter(|c| c.tier == tier).count());
            println!("{old}: {counts:?}");
            assert_eq!(counts, expected);
            let work = temp("cross-version");
            assemble(&work, &production, &preview).unwrap();
            let shown = view(&work, &production, &preview).unwrap();
            assert_eq!(shown.info, expected[2]);
            assert_eq!(shown.decide_open, expected[0]);
            assert_eq!(
                shown.unsettled,
                shown.decide_open + shown.routine_groups_open
            );
            std::fs::remove_dir_all(work).unwrap();
        }
    }

    #[test]
    fn folder_summary_and_new_items_stay_open() {
        let base = temp("folder-view");
        let old = base.join("old");
        let new = base.join("new");
        let work = base.join("work");
        write(&old, "php/shared.txt", "same", false);
        write(&new, "php/shared.txt", "same", false);
        write(&old, "php/pear/legacy/one.php", "x", false);
        write(&old, "php/ext/old.dll", "x", false);
        assemble(&work, &old, &new).unwrap();
        let before = view(&work, &old, &new).unwrap();
        let folder = before
            .folders
            .iter()
            .find(|f| f.folder == "php/pear/")
            .unwrap();
        assert_eq!(folder.count, 1);
        assert!(!folder.settled);
        assert!(before.info > 0);
        let mut decisions = Decisions::default();
        decisions.accepted_groups.insert(folder.folder.clone());
        for item in &before.items {
            if item.candidate.folder.as_deref() == Some("php/pear/") {
                decisions
                    .choices
                    .insert(item.candidate.id.clone(), Choice::Leave);
            }
        }
        save_decisions(&work, &decisions).unwrap();
        let after = view(&work, &old, &new).unwrap();
        assert!(
            after
                .folders
                .iter()
                .find(|f| f.folder == "php/pear/")
                .unwrap()
                .settled
        );
        write(&old, "php/pear/legacy/new.php", "new", false);
        let after_new = view(&work, &old, &new).unwrap();
        assert!(after_new.needs_rebuild);
        assert!(after_new.unsettled > after.unsettled);
        assert!(unsettled(&work, &old, &new)
            .unwrap()
            .iter()
            .any(|c| c.file.ends_with("new.php")));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn old_saved_candidates_without_new_fields_load() {
        let work = temp("legacy-plan");
        std::fs::create_dir_all(cutover_dir(&work)).unwrap();
        std::fs::write(cutover_dir(&work).join(PLAN_FILE), r#"[{"id":"x","kind":"content","file":"x","title":"x","detail":"x","carryable":true,"why_not":null}]"#).unwrap();
        let candidates = saved_plan(&work).unwrap();
        assert_eq!(candidates[0].tier, Tier::Decide);
        assert!(candidates[0].requires.is_empty());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn classification_protects_custom_files_and_settles_binaries() {
        let base = temp("tiers");
        let old = base.join("old");
        let new = base.join("new");
        write(&old, "php/pear/legacy/vendor.php", "x", false);
        let mut vendor = content_candidate("php/pear/legacy/vendor.php", false).candidate;
        classify(&mut vendor, &old, &new, &mut FolderTimes::new());
        assert_eq!(vendor.tier, Tier::Routine);
        assert_eq!(vendor.recommend, Some(Choice::Leave));
        assert_eq!(vendor.folder.as_deref(), Some("php/pear/"));
        std::fs::create_dir_all(new.join("php/pear/legacy")).unwrap();
        classify(&mut vendor, &old, &new, &mut FolderTimes::new());
        assert_eq!(vendor.tier, Tier::Decide);
        assert_eq!(vendor.recommend, None);
        let mut setting = content_candidate("php/pear/old/custom.ini", false).candidate;
        classify(&mut setting, &old, &new, &mut FolderTimes::new());
        assert_eq!(setting.tier, Tier::Decide);
        assert_eq!(setting.recommend, None);
        for path in ["perl/lib/old/module.pm", "contrib/old/script.pl"] {
            let mut candidate = content_candidate(path, false).candidate;
            classify(&mut candidate, &old, &new, &mut FolderTimes::new());
            assert_eq!(candidate.tier, Tier::Routine, "{path}");
        }
        let mut app = content_candidate("tomcat/webapps/myapp/index.jsp", false).candidate;
        classify(&mut app, &old, &new, &mut FolderTimes::new());
        assert_eq!(app.tier, Tier::Decide);
        write(&old, "perl/lib/custom/old.pm", "old", false);
        write(&old, "perl/lib/custom/new.pm", "new", false);
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(old.join("perl/lib/custom/old.pm"))
            .unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
            .unwrap();
        let mut custom = content_candidate("perl/lib/custom/new.pm", false).candidate;
        classify(&mut custom, &old, &new, &mut FolderTimes::new());
        assert_eq!(custom.tier, Tier::Decide);
        assert_eq!(custom.recommend, None);
        let mut binary = content_candidate("php/ext/old.dll", false).candidate;
        classify(&mut binary, &old, &new, &mut FolderTimes::new());
        assert_eq!(binary.tier, Tier::Info);
        assert_eq!(binary.recommend, None);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn leaving_an_item_settles_it_and_undecided_ones_stay_unsettled() {
        let (base, prod, preview) = fixture(false);
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let all = plan(&prod, &preview).unwrap();
        assert_eq!(
            unsettled(&work, &prod, &preview).unwrap().len(),
            all.iter().filter(|c| c.tier != Tier::Info).count()
        );
        let mut decisions = Decisions::default();
        for c in &all {
            decisions.choices.insert(c.id.clone(), Choice::Leave);
        }
        save_decisions(&work, &decisions).unwrap();
        assert!(unsettled(&work, &prod, &preview).unwrap().is_empty());
        // One more thing appears in production later: it is undecided.
        write(&prod, "another-folder/file.txt", "x", false);
        let left = unsettled(&work, &prod, &preview).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, "content|another-folder/");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn saved_choices_round_trip_and_a_damaged_file_is_never_read_as_no_choices() {
        let work = temp("decisions");
        assert!(load_decisions(&work).unwrap().choices.is_empty());
        let mut decisions = Decisions::default();
        decisions
            .choices
            .insert("content|php7/".into(), Choice::Carry);
        decisions
            .choices
            .insert("content|tenon-bulk.zip".into(), Choice::Leave);
        save_decisions(&work, &decisions).unwrap();
        let loaded = load_decisions(&work).unwrap();
        assert_eq!(loaded.choices, decisions.choices);
        std::fs::write(decisions_path(&work), "{ truncated").unwrap();
        let refused = load_decisions(&work).unwrap_err().to_string();
        assert!(refused.contains("is damaged"), "{refused}");
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn access_rules_replace_the_complete_set_and_database_bindings_are_carryable() {
        let (base, prod, preview) = fixture(false);
        write(
            &prod,
            "apache/conf/httpd.conf",
            "<Directory \"/xampp/htdocs\">\nRequire local\n</Directory>\n",
            false,
        );
        write(
            &preview,
            "apache/conf/httpd.conf",
            "<Directory \"/xampp/htdocs\">\nRequire all granted\n</Directory>\n",
            false,
        );
        write(
            &prod,
            "mysql/bin/my.ini",
            "[mysqld]\nbind-address=127.0.0.1\nskip-networking\n",
            false,
        );
        write(&preview, "mysql/bin/my.ini", "[mysqld]\n", false);
        let items = plan(&prod, &preview).unwrap();
        let rule = by_title(&items, ACCESS_GROUP);
        assert!(rule.carryable);
        assert!(rule.detail.contains("Require local"));
        let work = base.join("work");
        save_decisions(&work, &carry_all(&items)).unwrap();
        assemble(&work, &prod, &preview).unwrap();
        let merged = std::fs::read_to_string(preview.join("apache/conf/httpd.conf")).unwrap();
        let active: Vec<_> = merged
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with('#'))
            .collect();
        assert!(active.contains(&"Require local"), "{merged}");
        assert!(!active.contains(&"Require all granted"), "{merged}");
        assert!(by_title(&items, "bind_address").carryable);
        assert!(by_title(&items, "skip_networking").carryable);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn apache_files_are_read_by_construct_not_by_line() {
        let plain = |t: &str| t.to_string();
        let nodes = parse_apache(
            "Listen 80\n# comment\n<VirtualHost *:80>\n  ServerName a.test\n  <Directory \"/x\">\n    Require all granted\n  </Directory>\n</VirtualHost>\nAlias /a \\\n  \"/b\"\n",
            &plain,
        )
        .unwrap();
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[1].head, "<VirtualHost *:80>");
        assert_eq!(nodes[1].children.as_ref().unwrap().len(), 2);
        assert_eq!(
            nodes[2].head, "Alias /a \"/b\"",
            "a continued line is one directive"
        );
        assert_eq!((nodes[2].start, nodes[2].end), (8, 9));
        assert!(parse_apache("<IfModule x>\nListen 80\n", &plain).is_err());
        assert!(parse_apache("</IfModule>\n", &plain).is_err());

        // A block both files have is compared inside, so a carried line
        // lands in the new file's own block and nothing is duplicated.
        let new =
            parse_apache("<Directory \"/x\">\n  Options None\n</Directory>\n", &plain).unwrap();
        let old = parse_apache(
            "<Directory \"/x\">\n  Options None\n  AllowOverride All\n</Directory>\n",
            &plain,
        )
        .unwrap();
        let mut found = Vec::new();
        diff_nodes(&old, &new, &mut Vec::new(), &mut found);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].parent, ["<Directory \"/x\">"]);
        assert_eq!(found[0].node.head, "AllowOverride All");
        let merged = apply_apache(
            "<Directory \"/x\">\n  Options None\n</Directory>\n",
            &found[0],
            Path::new("C:/xampp"),
            &plain,
        )
        .unwrap();
        assert_eq!(merged.matches("<Directory").count(), 1, "{merged}");
        assert!(
            merged.find("AllowOverride All").unwrap() < merged.find("</Directory>").unwrap(),
            "{merged}"
        );
    }

    #[test]
    fn ini_settings_are_merged_into_their_own_section() {
        // A commented extension is switched on in place.
        let text = "[PHP]\nextension=curl\n;extension=gd\n\n[Date]\n";
        let out = set_ini_value(text, "php", "extension", "extension=gd", true, "gd");
        assert_eq!(out, "[PHP]\nextension=curl\nextension=gd\n\n[Date]\n");
        // One that isn't there goes after the last of its kind.
        let out = set_ini_value(
            "[PHP]\nextension=curl\nextension=zip\nx=1\n",
            "php",
            "extension",
            "extension=intl",
            true,
            "intl",
        );
        assert_eq!(
            out,
            "[PHP]\nextension=curl\nextension=zip\nextension=intl\nx=1\n"
        );
        // Already on: untouched.
        let same = "[PHP]\nextension=php_gd.dll\n";
        assert_eq!(
            set_ini_value(same, "php", "extension", "extension=gd", true, "gd"),
            same
        );
        // A single value replaces the active one; a missing section is added.
        assert_eq!(
            set_ini_value(
                "[PHP]\nmemory_limit=128M\n",
                "php",
                "memory_limit",
                "memory_limit=512M",
                false,
                "512M"
            ),
            "[PHP]\nmemory_limit=512M\n"
        );
        assert_eq!(
            set_ini_value(
                "[PHP]\nx=1\n",
                "mail function",
                "mail.log",
                "mail.log=\"c:/m.log\"",
                false,
                "c:/m.log"
            ),
            "[PHP]\nx=1\n\n[mail function]\nmail.log=\"c:/m.log\"\n"
        );
        // CRLF stays CRLF.
        let crlf = set_ini_value(
            "[client]\r\nport=3306\r\n",
            "client",
            "default_character_set",
            "default-character-set=utf8mb4",
            false,
            "utf8mb4",
        );
        assert_eq!(
            crlf,
            "[client]\r\nport=3306\r\ndefault-character-set=utf8mb4\r\n"
        );
    }

    #[test]
    fn choosing_and_rebuilding_walks_every_item_from_undecided_to_settled() {
        let (base, prod, preview) = fixture(false);
        let work = base.join("work");
        // The preview as the vendor tree leaves it, kept to rebuild from.
        let pristine = base.join("pristine");
        copy_tree(&preview, &pristine, true).unwrap();
        // First build: nothing chosen, everything is waiting for a decision.
        let first = assemble(&work, &prod, &preview).unwrap();
        assert!(first.carried.is_empty());
        let before = view(&work, &prod, &preview).unwrap();
        assert!(
            before.unsettled > 10
                && before
                    .items
                    .iter()
                    .all(|i| i.state == State::Undecided || i.candidate.tier == Tier::Info)
        );

        // Carry what can be carried, leave the rest, then rebuild the preview
        // from scratch (as Assembly preview does) with those choices.
        let mut decisions = Decisions::default();
        for item in &before.items {
            let choice = if item.candidate.carryable {
                Choice::Carry
            } else {
                Choice::Leave
            };
            decisions.choices.insert(item.candidate.id.clone(), choice);
        }
        save_decisions(&work, &decisions).unwrap();
        // Assembly preview copies the staged tree over the preview afresh.
        std::fs::remove_dir_all(&preview).unwrap();
        copy_tree(&pristine, &preview, true).unwrap();
        let report = assemble(&work, &prod, &preview).unwrap();
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
        let after = view(&work, &prod, &preview).unwrap();
        assert_eq!(
            after.unsettled,
            0,
            "{:#?}",
            after
                .items
                .iter()
                .filter(|i| matches!(i.state, State::Undecided | State::NotApplied))
                .map(|i| &i.candidate.title)
                .collect::<Vec<_>>()
        );
        assert!(after.items.iter().any(|i| i.state == State::Carried));
        let left: Vec<&str> = after
            .items
            .iter()
            .filter(|i| i.state == State::Left)
            .map(|i| i.candidate.title.as_str())
            .collect();
        assert_eq!(left, ["MariaDB setting: [mysqld] query_cache_size = 16M"]);
        assert!(unsettled(&work, &prod, &preview)
            .unwrap()
            .iter()
            .all(|c| c.title.contains("query_cache_size")));
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Qualification against a real install (read only), which fixtures
    /// can't stand in for: every Apache config file it has must be readable
    /// by construct, or its settings would all be "can't be compared".
    /// Compared with itself, an install drops nothing.
    #[test]
    #[ignore = "needs XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT (a real install, read only)"]
    fn a_real_installs_apache_files_are_read_by_construct() {
        let real = PathBuf::from(
            std::env::var_os("XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT")
                .expect("set XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT to a real XAMPP folder"),
        );
        let normalize = |t: &str| crate::config_diff::normalize_roots(t, &real);
        let mut failed = Vec::new();
        let mut read = 0;
        for entry in walkdir::WalkDir::new(real.join("apache").join("conf")) {
            let entry = entry.unwrap();
            let is_conf = entry
                .path()
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("conf"));
            if !entry.file_type().is_file() || !is_conf {
                continue;
            }
            let text = std::fs::read_to_string(entry.path()).unwrap();
            read += 1;
            if let Err(why) = parse_apache(&text, &normalize) {
                failed.push(format!("{}: {why}", entry.path().display()));
            }
        }
        assert!(read > 5, "only {read} config file(s) found");
        assert!(failed.is_empty(), "{}", failed.join("\n"));
        let unsettled: Vec<String> = plan(&real, &real)
            .unwrap()
            .into_iter()
            .map(|c| c.title)
            .collect();
        assert!(unsettled.is_empty(), "{unsettled:#?}");
    }

    /// Seen on a real install: an earlier upgrade left the test stack's
    /// `ServerName localhost:8080` in production's httpd.conf. Carrying it
    /// would make the promote check refuse the new install.
    #[test]
    fn the_test_stacks_own_address_is_never_offered_for_carrying() {
        let (base, prod, preview) = fixture(false);
        write(&prod, "apache/conf/httpd.conf", "Listen 80\nServerName localhost:8080\nLoadModule rewrite_module modules/mod_rewrite.so\n", false);
        write(&preview, "apache/conf/httpd.conf", "Listen 80\nServerName localhost:80\nLoadModule rewrite_module modules/mod_rewrite.so\n", false);
        let plan = plan(&prod, &preview).unwrap();
        let c = by_title(&plan, "ServerName localhost:8080");
        assert!(!c.carryable);
        assert!(
            c.why_not.as_deref().unwrap().contains("test stack"),
            "{:?}",
            c.why_not
        );
        assert!(is_test_stack_value("Listen   127.0.0.1:8080"));
        assert!(!is_test_stack_value("ServerName localhost:80"));
        assert!(!is_test_stack_value("Listen 8080"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_carried_file_or_folder_that_changes_afterwards_in_production_is_noticed() {
        let (base, prod, preview) = fixture(false);
        let work = base.join("work");
        let plan = plan(&prod, &preview).unwrap();
        save_decisions(&work, &carry_all(&plan)).unwrap();
        let report = assemble(&work, &prod, &preview).unwrap();
        assert!(report.carried.contains(&"content|php7/".to_string()));
        assert!(report
            .carried
            .contains(&"content|tenon-bulk.zip".to_string()));
        assert!(stale_carried_content(&work, &prod, &preview).is_empty());

        std::fs::write(prod.join("php7/php.exe"), "patched old php").unwrap();
        std::fs::write(prod.join("tenon-bulk.zip"), "new zip bytes").unwrap();
        let stale = stale_carried_content(&work, &prod, &preview);
        assert_eq!(
            stale,
            [
                "php7/ (changed since it was carried)",
                "tenon-bulk.zip (changed since it was carried)"
            ]
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    /// A preview built by a version before decisions existed has no list:
    /// the screens get "rebuild" rather than an error, and applying (which
    /// rebuilds) isn't refused for the missing list.
    #[test]
    fn a_preview_from_an_older_version_asks_for_a_rebuild_instead_of_failing() {
        let base = temp("older");
        let (work, prod) = (base.join("work"), base.join("prod"));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&prod).unwrap();
        crate::cutover_wizard::start_session(
            work.clone(),
            prod,
            "9.9.9".into(),
            base.join("old"),
            false,
        )
        .unwrap();
        let preview = work
            .join("cutover-wizard")
            .join("promotion-preview")
            .join("9.9.9");
        std::fs::create_dir_all(&preview).unwrap();

        // A staged tree from before completion markers: it can't be rebuilt
        // from, so the answer is "start over", not a rebuild that is refused.
        let shown = current_view(&work).unwrap();
        assert!(shown.needs_restart && !shown.needs_rebuild && shown.items.is_empty());

        // A finished stage: rebuild is offered.
        let stage = work.join("staged").join("xampp-9.9.9");
        std::fs::create_dir_all(stage.join("xampp").join("php")).unwrap();
        std::fs::write(stage.join("xampp").join("php").join("php.exe"), "php").unwrap();
        std::fs::write(
            stage.join(crate::stage::STAGE_MARKER),
            r#"{"version":"9.9.9","archive_sha256":"00","entries":1,"completed_at":"2026-11-13T00:00:00Z"}"#,
        )
        .unwrap();
        let shown = current_view(&work).unwrap();
        assert!(shown.needs_rebuild && !shown.needs_restart && shown.items.is_empty());
        assert_eq!(shown.unsettled, 0);

        // The rebuild itself needs a staged tree this test doesn't have; what
        // matters is that the missing list isn't what stops it.
        let err = apply_choices(&work, BTreeMap::new())
            .unwrap_err()
            .to_string();
        assert!(!err.contains("nothing to decide"), "{err}");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn choices_cannot_change_once_the_new_install_is_swapped_in() {
        let base = temp("spent");
        let (work, prod) = (base.join("work"), base.join("prod"));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&prod).unwrap();
        let mut session = crate::cutover_wizard::start_session(
            work.clone(),
            prod,
            "9.9.9".into(),
            base.join("old"),
            false,
        )
        .unwrap();
        session.promote_live_completed = true;
        crate::cutover_wizard::save_session(&mut session).unwrap();
        let refused = apply_choices(&work, BTreeMap::new())
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("swapped in") && refused.contains("can't change"),
            "{refused}"
        );
        assert!(!decisions_path(&work).exists(), "nothing was saved");
        std::fs::remove_dir_all(base).unwrap();
    }
}
