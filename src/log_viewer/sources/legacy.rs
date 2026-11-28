use super::*;

pub(super) fn mercury(roots: &Roots, budget: &mut ConfigBudget, source: &mut Source) {
    let text = match budget.read(roots, &roots.install().join("MercuryMail/MERCURY.INI")) {
        Ok(text) => text,
        Err(error) => {
            source.note(error.status(), &error.to_string());
            return;
        }
    };
    let mut section = String::new();
    let mut paths = std::collections::BTreeMap::new();
    for line in text
        .lines()
        .map(|line| line.split('#').next().unwrap_or("").trim())
    {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            section = name.to_ascii_lowercase();
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("session_logging") && !value.trim().is_empty() {
            source
                .uncertain("Mercury session transcripts are outside the supported logfile family");
        }
        if matches!(
            section.as_str(),
            "mercurys" | "mercuryh" | "maiser" | "mercuryb"
        ) && key.trim().eq_ignore_ascii_case("logfile")
        {
            paths.insert(section.clone(), value.trim().trim_matches('"').to_owned());
        }
    }
    for value in paths.values().filter(|value| !value.is_empty()) {
        match literal_path(value, None) {
            Ok(path)
                if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("log")) =>
            {
                source.add(roots, &path)
            }
            Ok(_) => {
                source.uncertain("A Mercury logfile does not use the supported .log extension")
            }
            Err(message) => source.uncertain(message),
        }
    }
    if source.files.is_empty() && !source.partial {
        source.note(
            Status::Disabled,
            "No supported Mercury logfile is configured",
        );
    }
    source.notes.push(
        "Configured Mercury text logs; module activity and runtime overrides are not verified"
            .into(),
    );
}

pub(super) fn filezilla(roots: &Roots, budget: &mut ConfigBudget, source: &mut Source) {
    let directory = roots.install().join("FileZillaFTP");
    let first = budget.read(roots, &directory.join("FileZilla Server.xml"));
    let text = match first {
        Err(ConfigError::File(FileError::Missing)) => {
            budget.read(roots, &directory.join("FileZillaServer.xml"))
        }
        result => result,
    };
    let text = match text {
        Ok(text) => text,
        Err(error) => {
            source.note(error.status(), &error.to_string());
            return;
        }
    };
    match crate::filezilla_update::settings09::logging_enabled(&text) {
        Ok(false) => {
            source.note(
                Status::Disabled,
                "FileZilla Server 0.9 file logging is disabled",
            );
            return;
        }
        Err(_) => {
            source.note(
                Status::Unresolved,
                "FileZilla logging settings are not a supported 0.9 configuration",
            );
            return;
        }
        Ok(true) => {}
    }
    // Confirmed in the vendor 0.9 binary: fixed Logs folder, single filename
    // and fzs-yyyy-mm-dd.log. Include both families as retained history.
    let (entries, capped) =
        match files::directory_entries(&directory.join("Logs"), DIRECTORY_ENTRIES) {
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
                .is_some_and(|name| {
                    let name = name.to_ascii_lowercase();
                    name == "filezilla server.log"
                        || name
                            .strip_prefix("fzs-")
                            .and_then(|name| name.strip_suffix(".log"))
                            .is_some_and(super::tomcat::valid_date)
                })
        })
        .collect();
    paths.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    if capped || paths.len() > SOURCE_FILES {
        source.uncertain("FileZilla log discovery limit reached");
    }
    for path in paths.into_iter().take(SOURCE_FILES) {
        source.add(roots, &path);
    }
    if source.files.is_empty() {
        source.status = Status::Missing;
    }
    source.notes.push(
        "FileZilla 0.9 single and dated text-log families; 1.x logging is not supported".into(),
    );
}
