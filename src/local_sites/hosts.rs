//! Windows' hosts file: one block this app owns, between two marker lines.
//! Nothing outside the block is changed.

use std::path::{Path, PathBuf};

use crate::error::{MigrateError, Result};

pub const BEGIN: &str = "# xampp-toolbox local domains (begin): managed by XAMPP Toolbox";
pub const END: &str = "# xampp-toolbox local domains (end)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostsEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    /// UTF-16LE without a byte order mark; written back the same way so the
    /// file's other bytes stay exactly as they were.
    Utf16LeNoBom,
}

/// `%SystemRoot%\System32\drivers\etc\hosts`.
pub fn system_path() -> PathBuf {
    PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
        .join("System32")
        .join("drivers")
        .join("etc")
        .join("hosts")
}

pub fn read_hosts(path: &Path) -> Result<(String, HostsEncoding)> {
    let bytes = std::fs::read(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            MigrateError::GateBlocked(format!("{} doesn't exist", path.display()))
        } else {
            MigrateError::GateBlocked(format!("couldn't read {}: {e}", path.display()))
        }
    })?;
    decode_hosts_bytes(&bytes)
}

/// A read-only hosts file (as "hosts protection" tools leave it) can't take
/// the change; found before anything else is written.
pub fn ensure_writable(path: &Path) -> Result<()> {
    let metadata = std::fs::metadata(path).map_err(|e| {
        MigrateError::GateBlocked(format!("couldn't check {}: {e}", path.display()))
    })?;
    if metadata.permissions().readonly() {
        return Err(MigrateError::GateBlocked(format!(
            "{} is read-only (a security or \"hosts protection\" tool may have set this). Clear its read-only \
             attribute, or pause that protection, and try again; nothing was changed",
            path.display()
        )));
    }
    Ok(())
}

pub fn write_hosts(path: &Path, text: &str, encoding: HostsEncoding) -> Result<()> {
    let bytes = encode_hosts_text(text, encoding);
    crate::safety_io::atomic_write(path, &bytes).map_err(MigrateError::from)
}

pub(crate) fn decode_hosts_bytes(bytes: &[u8]) -> Result<(String, HostsEncoding)> {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return decode_utf16(&bytes[2..], HostsEncoding::Utf16Le);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16(&bytes[2..], HostsEncoding::Utf16Be);
    }
    // Hosts text never contains NUL, but BOM-less UTF-16LE ASCII is all NULs
    // at odd offsets (and still valid UTF-8), so NULs mean UTF-16 or nothing.
    if !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok() {
        return Ok((
            String::from_utf8(bytes.to_vec()).unwrap(),
            HostsEncoding::Utf8,
        ));
    }
    // Without a BOM, almost any even-length byte string decodes as UTF-16LE
    // (an ANSI "Développement" comment does), so it's only taken as UTF-16LE
    // when it looks like it: hosts text is mostly ASCII, whose high bytes
    // (every odd offset) are zero. Anything else is refused, not guessed.
    if looks_like_utf16le(bytes) {
        if let Ok((text, _)) = decode_utf16(bytes, HostsEncoding::Utf16Le) {
            return Ok((text, HostsEncoding::Utf16LeNoBom));
        }
    }
    Err(MigrateError::GateBlocked(
        "the hosts file isn't UTF-8 or UTF-16 (it may be saved in a legacy ANSI code page); save it as UTF-8 \
         (Notepad: Save as → Encoding: UTF-8) before adding a local domain. Nothing was changed".into(),
    ))
}

fn looks_like_utf16le(bytes: &[u8]) -> bool {
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return false;
    }
    let pairs = bytes.len() / 2;
    let high_zero = bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count();
    let low_zero = bytes.iter().step_by(2).filter(|b| **b == 0).count();
    low_zero == 0 && high_zero * 10 >= pairs * 9
}

fn decode_utf16(bytes: &[u8], encoding: HostsEncoding) -> Result<(String, HostsEncoding)> {
    if !bytes.len().is_multiple_of(2) {
        return Err(MigrateError::GateBlocked(
            "the hosts file looks like UTF-16 but has an odd byte length".into(),
        ));
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| match encoding {
            HostsEncoding::Utf16Le | HostsEncoding::Utf16LeNoBom => u16::from_le_bytes(*c),
            HostsEncoding::Utf16Be => u16::from_be_bytes(*c),
            HostsEncoding::Utf8 => unreachable!(),
        })
        .collect();
    let text = String::from_utf16(&units)
        .map_err(|_| MigrateError::GateBlocked("the hosts file contains invalid UTF-16".into()))?;
    Ok((text, encoding))
}

