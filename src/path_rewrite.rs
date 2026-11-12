//! Boundary-aware rewriting of known/likely XAMPP install roots in config text.
//!
//! Used by `config_pack` (staged vendor defaults -> user-chosen target root),
//! `isolate` (production root -> isolated test-stack root) and
//! `production_config` (staged root -> production root). A naive substring
//! replace of a bare root like `/xampp/` can corrupt an unrelated path that
//! merely contains that text (e.g. a vhost pointing at a folder literally
//! named `xampp`), so a candidate only matches where it is acting as a real
//! path root: it starts a path and is followed by a separator, quote,
//! whitespace, list/tag delimiter or end of string. (The `regex` crate has no
//! look-around support, so the boundary checks are done by hand.)
//!
//! Rewriting is a single left-to-right pass that tries the longest candidate
//! first. Text it has written is never scanned again, so a new root that sits
//! under another candidate (work folder `D:\xampp\work` with production at
//! `C:\xampp`) can't be rewritten a second time, and a longer root wins over a
//! shorter one it contains.
//!
//! XAMPP's vendor configs also use drive-relative paths (`\xampp\php\ext`).
//! Windows resolves those on the current drive, so in a staged copy on the
//! production drive they would name production itself. They are rewritten
//! to the new root like the drive-qualified forms.

use std::path::Path;

use crate::discover::COMMON_ROOTS;

/// Replaces XAMPP's stock forward-slash, drive-relative root (`"/xampp/htdocs"`)
/// with `new_root` where it starts a quoted or assigned value. Windows (and
/// Apache) resolve that form on the current drive, so in a staged copy it
/// names whatever `\xampp` is on that drive, usually production. Only quoted
/// or `=`-assigned values are touched: `/xampp` is also how URL paths are
/// written (`Alias /xampp`, `<Location /xampp>`), and those must stay.
pub fn rewrite_stock_drive_relative_root(text: &str, new_root: &str) -> String {
    let re = stock_root_regex();
    let new_root = new_root.trim_end_matches(['/', '\\']).replace('\\', "/");
    re.replace_all(text, |c: &regex::Captures| {
        format!("{}{}{}", &c[1], new_root, &c[2])
    })
    .into_owned()
}

fn stock_root_regex() -> &'static regex::Regex {
    static STOCK_ROOT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    STOCK_ROOT.get_or_init(|| {
        regex::Regex::new(r#"(["'=][ \t]*)/xampp(["'/\s]|$)"#).expect("valid regex")
    })
}

/// Unresolved stock forward-slash roots (`"/xampp/htdocs"`) that
/// [`rewrite_stock_drive_relative_root`] would rewrite, as the quoted
/// filesystem value they appear in. URL uses (`Alias /xampp`) don't match.
pub fn stock_drive_relative_root_references(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in text.lines() {
        for m in stock_root_regex().find_iter(line) {
            let tail: String = line[m.start()..]
                .chars()
                .skip(1)
                .take_while(|c| !matches!(c, '"' | '\'') && !c.is_whitespace())
                .collect();
            let shown = tail.trim().to_string();
            if !found.iter().any(|f| f.eq_ignore_ascii_case(&shown)) {
                found.push(shown);
            }
        }
    }
    found
}

fn is_right_boundary(b: u8) -> bool {
    matches!(
        b,
        b'/' | b'\\'
            | b'"'
            | b'\''
            | b' '
            | b'\t'
            | b'\r'
            | b'\n'
            | b';'
            | b'>'
            | b','
            | b')'
            | b'|'
    )
}

/// What may come right before a drive-relative path (`\xampp`): never a
/// drive colon (`C:\xampp` is another drive's root) or a path character
/// (`...\staged\x\xampp` is inside another path).
fn starts_drive_relative_path(before: Option<u8>) -> bool {
    match before {
        None => true,
        Some(b) => matches!(
            b,
            b'"' | b'\''
                | b' '
                | b'\t'
                | b'\r'
                | b'\n'
                | b'='
                | b';'
                | b','
                | b'('
                | b'<'
                | b'>'
                | b'|'
        ),
    }
}

