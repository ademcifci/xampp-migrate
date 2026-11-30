//! Shared INI editing helpers.
use crate::carry_forward::{eol_of, ini_key, join_lines, same_value};
use crate::php_update::extensions::extension_key;

/// `key = value` merged into `text`'s `[section]`.
pub(crate) fn set_ini_value(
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

/// Uncomments the matching `;extension=` lines. Every other line, and each
/// line's own ending (CRLF or LF), stays byte for byte as it was.
pub(crate) fn uncomment_extension(content: &mut String, ini_value: &str) -> bool {
    let needle = ini_value.trim();
    let mut out = String::with_capacity(content.len());
    let mut changed = false;
    for raw in content.split_inclusive('\n') {
        let (line, eol) = match raw.strip_suffix("\r\n") {
            Some(line) => (line, "\r\n"),
            None => match raw.strip_suffix('\n') {
                Some(line) => (line, "\n"),
                None => (raw, ""),
            },
        };
        let trimmed = line.trim_start();
        let matched = trimmed.starts_with(';') && {
            let rest = trimmed.trim_start_matches(';').trim_start();
            rest.split_once('=').is_some_and(|(key, value)| {
                let key = key.trim().to_ascii_lowercase();
                let value = value.trim().trim_matches('"').trim();
                (key == "extension" || key == "zend_extension")
                    && (value == needle || extension_key(value) == extension_key(needle))
            })
        };
        if matched {
            out.push_str(trimmed.trim_start_matches(';').trim_start());
            out.push_str(eol);
            changed = true;
        } else {
            out.push_str(raw);
        }
    }
    if changed {
        *content = out;
    }
    changed
}

pub(crate) fn append_extension(content: &mut String, ini_value: &str) -> bool {
    let key = if ini_value.contains('\\') || ini_value.contains('/') {
        "zend_extension"
    } else {
        "extension"
    };
    let line = if key == "zend_extension" && (ini_value.contains('\\') || ini_value.contains('/')) {
        format!("{key}=\"{ini_value}\"")
    } else {
        format!("{key}={ini_value}")
    };
    let eol = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    if !content.ends_with('\n') && !content.is_empty() {
        content.push_str(eol);
    }
    if !content.is_empty() && !content.ends_with("\n\n") && !content.ends_with("\r\n\r\n") {
        content.push_str(eol);
    }
    content.push_str("; enabled by XAMPP Toolbox extension review");
    content.push_str(eol);
    content.push_str(&line);
    content.push_str(eol);
    true
}

use crate::error::{MigrateError, Result};

fn invalid(message: &str) -> MigrateError {
    MigrateError::GateBlocked(message.into())
}

/// Find active and commented assignments, retaining their section and line offsets.
type IniEntry = (usize, usize, String, String, String, bool);

fn entries(text: &str) -> Result<Vec<IniEntry>> {
    let mut result = Vec::new();
    let mut section = String::new();
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.starts_with('[') {
            if !trimmed.ends_with(']') || trimmed[1..trimmed.len() - 1].contains(['[', ']']) {
                return Err(invalid("php.ini has an unsupported section header"));
            }
            section = trimmed[1..trimmed.len() - 1].trim().to_ascii_lowercase();
        } else {
            let (commented, body) = match trimmed.strip_prefix(';') {
                Some(v) => (true, v.trim_start()),
                None => (false, trimmed),
            };
            if let Some((key, value)) = body.split_once('=') {
                let key = key.trim();
                if !key.is_empty()
                    && key
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'.')
                {
                    result.push((
                        offset,
                        offset + line.len(),
                        section.clone(),
                        key.to_ascii_lowercase(),
                        value.trim().to_string(),
                        commented,
                    ));
                }
            }
        }
        offset += raw.len();
    }
    Ok(result)
}

pub(crate) fn value(text: &str, key: &str) -> Result<Option<String>> {
    let matching: Vec<_> = entries(text)?
        .into_iter()
        .filter(|e| !e.5 && e.3.eq_ignore_ascii_case(key))
        .collect();
    if matching
        .iter()
        .any(|e| e.2.starts_with("path=") || e.2.starts_with("host="))
    {
        return Err(invalid(
            "php.ini has a conditional section for this setting",
        ));
    }
    let found = matching.into_iter().last();
    match found {
        Some(e) if e.4.contains("${") => Err(invalid(
            "php.ini uses interpolation in a setting being edited",
        )),
        Some(e) => Ok(Some(
            e.4.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .to_string(),
        )),
        None => Ok(None),
    }
}

