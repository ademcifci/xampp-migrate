use super::*;
use std::collections::HashMap;

pub(super) fn discover(roots: &Roots, budget: &mut ConfigBudget, source: &mut Source) {
    discover_at(
        roots,
        budget,
        source,
        &roots.install().join("tomcat/conf/logging.properties"),
        &roots.install().join("tomcat"),
    );
}

pub(super) fn discover_at(
    roots: &Roots,
    budget: &mut ConfigBudget,
    source: &mut Source,
    config: &Path,
    base: &Path,
) {
    let text = match budget.read(roots, config) {
        Ok(text) => text,
        Err(error) => {
            source.note(error.status(), &error.to_string());
            return;
        }
    };
    let Some(properties) = properties(&text) else {
        source.note(
            Status::Unresolved,
            "Complex Java properties escapes or continuations require runtime resolution",
        );
        return;
    };
    let Some(handlers) = properties.get("handlers") else {
        source.note(
            Status::Unresolved,
            "Tomcat's file handlers are not explicitly configured",
        );
        return;
    };
    let stream = if source.id == SourceId::TomcatCatalina {
        "1catalina"
    } else {
        "2localhost"
    };
    let candidates = [
        format!("{stream}.org.apache.juli.AsyncFileHandler"),
        format!("{stream}.org.apache.juli.FileHandler"),
    ];
    let selected: Vec<_> = candidates
        .iter()
        .filter(|handler| {
            handlers
                .split(',')
                .any(|value| value.trim() == handler.as_str())
        })
        .collect();
    if selected.len() > 1 {
        source.note(
            Status::Unresolved,
            "Multiple JULI handlers for this stream require runtime resolution",
        );
        return;
    }
    let Some(handler) = selected.first() else {
        if handlers.split(',').any(|handler| {
            let handler = handler.trim();
            handler.contains("FileHandler")
                && !["1catalina.", "2localhost.", "3manager.", "4host-manager."]
                    .iter()
                    .any(|prefix| handler.starts_with(prefix))
        }) {
            source.note(
                Status::Unresolved,
                "Custom JULI handler names are not mapped to this stream",
            );
        } else {
            source.note(Status::Disabled, "This JULI file handler is not enabled");
        }
        return;
    };
    let get = |key: &str| {
        properties
            .get(&format!("{handler}.{key}"))
            .map(String::as_str)
    };
    if get("level") == Some("OFF") {
        source.note(Status::Disabled, "This JULI file handler's level is OFF");
        return;
    }
    let Some(directory) = get("directory") else {
        source.note(
            Status::Unresolved,
            "JULI's working-directory-relative default is not assumed",
        );
        return;
    };
    let directory = directory.replace("${catalina.base}", &base.to_string_lossy());
    let directory = match literal_path(&directory, None) {
        Ok(directory) => directory,
        Err(message) => {
            source.note(Status::Unresolved, message);
            return;
        }
    };
    let Some(prefix) = get("prefix") else {
        source.note(Status::Unresolved, "JULI has no explicit stream prefix");
        return;
    };
    let suffix = get("suffix").unwrap_or(".log");
    if [prefix, suffix].iter().any(|value| {
        value.contains(['/', '\\', ':', '$', '%', '*', '?', '"', '<', '>', '|'])
            || value.chars().any(char::is_control)
    }) {
        source.note(
            Status::Unresolved,
            "The JULI filename is not a supported literal prefix and suffix",
        );
        return;
    }
    match get("rotatable").unwrap_or("true") {
        "false" => source.add(roots, &directory.join(format!("{prefix}{suffix}"))),
        "true" => scan(roots, source, &directory, prefix, suffix),
        _ => {
            source.note(
                Status::Unresolved,
                "JULI rotation is not a literal true or false setting",
            );
            return;
        }
    }
    source.notes.push("Configured JULI stream; active-process arguments, runtime environment and settings loaded before edits remain unverified".into());
}

fn scan(roots: &Roots, source: &mut Source, directory: &Path, prefix: &str, suffix: &str) {
    let (entries, capped) = match files::directory_entries(directory, DIRECTORY_ENTRIES) {
        Ok(entries) => entries,
        Err(error) => {
            source.note(error.into(), &error.to_string());
            return;
        }
    };
    let mut paths: Vec<_> = entries
        .into_iter()
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix(prefix))
                .and_then(|name| name.strip_suffix(suffix))
                .is_some_and(valid_date)
        })
        .collect();
    paths.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    if capped || paths.len() > SOURCE_FILES {
        source.uncertain("JULI generation discovery limit reached");
    }
    for path in paths.into_iter().take(SOURCE_FILES) {
        source.add(roots, &path);
    }
    if source.files.is_empty() {
        source.status = Status::Missing;
    }
}

pub(super) fn valid_date(date: &str) -> bool {
    let b = date.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, byte)| i == 4 || i == 7 || byte.is_ascii_digit())
        && chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
}

fn properties(text: &str) -> Option<HashMap<String, String>> {
    let mut result = HashMap::new();
    for line in text
        .lines()
        .map(str::trim_start)
        .filter(|line| !line.is_empty() && !line.starts_with(['#', '!']))
    {
        if line.ends_with('\\') {
            return None;
        }
        let split = line.find(|ch: char| matches!(ch, '=' | ':') || ch.is_whitespace());
        let (key, value) = split.map_or((line, ""), |index| {
            let rest = line[index..].trim_start();
            let value = rest
                .strip_prefix('=')
                .or_else(|| rest.strip_prefix(':'))
                .unwrap_or(rest);
            (&line[..index], value.trim_start())
        });
        if key.contains('\\') {
            return None;
        }
        let mut decoded = String::new();
        let mut chars = value.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next()? {
                    '\\' => decoded.push('\\'),
                    ' ' => decoded.push(' '),
                    ':' => decoded.push(':'),
                    '=' => decoded.push('='),
                    _ => return None,
                }
            } else {
                decoded.push(ch);
            }
        }
        result.insert(key.trim().to_owned(), decoded);
    }
    Some(result)
}