/// A drive letter must not be the tail of a longer word (`XC:\xampp`).
fn starts_qualified_path(before: Option<u8>) -> bool {
    !before.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
}

struct Form {
    /// ASCII-lowercased text to find.
    needle: String,
    drive_relative: bool,
    replacement: String,
    /// The candidate is the new root itself: matched (so a shorter
    /// candidate can't match inside it) but neither changed nor counted.
    is_new_root: bool,
}

/// `new_root` is `None` when only searching.
fn forms(candidates: &[String], new_root: Option<&str>) -> Vec<Form> {
    let new_fwd = new_root
        .unwrap_or_default()
        .trim_end_matches(['/', '\\'])
        .replace('\\', "/");
    let new_bck = new_fwd.replace('/', "\\");
    let new_key = new_fwd.to_ascii_lowercase();
    let mut out: Vec<Form> = Vec::new();
    for cand in candidates {
        let fwd = cand.trim_end_matches(['/', '\\']).replace('\\', "/");
        if fwd.is_empty() {
            continue;
        }
        let is_new_root = new_root.is_some() && fwd.eq_ignore_ascii_case(&new_fwd);
        let bck = fwd.replace('/', "\\");
        let mut push = |needle: String, drive_relative: bool, replacement: &str| {
            let needle = needle.to_ascii_lowercase();
            if needle.len() > 1 && !out.iter().any(|f| f.needle == needle) {
                // A drive-relative form of the new root is still a reference
                // to fix: it doesn't say which drive.
                let is_new_root = is_new_root && !drive_relative;
                out.push(Form {
                    needle,
                    drive_relative,
                    replacement: replacement.to_string(),
                    is_new_root,
                });
            }
        };
        push(fwd.clone(), false, &new_fwd);
        push(bck.clone(), false, &new_bck);
        let drive_qualified =
            fwd.len() > 2 && fwd.as_bytes()[1] == b':' && fwd.as_bytes()[0].is_ascii_alphabetic();
        // Backslash only: `/xampp` is also how Apache writes URL paths
        // (`Alias /xampp`, `<Location /xampp>`), which must not become
        // folders. XAMPP's drive-relative config paths use backslashes.
        if drive_qualified {
            push(bck[2..].to_string(), true, &new_bck);
        }
    }
    // The new root must block shorter matches inside it even when it isn't
    // a candidate itself (a staged root under `D:\xampp`).
    if new_root.is_some() && !new_key.is_empty() && !out.iter().any(|f| f.needle == new_key) {
        for (needle, replacement) in [
            (new_key.clone(), new_fwd.clone()),
            (new_bck.to_ascii_lowercase(), new_bck.clone()),
        ] {
            out.push(Form {
                needle,
                drive_relative: false,
                replacement,
                is_new_root: true,
            });
        }
    }
    out.sort_by_key(|f| std::cmp::Reverse(f.needle.len()));
    out
}

/// One pass over `text`; `on_match` decides each match's output.
fn scan(
    text: &str,
    forms: &[Form],
    mut on_match: impl FnMut(&Form, &str) -> Option<String>,
) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    'scan: while i < text.len() {
        let before = i.checked_sub(1).map(|p| bytes[p]);
        for form in forms {
            if !lower[i..].starts_with(&form.needle) {
                continue;
            }
            let end = i + form.needle.len();
            let right_ok = bytes.get(end).is_none_or(|&b| is_right_boundary(b));
            let left_ok = if form.drive_relative {
                starts_drive_relative_path(before)
            } else {
                starts_qualified_path(before)
            };
            if right_ok && left_ok {
                match on_match(form, &text[i..end]) {
                    Some(replacement) => out.push_str(&replacement),
                    None => out.push_str(&text[i..end]),
                }
                i = end;
                continue 'scan;
            }
        }
        let ch = text[i..].chars().next().expect("in bounds");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn candidates(extra_old_root: Option<&Path>) -> Vec<String> {
    let mut candidates: Vec<String> = COMMON_ROOTS.iter().map(|s| s.to_string()).collect();
    if let Some(p) = extra_old_root {
        let s = p.to_string_lossy().to_string();
        if !s.is_empty() {
            candidates.push(s);
        }
    }
    candidates
}