pub(crate) fn put(text: &mut String, key: &str, section: &str, new_value: &str) -> Result<()> {
    let all = entries(text)?;
    let active = all.iter().rfind(|e| !e.5 && e.3 == key);
    if active.is_some_and(|e| e.2.starts_with("path=") || e.2.starts_with("host=")) {
        return Err(invalid(
            "php.ini has a conditional section for this setting",
        ));
    }
    if active.is_some_and(|e| e.4.contains("${")) {
        return Err(invalid(
            "php.ini uses interpolation in a setting being edited",
        ));
    }
    if value(text, key)?.as_deref() == Some(new_value) {
        return Ok(());
    }
    let target = active.or_else(|| all.iter().rfind(|e| e.5 && e.3 == key && e.2 == section));
    let replacement = format!("{key}={new_value}");
    if let Some((start, end, _, _, _, commented)) = target {
        let original = &text[*start..*end];
        let eq = original
            .find('=')
            .ok_or_else(|| invalid("invalid php.ini assignment"))?;
        let mut prefix = original[..=eq].to_string();
        if *commented {
            if let Some(i) = prefix.find(';') {
                prefix.remove(i);
            }
        }
        let rest = &original[eq + 1..];
        let lead = rest.len() - rest.trim_start().len();
        let tail = &rest[lead..];
        let (old_value, comment) = tail
            .split_once(';')
            .map(|(a, b)| (a, format!(";{b}")))
            .unwrap_or((tail, String::new()));
        let trailing = old_value.len() - old_value.trim_end().len();
        let quoted = old_value.trim().starts_with('"') && old_value.trim().ends_with('"');
        let new_value = if quoted {
            format!("\"{new_value}\"")
        } else {
            new_value.to_string()
        };
        let replacement = format!(
            "{prefix}{}{new_value}{}{comment}",
            &rest[..lead],
            &old_value[old_value.len() - trailing..]
        );
        text.replace_range(*start..*end, &replacement);
    } else {
        let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let mut offset = 0;
        let mut insertion = None;
        let mut in_section = false;
        for raw in text.split_inclusive('\n') {
            let t = raw.trim().trim_start_matches('\u{feff}');
            if t.starts_with('[') && t.ends_with(']') {
                if in_section {
                    insertion = Some(offset);
                }
                in_section = t[1..t.len() - 1].trim().eq_ignore_ascii_case(section);
            }
            offset += raw.len();
        }
        if in_section {
            insertion = Some(text.len());
        }
        if let Some(at) = insertion {
            let prefix = if at > 0 && !text[..at].ends_with('\n') {
                eol
            } else {
                ""
            };
            text.insert_str(at, &format!("{prefix}{replacement}{eol}"));
        } else {
            let prefix = if !text.is_empty() && !text.ends_with('\n') {
                eol
            } else {
                ""
            };
            text.push_str(&format!("{prefix}[{section}]{eol}{replacement}{eol}"));
        }
    }
    Ok(())
}

pub(crate) fn toggle_extension(
    text: &mut String,
    name: &str,
    enabled: bool,
    zend: bool,
) -> Result<()> {
    let key = if zend { "zend_extension" } else { "extension" };
    let all = entries(text)?;
    if all.iter().any(|e| e.3 == key && !e.5 && e.4.contains("${")) {
        return Err(invalid("php.ini uses interpolation in an extension"));
    }
    let matches: Vec<_> = all
        .into_iter()
        .filter(|e| {
            let value = e.4.split(';').next().unwrap_or("").trim().trim_matches('"');
            let base = value
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(value)
                .to_ascii_lowercase();
            let xdebug = zend
                && name.eq_ignore_ascii_case("xdebug")
                && (base == "xdebug"
                    || base == "xdebug.dll"
                    || base == "php_xdebug.dll"
                    || base.starts_with("php_xdebug")
                    || base.starts_with("xdebug-"));
            e.3 == key && (xdebug || extension_key(value) == extension_key(name))
        })
        .collect();
    if matches
        .iter()
        .any(|e| e.4.contains("${") || e.2.starts_with("path=") || e.2.starts_with("host="))
    {
        return Err(invalid("php.ini uses interpolation in an extension"));
    }
    if enabled {
        if matches.iter().any(|e| !e.5) {
            return Ok(());
        }
        if let Some(e) = matches.iter().find(|e| e.5) {
            if zend && name.eq_ignore_ascii_case("xdebug") {
                let bom = if e.0 == 0 && text.starts_with('\u{feff}') {
                    "\u{feff}"
                } else {
                    ""
                };
                text.replace_range(e.0..e.1, &format!("{bom}{key}={name}"));
            } else if let Some(at) = text[e.0..e.1].find(';') {
                text.remove(e.0 + at);
            }
        } else {
            let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let section = if zend && name.eq_ignore_ascii_case("xdebug") {
                "xdebug"
            } else {
                "php"
            };
            let mut offset = 0;
            let mut in_section = false;
            let mut insertion = None;
            for raw in text.split_inclusive('\n') {
                let t = raw.trim().trim_start_matches('\u{feff}');
                if t.starts_with('[') && t.ends_with(']') {
                    if in_section {
                        insertion = Some(offset);
                    }
                    in_section = t[1..t.len() - 1].trim().eq_ignore_ascii_case(section);
                }
                offset += raw.len();
            }
            if in_section {
                insertion = Some(text.len());
            }
            if let Some(at) = insertion {
                let prefix = if at > 0 && !text[..at].ends_with('\n') {
                    eol
                } else {
                    ""
                };
                text.insert_str(at, &format!("{prefix}{key}={name}{eol}"));
            } else {
                let prefix = if !text.is_empty() && !text.ends_with('\n') {
                    eol
                } else {
                    ""
                };
                text.push_str(&format!("{prefix}[{section}]{eol}{key}={name}{eol}"));
            }
        }
    } else {
        for e in matches.iter().filter(|e| !e.5).rev() {
            let at = if e.0 == 0 && text.starts_with('\u{feff}') {
                '\u{feff}'.len_utf8()
            } else {
                e.0
            };
            text.insert(at, ';');
        }
    }
    Ok(())
}