fn encode_hosts_text(text: &str, encoding: HostsEncoding) -> Vec<u8> {
    match encoding {
        HostsEncoding::Utf8 => text.as_bytes().to_vec(),
        HostsEncoding::Utf16Le => {
            let mut out = vec![0xFF, 0xFE];
            for u in text.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            out
        }
        HostsEncoding::Utf16Be => {
            let mut out = vec![0xFE, 0xFF];
            for u in text.encode_utf16() {
                out.extend_from_slice(&u.to_be_bytes());
            }
            out
        }
        HostsEncoding::Utf16LeNoBom => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
    }
}

/// Refuses a block that isn't exactly one begin line followed by one end
/// line: with the end missing, rewriting the block would drop every line
/// after the begin marker.
fn check_markers(text: &str) -> Result<()> {
    check_named_markers(text, BEGIN, END)
}

fn check_named_markers(text: &str, begin: &str, end: &str) -> Result<()> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let begins: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| **l == begin)
        .map(|(i, _)| i)
        .collect();
    let ends: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| **l == end)
        .map(|(i, _)| i)
        .collect();
    match (begins.as_slice(), ends.as_slice()) {
        ([], []) => Ok(()),
        ([b], [e]) if b < e => Ok(()),
        _ => Err(MigrateError::GateBlocked(format!(
            "the hosts file's XAMPP Toolbox block is damaged: it needs one \"{begin}\" line followed by \
             one \"{end}\" line, and has {} and {}. Fix or remove those lines in the hosts file, then \
             try again; nothing was changed.",
            begins.len(),
            ends.len()
        ))),
    }
}

/// `text` with the block replaced by one for `domains` (or removed when
/// there are none). Keeps the file's line endings.
pub fn with_domains(text: &str, domains: &[String]) -> Result<String> {
    with_markers(text, domains, BEGIN, END)
}

fn with_markers(text: &str, domains: &[String], begin: &str, end: &str) -> Result<String> {
    check_named_markers(text, begin, end)?;
    let eol = if text.contains("\r\n") || text.is_empty() {
        "\r\n"
    } else {
        "\n"
    };
    let mut out = String::new();
    let mut inside = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']).trim();
        if trimmed == begin {
            inside = true;
            continue;
        }
        if inside {
            if trimmed == end {
                inside = false;
            }
            continue;
        }
        out.push_str(line);
    }
    if domains.is_empty() {
        return Ok(out);
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str(eol);
    }
    out.push_str(begin);
    out.push_str(eol);
    for d in domains {
        out.push_str(&format!("127.0.0.1\t{d}{eol}::1\t{d}{eol}"));
    }
    out.push_str(end);
    out.push_str(eol);
    Ok(out)
}

/// An installation owns only its own block. Legacy entries migrate only
/// when the caller's existing site state establishes ownership of the name.
pub fn with_owned_domains(
    text: &str,
    root: &Path,
    domains: &[String],
    legacy_domains: &[String],
) -> Result<String> {
    use sha2::{Digest, Sha256};
    let identity = crate::safety_io::normalized(root)?;
    let owner = hex::encode(Sha256::digest(identity.to_string_lossy().as_bytes()));
    let begin = format!("# xampp-toolbox local domains owner {owner} (begin)");
    let end = format!("# xampp-toolbox local domains owner {owner} (end)");
    let restored = with_markers(text, &[], &begin, &end)?;
    check_markers(&restored)?;
    let mut legacy = Vec::<String>::new();
    let mut inside = false;
    for line in restored.lines() {
        if line.trim() == BEGIN {
            inside = true;
            continue;
        }
        if line.trim() == END {
            inside = false;
            continue;
        }
        if inside {
            for name in line
                .split('#')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .skip(1)
            {
                if !legacy_domains.iter().any(|d| d.eq_ignore_ascii_case(name))
                    && !legacy.iter().any(|d| d.eq_ignore_ascii_case(name))
                {
                    legacy.push(name.to_owned());
                }
            }
        }
    }
    let restored = with_domains(&restored, &legacy)?;
    // Check every other owner's mappings, including unmigrated legacy ones.
    for domain in domains {
        if restored.lines().any(|line| {
            line.split('#')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .skip(1)
                .any(|name| name.eq_ignore_ascii_case(domain))
        }) {
            return Err(MigrateError::GateBlocked(format!(
                "{domain} is already mapped by another hosts-file owner; nothing was changed"
            )));
        }
    }
    with_markers(&restored, domains, &begin, &end)
}