/// True if `root` (either slash style, ASCII case-insensitive) appears in
/// `text` as a real path root, by the same boundary rules as the rewrites.
/// Drive-relative forms don't count: they don't say which drive.
pub fn contains_root(text: &str, root: &Path) -> bool {
    let root = root.to_string_lossy().to_string();
    if root.trim_end_matches(['/', '\\']).is_empty() {
        return false;
    }
    let forms: Vec<Form> = forms(std::slice::from_ref(&root), None)
        .into_iter()
        .filter(|f| !f.drive_relative && !f.is_new_root)
        .collect();
    let mut found = false;
    scan(text, &forms, |_, _| {
        found = true;
        None
    });
    found
}

/// Replaces every occurrence of a known XAMPP root — the shared
/// `COMMON_ROOTS` list, plus `extra_old_root` when given (e.g. the actually
/// detected production root), in drive-qualified or drive-relative form —
/// with `new_root`. Returns the rewritten text and the total number of
/// substitutions made, so callers can warn when a file they expected to
/// contain a path rewrote zero times.
pub fn rewrite_known_roots(
    text: &str,
    extra_old_root: Option<&Path>,
    new_root: &str,
) -> (String, usize) {
    let forms = forms(&candidates(extra_old_root), Some(new_root));
    let mut total = 0usize;
    let out = scan(text, &forms, |form, _| {
        if form.is_new_root {
            return None;
        }
        total += 1;
        Some(form.replacement.clone())
    });
    (out, total)
}

/// References that a [`rewrite_known_roots`] to `new_root` would still have
/// changed: any known root (or `extra_old_root`) other than `new_root`, in
/// either slash style, drive-qualified or drive-relative. Empty means the
/// text points only at `new_root`.
pub fn foreign_root_references(
    text: &str,
    extra_old_root: Option<&Path>,
    new_root: &str,
) -> Vec<String> {
    let forms = forms(&candidates(extra_old_root), Some(new_root));
    let mut found: Vec<String> = Vec::new();
    scan(text, &forms, |form, matched| {
        if !form.is_new_root && !found.iter().any(|f| f.eq_ignore_ascii_case(matched)) {
            found.push(matched.to_string());
        }
        None
    });
    found
}