pub(crate) fn comment_prefix(text: &mut String, prefix: &str) -> Result<()> {
    let matching: Vec<_> = entries(text)?
        .into_iter()
        .filter(|e| !e.5 && e.3.starts_with(prefix))
        .collect();
    if matching
        .iter()
        .any(|e| e.4.contains("${") || e.2.starts_with("path=") || e.2.starts_with("host="))
    {
        return Err(invalid(
            "php.ini uses unsupported syntax in Xdebug settings",
        ));
    }
    for e in matching.iter().rev() {
        let at = if e.0 == 0 && text.starts_with('\u{feff}') {
            '\u{feff}'.len_utf8()
        } else {
            e.0
        };
        text.insert(at, ';');
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edits_effective_last_assignment_and_preserves_other_bytes() {
        let mut text="\u{feff}[Date]\r\n;date.timezone=UTC\r\n[Date]\r\ndate.timezone=Europe/Berlin\r\n; caf\u{e9}\r\n".to_string();
        put(&mut text, "date.timezone", "date", "UTC").unwrap();
        assert_eq!(text,"\u{feff}[Date]\r\n;date.timezone=UTC\r\n[Date]\r\ndate.timezone=UTC\r\n; caf\u{e9}\r\n");
        let same = text.clone();
        put(&mut text, "date.timezone", "date", "UTC").unwrap();
        assert_eq!(text, same);
        let mut interpolated = "[PHP]\nmemory_limit=${LIMIT}\n".to_string();
        assert!(put(&mut interpolated, "memory_limit", "php", "256M").is_err());
        let mut conditional = "[PATH=/foo]\nmemory_limit=128M\n".to_string();
        assert!(put(&mut conditional, "memory_limit", "php", "256M").is_err());
    }
    #[test]
    fn settings_handle_active_commented_missing_and_duplicate_sections() {
        for key in [
            "memory_limit",
            "upload_max_filesize",
            "post_max_size",
            "max_execution_time",
            "max_input_time",
            "max_input_vars",
            "display_errors",
            "error_reporting",
            "date.timezone",
            "opcache.enable",
            "opcache.validate_timestamps",
        ] {
            let section = if key == "date.timezone" {
                "date"
            } else if key.starts_with("opcache.") {
                "opcache"
            } else {
                "php"
            };
            for line in [format!("{key}=old"), format!(";{key}=old"), String::new()] {
                let mut text = format!("[{section}]\r\n{line}\r\n[Session]\r\nx=1\r\n[{section}]\r\n;other=1\r\n[Session]\r\ny=2\r\n");
                put(&mut text, key, section, "new").unwrap();
                assert_eq!(
                    value(&text, key).unwrap().as_deref(),
                    Some("new"),
                    "{key}: {line}"
                );
                assert!(text.contains("[Session]\r\nx=1") && text.contains("[Session]\r\ny=2"));
                assert!(!text.replace("\r\n", "").contains('\n'));
            }
        }
        let mut text = "[PHP]\r\n memory_limit = 128M ; keep this\r\n".to_string();
        put(&mut text, "memory_limit", "php", "256M").unwrap();
        assert_eq!(text, "[PHP]\r\n memory_limit = 256M ; keep this\r\n");
    }

    #[test]
    fn disable_all_duplicate_extension_lines() {
        let mut text =
            "[PHP]\r\nextension=curl\r\n;extension=gd\r\nextension=php_curl.dll\r\n".to_string();
        toggle_extension(&mut text, "curl", false, false).unwrap();
        assert_eq!(
            text,
            "[PHP]\r\n;extension=curl\r\n;extension=gd\r\n;extension=php_curl.dll\r\n"
        );
    }
}
