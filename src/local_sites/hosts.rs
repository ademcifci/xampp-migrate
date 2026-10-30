//! Windows' hosts file: one block this app owns, between two marker lines.
//! Nothing outside the block is changed.

use std::path::PathBuf;

pub const BEGIN: &str = "# xampp-migrate local domains (begin): managed by XAMPP Migrate";
pub const END: &str = "# xampp-migrate local domains (end)";

/// `%SystemRoot%\System32\drivers\etc\hosts`.
pub fn system_path() -> PathBuf {
    PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
        .join("System32")
        .join("drivers")
        .join("etc")
        .join("hosts")
}

/// `text` with the block replaced by one for `domains` (or removed when
/// there are none). Keeps the file's line endings.
pub fn with_domains(text: &str, domains: &[String]) -> String {
    let eol = if text.contains("\r\n") || text.is_empty() { "\r\n" } else { "\n" };
    let mut out = String::new();
    let mut inside = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']).trim();
        if trimmed == BEGIN {
            inside = true;
            continue;
        }
        if inside {
            if trimmed == END {
                inside = false;
            }
            continue;
        }
        out.push_str(line);
    }
    if domains.is_empty() {
        return out;
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str(eol);
    }
    out.push_str(BEGIN);
    out.push_str(eol);
    for d in domains {
        out.push_str(&format!("127.0.0.1\t{d}{eol}::1\t{d}{eol}"));
    }
    out.push_str(END);
    out.push_str(eol);
    out
}

/// A line outside this app's block that already maps `domain`, if any.
pub fn existing_entry(text: &str, domain: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines() {
        let t = line.trim();
        if t == BEGIN {
            inside = true;
        } else if t == END {
            inside = false;
        } else if !inside && !t.starts_with('#') {
            let mut words = t.split_whitespace();
            let _address = words.next();
            if words.any(|w| w.eq_ignore_ascii_case(domain)) {
                return Some(t.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOSTS: &str = "# Copyright (c) Microsoft\r\n#\r\n127.0.0.1 my.box\r\n";

    #[test]
    fn adds_replaces_and_removes_only_its_block() {
        let one = with_domains(HOSTS, &["a.test".to_string()]);
        assert_eq!(
            one,
            format!("{HOSTS}{BEGIN}\r\n127.0.0.1\ta.test\r\n::1\ta.test\r\n{END}\r\n")
        );
        let two = with_domains(&one, &["a.test".to_string(), "b.test".to_string()]);
        assert_eq!(two.matches(BEGIN).count(), 1);
        assert!(two.contains("::1\tb.test\r\n"));
        assert_eq!(with_domains(&two, &[]), HOSTS, "back byte for byte");
        let no_newline = "127.0.0.1 x";
        assert_eq!(with_domains(&with_domains(no_newline, &["a.test".into()]), &[]), "127.0.0.1 x\n");
    }

    #[test]
    fn finds_other_entries_for_a_name() {
        let text = with_domains(HOSTS, &["a.test".to_string()]);
        assert_eq!(existing_entry(&text, "MY.box").as_deref(), Some("127.0.0.1 my.box"));
        assert_eq!(existing_entry(&text, "a.test"), None, "its own block doesn't count");
        assert_eq!(existing_entry("# 127.0.0.1 c.test\n", "c.test"), None);
    }
}