/// Drive-relative references to a known root (`\xampp\php\ext`). Windows
/// resolves them on whatever drive is current, so in a promoted or staged
/// tree they can name a different install than the one being configured.
pub fn drive_relative_root_references(text: &str) -> Vec<String> {
    let forms: Vec<Form> = forms(&candidates(None), None)
        .into_iter()
        .filter(|f| f.drive_relative)
        .collect();
    let mut found: Vec<String> = Vec::new();
    scan(text, &forms, |_, matched| {
        if !found.iter().any(|f| f.eq_ignore_ascii_case(matched)) {
            found.push(matched.to_string());
        }
        None
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_vendor_default_root() {
        let text = r#"extension_dir = "C:/xampp/php/ext""#;
        let (out, count) = rewrite_known_roots(text, None, "E:/xampp");
        assert_eq!(count, 1);
        assert_eq!(out, r#"extension_dir = "E:/xampp/php/ext""#);
    }

    #[test]
    fn rewrites_backslash_variant_case_insensitively() {
        let text = r#"basedir="c:\xampp\mysql""#;
        let (out, count) = rewrite_known_roots(text, None, "D:/xampp");
        assert_eq!(count, 1);
        assert!(out.contains(r"D:\xampp\mysql"));
    }

    #[test]
    fn does_not_corrupt_unrelated_path_containing_substring() {
        // A vhost DocumentRoot that happens to contain "/xampp/" as an
        // unrelated folder name must not be touched by rewriting the real
        // install root "C:/xampp".
        let text = r#"DocumentRoot "C:/sites/not-xampp-root/xampp/data""#;
        let (out, count) = rewrite_known_roots(text, None, "E:/xampp");
        assert_eq!(count, 0);
        assert_eq!(out, text);
    }

    #[test]
    fn rewrites_detected_production_root_not_in_common_list() {
        let old_root = Path::new(r"F:\custom-xampp-install");
        let text = r"datadir=F:/custom-xampp-install/mysql/data";
        let (out, count) = rewrite_known_roots(text, Some(old_root), "E:/xampp");
        assert_eq!(count, 1);
        assert_eq!(out, "datadir=E:/xampp/mysql/data");
    }

    #[test]
    fn program_files_install_is_recognized() {
        let text = r"basedir=C:/Program Files/xampp/mysql";
        let (out, count) = rewrite_known_roots(text, None, "D:/xampp");
        assert_eq!(count, 1);
        assert_eq!(out, "basedir=D:/xampp/mysql");
    }

    #[test]
    fn drive_relative_vendor_paths_are_rewritten_to_the_new_root() {
        // XAMPP's own php.ini; production at D:\dev\xampp.
        let text = "extension_dir=\"\\xampp\\php\\ext\"\ninclude_path=\".;\\xampp\\php\\PEAR\"\n\
                    session.save_path=\"\\xampp\\tmp\"\nbrowscap=\"\\xampp\\php\\extras\\browscap.ini\"\n";
        let (out, count) = rewrite_known_roots(text, None, "D:/dev/xampp");
        assert_eq!(count, 4, "{out}");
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
        assert!(foreign_root_references(&out, None, "D:/dev/xampp").is_empty());
        // Another drive's root, a path that merely contains \xampp and an
        // Apache URL path stay as they are.
        let other = "a=\"E:\\data\\xampp\\x\" b=\"F:\\xampp-8.2\\xampp\\php\"\nAlias /xampp \"/srv\"\n<Location /xampp>\n";
        let (kept, count) = rewrite_known_roots(other, None, "D:/dev/xampp");
        assert_eq!((kept.as_str(), count), (other, 0));
    }

    #[test]
    fn a_new_root_under_a_common_root_is_never_rewritten_twice() {
        // Production C:\xampp, work folder D:\xampp\work: staging rewrites
        // C:\xampp to the staged tree, which lives under D:\xampp.
        let staged = "D:/xampp/work/staged/xampp-8.2.12/xampp";
        let text = "ServerRoot \"C:/xampp/apache\"\nDocumentRoot \"D:/xampp/work/staged/xampp-8.2.12/xampp/htdocs\"\n";
        let (out, count) = rewrite_known_roots(text, Some(Path::new(r"C:\xampp")), staged);
        assert_eq!(count, 1, "{out}");
        assert_eq!(
            out,
            "ServerRoot \"D:/xampp/work/staged/xampp-8.2.12/xampp/apache\"\n\
             DocumentRoot \"D:/xampp/work/staged/xampp-8.2.12/xampp/htdocs\"\n"
        );
        // Promoting back: the staged root (longer) wins over D:\xampp.
        let (back, _) = rewrite_known_roots(&out, Some(Path::new(staged)), "C:/xampp");
        assert_eq!(
            back,
            "ServerRoot \"C:/xampp/apache\"\nDocumentRoot \"C:/xampp/htdocs\"\n"
        );
    }

    #[test]
    fn roots_before_list_and_tag_delimiters_are_rewritten() {
        let text = "<Directory C:/xampp>\ninclude_path=\".;C:\\xampp;C:\\xampp\\php\\PEAR\"\n";
        let (out, count) = rewrite_known_roots(text, None, "E:/xampp");
        assert_eq!(count, 3, "{out}");
        assert!(!out.to_ascii_lowercase().contains("c:"), "{out}");
    }

    #[test]
    fn foreign_references_list_what_still_points_elsewhere() {
        let text = "a=\"D:/xampp/php\" b=\"\\xampp\\tmp\" c=\"E:/work/xampp/php\"";
        let found = foreign_root_references(text, Some(Path::new(r"E:\work\xampp")), "D:/xampp");
        assert_eq!(found, [r"\xampp", "E:/work/xampp"]);
        assert!(contains_root(text, Path::new(r"D:\xampp")));
        assert!(
            !contains_root("x=\\xampp\\php", Path::new(r"D:\xampp")),
            "drive-relative doesn't name D:"
        );
    }
}