/// Recovery may happen after another installation changed its own block.
/// Restore only this installation's mappings, never the whole old hosts file.
pub(crate) fn restore_owned_domains(
    current: &str,
    before: &str,
    root: &Path,
    legacy: &[String],
) -> Result<String> {
    use sha2::{Digest, Sha256};
    let identity = crate::safety_io::normalized(root)?;
    let owner = hex::encode(Sha256::digest(identity.to_string_lossy().as_bytes()));
    let begin = format!("# xampp-toolbox local domains owner {owner} (begin)");
    let end = format!("# xampp-toolbox local domains owner {owner} (end)");
    let mut owned = false;
    let mut old_legacy = false;
    let mut domains = Vec::<String>::new();
    for line in before.lines() {
        if line.trim() == begin {
            owned = true;
            continue;
        }
        if line.trim() == end {
            owned = false;
            continue;
        }
        if line.trim() == BEGIN {
            old_legacy = true;
            continue;
        }
        if line.trim() == END {
            old_legacy = false;
            continue;
        }
        for name in line
            .split('#')
            .next()
            .unwrap_or("")
            .split_whitespace()
            .skip(1)
        {
            if (owned || (old_legacy && legacy.iter().any(|d| d.eq_ignore_ascii_case(name))))
                && !domains.iter().any(|d| d.eq_ignore_ascii_case(name))
            {
                domains.push(name.to_owned());
            }
        }
    }
    with_owned_domains(current, root, &domains, legacy)
}

#[cfg(test)]
mod ownership_tests {
    use super::*;

    #[test]
    fn owners_add_remove_conflict_and_recover_without_erasing_each_other() {
        let a = std::env::temp_dir().join("hosts-owner-a");
        let b = std::env::temp_dir().join("hosts-owner-b");
        let original = "127.0.0.1 localhost\r\n";
        let first = with_owned_domains(original, &a, &["a.test".into()], &[]).unwrap();
        let both = with_owned_domains(&first, &b, &["b.test".into()], &[]).unwrap();
        assert!(both.contains("a.test") && both.contains("b.test"));
        assert!(with_owned_domains(&both, &a, &["b.test".into()], &[]).is_err());
        let removed = with_owned_domains(&both, &a, &[], &[]).unwrap();
        assert!(!removed.contains("a.test") && removed.contains("b.test"));
        let recovered = restore_owned_domains(&removed, &first, &a, &[]).unwrap();
        assert!(recovered.contains("a.test") && recovered.contains("b.test"));
        assert!(recovered.contains("127.0.0.1 localhost"));
    }

