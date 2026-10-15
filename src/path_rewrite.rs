//! Boundary-aware rewriting of known/likely XAMPP install roots in config text.
//!
//! Used by `config_pack` (staged vendor defaults -> user-chosen target root)
//! and `isolate` (production root -> isolated test-stack root). A naive
//! substring replace of a bare root like `/xampp/` can corrupt an unrelated
//! path that merely contains that text (e.g. a vhost pointing at a folder
//! literally named `xampp`), so every candidate is matched only when it is
//! acting as a real path root: followed by a separator, quote, whitespace,
//! or end of string. (The `regex` crate has no look-around support, so this
//! boundary check is done manually rather than via a lookahead.)

use std::path::Path;

use crate::discover::COMMON_ROOTS;

fn is_boundary_byte(b: u8) -> bool {
    matches!(b, b'/' | b'\\' | b'"' | b'\'' | b' ' | b'\t' | b'\r' | b'\n')
}

/// Case-insensitive replace of `from` with `to` in `text`, only where `from`
/// is followed by a path separator, quote, whitespace, or end of string.
/// Returns the rewritten text and the number of substitutions made.
fn replace_boundary_aware(text: &str, from: &str, to: &str) -> (String, usize) {
    if from.is_empty() {
        return (text.to_string(), 0);
    }
    // ASCII-only lowercasing keeps byte length/offsets identical to `text`,
    // so `start`/`end` computed against `hay_lower` stay valid indices into
    // `text` even if it contains non-ASCII bytes elsewhere (candidates are
    // always plain ASCII drive-letter paths).
    let hay_lower = text.to_ascii_lowercase();
    let needle_lower = from.to_ascii_lowercase();
    let bytes = text.as_bytes();

    let mut result = String::with_capacity(text.len());
    let mut count = 0usize;
    let mut i = 0usize;
    while i <= hay_lower.len() {
        let Some(rel) = hay_lower[i..].find(&needle_lower) else {
            break;
        };
        let start = i + rel;
        let end = start + from.len();
        let boundary_ok = match bytes.get(end) {
            None => true,
            Some(&b) => is_boundary_byte(b),
        };
        if boundary_ok {
            result.push_str(&text[i..start]);
            result.push_str(to);
            count += 1;
            i = end;
        } else {
            // Not a real path-root match (e.g. "xampp" inside a longer
            // unrelated segment) — copy one byte past the match start and
            // keep scanning for the next candidate occurrence.
            result.push_str(&text[i..=start]);
            i = start + 1;
        }
    }
    result.push_str(&text[i.min(text.len())..]);
    (result, count)
}

/// True if `root` (either slash style, ASCII case-insensitive) appears in
/// `text` as a real path root, by the same boundary rule as the rewrites.
pub fn contains_root(text: &str, root: &Path) -> bool {
    let fwd = root
        .to_string_lossy()
        .trim_end_matches(['/', '\\'])
        .replace('\\', "/");
    let bck = fwd.replace('/', "\\");
    [fwd, bck]
        .iter()
        .any(|variant| replace_boundary_aware(text, variant, "").1 > 0)
}

/// Replaces every occurrence of a known XAMPP root — the shared
/// `COMMON_ROOTS` list, plus `extra_old_root` when given (e.g. the actually
/// detected production root) — with `new_root`. Returns the rewritten text
/// and the total number of substitutions made, so callers can warn when a
/// file they expected to contain a path rewrote zero times.
pub fn rewrite_known_roots(
    text: &str,
    extra_old_root: Option<&Path>,
    new_root: &str,
) -> (String, usize) {
    let new_fwd = new_root.trim_end_matches(['/', '\\']).replace('\\', "/");
    let new_bck = new_fwd.replace('/', "\\");

    let mut candidates: Vec<String> = COMMON_ROOTS.iter().map(|s| s.to_string()).collect();
    if let Some(p) = extra_old_root {
        let s = p.to_string_lossy().to_string();
        if !s.is_empty() {
            candidates.push(s);
        }
    }

    let mut out = text.to_string();
    let mut total = 0usize;
    for cand in candidates {
        let cand_fwd = cand.replace('\\', "/");
        let cand_bck = cand_fwd.replace('/', "\\");
        for (variant, replacement) in [
            (cand_fwd.as_str(), new_fwd.as_str()),
            (cand_bck.as_str(), new_bck.as_str()),
        ] {
            if variant.is_empty() || variant.eq_ignore_ascii_case(replacement) {
                continue;
            }
            let (replaced, count) = replace_boundary_aware(&out, variant, replacement);
            if count > 0 {
                out = replaced;
                total += count;
            }
        }
    }
    (out, total)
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
}
