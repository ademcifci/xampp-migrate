use super::*;
use crate::mariadb_update::ini;

pub(super) fn discover(roots: &Roots, budget: &mut ConfigBudget, source: &mut Source) {
    discover_at(
        roots,
        budget,
        source,
        &roots.install().join("mysql/bin/my.ini"),
        None,
    );
}

pub(super) fn discover_at(
    roots: &Roots,
    budget: &mut ConfigBudget,
    source: &mut Source,
    config: &Path,
    service: Option<&str>,
) {
    let text = match budget.read(roots, config) {
        Ok(text) => text,
        Err(error) => {
            source.note(error.status(), &error.to_string());
            return;
        }
    };
    let mut server = false;
    let mut has_log_error = false;
    let mut bare_log_error = false;
    let mut skipped = false;
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with([';', '#']))
    {
        if line.starts_with('!') {
            source.note(
                Status::Unresolved,
                "MariaDB option-file includes require effective configuration resolution",
            );
            return;
        }
        if line.starts_with('[') {
            let Some(group) = ini::option_group(line) else {
                source.note(
                    Status::Unresolved,
                    "A MariaDB option group cannot be parsed",
                );
                return;
            };
            let lower = group.to_ascii_lowercase();
            if service.is_some_and(|name| {
                !name.eq_ignore_ascii_case("mysql")
                    && group.eq_ignore_ascii_case(name)
                    && !ini::is_server_group(group)
            }) {
                source.note(Status::Unresolved, "A MariaDB service-specific option group may override logging; this group is unsupported rather than ignored");
                return;
            }
            if ["mysqld-", "mariadb-", "mariadbd-", "server-"]
                .iter()
                .any(|prefix| lower.starts_with(prefix))
            {
                source.note(
                    Status::Unresolved,
                    "Version-specific MariaDB option groups require runtime resolution",
                );
                return;
            }
            server = ini::is_server_group(group);
            continue;
        }
        if !server {
            continue;
        }
        let key = line
            .split('=')
            .next()
            .unwrap_or(line)
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .replace('_', "-");
        let key = key
            .trim_start_matches('-')
            .strip_prefix("loose-")
            .unwrap_or(key.trim_start_matches('-'));
        let key = key.strip_prefix("enable-").unwrap_or(key);
        if key == "skip-log-error" {
            if line.split_once('=').is_some_and(|(_, value)| {
                !matches!(
                    value
                        .split(['#', ';'])
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase()
                        .as_str(),
                    "1" | "true" | "on"
                )
            }) {
                source.note(
                    Status::Unresolved,
                    "This MariaDB skip-log-error value needs runtime resolution",
                );
                return;
            }
            skipped = true;
            continue;
        }
        if matches!(key, "console" | "log-basename") {
            source.note(
                Status::Unresolved,
                "MariaDB console or log-basename settings may override the file destination",
            );
            return;
        }
        if key == "log-error" {
            has_log_error = true;
            bare_log_error = !line.contains('=');
            skipped = false;
        }
        if matches!(key, "datadir" | "log-error") {
            // Preserve server_option's established semantics without accepting a
            // quoted comment delimiter that that helper would truncate.
            if let Some(raw) = line.split_once('=').map(|(_, raw)| raw.trim()) {
                if raw.contains('\\') {
                    source.note(
                        Status::Unresolved,
                        "This MariaDB path requires option-file escape resolution",
                    );
                    return;
                }
                if raw.starts_with(['\'', '"']) {
                    let quote = raw.chars().next().unwrap();
                    let Some(end) = raw[1..].find(quote) else {
                        source.note(
                            Status::Unresolved,
                            "A MariaDB path has an unterminated quote",
                        );
                        return;
                    };
                    if raw[1..=end].contains(['#', ';', '\\']) {
                        source.note(
                            Status::Unresolved,
                            "This MariaDB quoted path requires option-file escape resolution",
                        );
                        return;
                    }
                }
            }
        }
    }
    if skipped {
        source.note(
            Status::Disabled,
            "MariaDB file error logging is explicitly skipped",
        );
        return;
    }
    if bare_log_error {
        source.note(
            Status::Unresolved,
            "MariaDB's hostname-derived error filename is not assumed",
        );
        return;
    }
    let value = ini::server_option(&text, "log_error");
    let data =
        ini::server_option(&text, "datadir").and_then(|value| literal_path(&value, None).ok());
    let path = if has_log_error {
        let Some(value) = value.filter(|value| !value.is_empty()) else {
            source.note(
                Status::Unresolved,
                "MariaDB's hostname-derived error filename is not assumed",
            );
            return;
        };
        match literal_path(&value, data.as_deref()) {
            Ok(path) => path,
            Err(message) => {
                source.note(Status::Unresolved, message);
                return;
            }
        }
    } else if data.as_deref() == Some(roots.install().join("mysql/data").as_path()) {
        source.uncertain(
            "No explicit log_error is configured; showing only the known stock XAMPP log family",
        );
        data.unwrap().join("mysql_error.log")
    } else {
        source.note(
            Status::Unresolved,
            "MariaDB has no explicit file destination or proven stock data directory",
        );
        return;
    };
    source.add(roots, &path);
    rotations(roots, source, &path);
    source.notes.push("Configured MariaDB destination; running-process state and additional runtime settings are not verified".into());
}

fn rotations(roots: &Roots, source: &mut Source, path: &Path) {
    let Some((parent, name)) = path
        .parent()
        .zip(path.file_name().and_then(|name| name.to_str()))
    else {
        return;
    };
    let (entries, capped) = match files::directory_entries(parent, DIRECTORY_ENTRIES) {
        Ok(entries) => entries,
        Err(FileError::Missing) => return,
        Err(_) => {
            source.uncertain("The MariaDB rotation directory is unreadable or unsafe");
            return;
        }
    };
    let prefix = format!("{name}.");
    let mut paths: Vec<_> = entries
        .into_iter()
        .filter_map(|path| {
            let number = path.file_name()?.to_str()?.strip_prefix(&prefix)?;
            if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let index: u32 = number.parse().ok()?;
            (index > 0).then_some((index, path))
        })
        .collect();
    paths.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    if capped || paths.len() >= SOURCE_FILES {
        source.uncertain("MariaDB rotation discovery limit reached");
    }
    for (_, path) in paths.into_iter().take(SOURCE_FILES - 1) {
        source.add(roots, &path);
    }
}