    #[test]
    fn migration_claims_only_names_in_the_owners_saved_state() {
        let a = std::env::temp_dir().join("hosts-legacy-owner-a");
        let b = std::env::temp_dir().join("hosts-legacy-owner-b");
        let legacy = with_domains("", &["a.test".into(), "b.test".into()]).unwrap();
        let migrated =
            with_owned_domains(&legacy, &a, &["a.test".into()], &["a.test".into()]).unwrap();
        assert!(migrated.contains("a.test") && migrated.contains("b.test"));
        assert!(with_owned_domains(&migrated, &b, &["a.test".into()], &[]).is_err());
        let removed = with_owned_domains(&migrated, &a, &[], &[]).unwrap();
        assert!(!removed.contains("a.test") && removed.contains("b.test"));
        let broken = migrated.replace(" (end)", " (missing)");
        assert!(with_owned_domains(&broken, &a, &[], &[]).is_err());
    }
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
        } else if !inside {
            // Windows ignores everything after `#`, a note included.
            let mut words = t.split('#').next().unwrap_or("").split_whitespace();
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
        let one = with_domains(HOSTS, &["a.test".to_string()]).unwrap();
        assert_eq!(
            one,
            format!("{HOSTS}{BEGIN}\r\n127.0.0.1\ta.test\r\n::1\ta.test\r\n{END}\r\n")
        );
        let two = with_domains(&one, &["a.test".to_string(), "b.test".to_string()]).unwrap();
        assert_eq!(two.matches(BEGIN).count(), 1);
        assert!(two.contains("::1\tb.test\r\n"));
        assert_eq!(
            with_domains(&two, &[]).unwrap(),
            HOSTS,
            "back byte for byte"
        );
        let no_newline = "127.0.0.1 x";
        assert_eq!(
            with_domains(&with_domains(no_newline, &["a.test".into()]).unwrap(), &[]).unwrap(),
            "127.0.0.1 x\n"
        );
    }

    #[test]
    fn a_damaged_block_is_refused_instead_of_eating_the_file() {
        let no_end = format!("{BEGIN}\r\n127.0.0.1\ta.test\r\n127.0.0.1 keep.me\r\n");
        assert!(with_domains(&no_end, &["b.test".into()]).is_err());
        assert!(with_domains(&no_end, &[]).is_err());
        let two = format!("{BEGIN}\r\n{END}\r\n{BEGIN}\r\n{END}\r\n");
        assert!(with_domains(&two, &[]).is_err());
        let reversed = format!("{END}\r\n{BEGIN}\r\n");
        assert!(with_domains(&reversed, &[]).is_err());
        let no_begin = format!("{HOSTS}{END}\r\n");
        assert!(with_domains(&no_begin, &[]).is_err());
    }

    #[test]
    fn finds_other_entries_for_a_name() {
        let text = with_domains(HOSTS, &["a.test".to_string()]).unwrap();
        assert_eq!(
            existing_entry(&text, "MY.box").as_deref(),
            Some("127.0.0.1 my.box")
        );
        assert_eq!(
            existing_entry(&text, "a.test"),
            None,
            "its own block doesn't count"
        );
        assert_eq!(existing_entry("# 127.0.0.1 c.test\n", "c.test"), None);
        // Audit 2026-11-07 (HTTPS7-7): a note after a mapping isn't one.
        assert_eq!(
            existing_entry("127.0.0.1 localhost # shop.test\n", "shop.test"),
            None
        );
        assert_eq!(
            existing_entry("127.0.0.1 localhost #shop.test\n", "shop.test"),
            None
        );
        assert_eq!(
            existing_entry("127.0.0.1 shop.test # my shop\n", "shop.test").as_deref(),
            Some("127.0.0.1 shop.test # my shop")
        );
    }

    #[test]
    fn utf8_round_trip() {
        let dir =
            std::env::temp_dir().join(format!("xampp-hosts-utf8-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hosts");
        std::fs::write(&path, HOSTS).unwrap();
        let (text, enc) = read_hosts(&path).unwrap();
        assert_eq!(enc, HostsEncoding::Utf8);
        write_hosts(
            &path,
            &with_domains(&text, &["z.test".into()]).unwrap(),
            enc,
        )
        .unwrap();
        let (again, enc2) = read_hosts(&path).unwrap();
        assert_eq!(enc2, HostsEncoding::Utf8);
        assert!(again.contains("z.test"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn utf16le_round_trip() {
        let dir =
            std::env::temp_dir().join(format!("xampp-hosts-utf16-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hosts");
        write_hosts(&path, HOSTS, HostsEncoding::Utf16Le).unwrap();
        let (text, enc) = read_hosts(&path).unwrap();
        assert_eq!(enc, HostsEncoding::Utf16Le);
        write_hosts(
            &path,
            &with_domains(&text, &["u.test".into()]).unwrap(),
            enc,
        )
        .unwrap();
        let (again, _) = read_hosts(&path).unwrap();
        assert!(again.contains("u.test"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_read_only_hosts_file_is_refused_up_front() {
        let dir =
            std::env::temp_dir().join(format!("xampp-hosts-ro-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hosts");
        std::fs::write(&path, HOSTS).unwrap();
        ensure_writable(&path).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions.clone()).unwrap();
        assert!(ensure_writable(&path)
            .unwrap_err()
            .to_string()
            .contains("read-only"));
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&path, permissions).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_bytes_are_refused() {
        assert!(decode_hosts_bytes(&[0xFF, 0x00, 0x01]).is_err());
    }

    #[test]
    fn an_even_length_ansi_hosts_file_is_refused_not_read_as_utf16() {
        // CP1252 "é", even length: decodes as UTF-16LE without error.
        let ansi = b"# D\xe9veloppement local\r\n127.0.0.1 my.box2\r\n";
        assert!(ansi.len().is_multiple_of(2));
        let refused = decode_hosts_bytes(ansi).unwrap_err().to_string();
        assert!(refused.contains("save it as UTF-8"), "{refused}");
    }

    #[test]
    fn a_utf16le_file_without_a_bom_keeps_its_exact_bytes() {
        let original: Vec<u8> = HOSTS.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let (text, encoding) = decode_hosts_bytes(&original).unwrap();
        assert_eq!(
            (text.as_str(), encoding),
            (HOSTS, HostsEncoding::Utf16LeNoBom)
        );
        assert_eq!(encode_hosts_text(&text, encoding), original, "no BOM added");
        let added = with_domains(&text, &["u.test".into()]).unwrap();
        let (back, _) = decode_hosts_bytes(&encode_hosts_text(&added, encoding)).unwrap();
        assert_eq!(back, added);
    }
}
