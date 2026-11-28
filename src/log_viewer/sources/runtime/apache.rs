use super::*;

pub(in crate::log_viewer::sources) fn discover(
    roots: &Roots,
    budget: &mut ConfigBudget,
    services: Result<&[ServiceInfo], ()>,
) -> [Source; 2] {
    discover_with(roots, budget, services, |name| {
        registry::read(
            &format!(r"SYSTEM\CurrentControlSet\Services\{name}\Parameters"),
            "ConfigArgs",
            registry::Kind::List,
        )
    })
}

pub(in crate::log_viewer::sources) fn discover_with(
    roots: &Roots,
    budget: &mut ConfigBudget,
    services: Result<&[ServiceInfo], ()>,
    registry: impl Fn(&str) -> Result<Option<Vec<String>>, ()>,
) -> [Source; 2] {
    let fallback = |budget: &mut ConfigBudget, note: &str| {
        let mut result = super::super::apache::discover(roots, budget);
        for source in &mut result {
            source.notes.push(note.into());
        }
        result
    };
    let Ok(services) = services else {
        return fallback(budget, "Apache service registrations could not be inspected; showing configured-only destinations");
    };
    let expected = path_key(&roots.install().join("apache/bin/httpd.exe"));
    let matches: Vec<_> = services
        .iter()
        .filter(|service| {
            crate::services::service_executable_lenient(&service.image_path)
                .and_then(|path| path_key(&path))
                .is_some_and(|key| Some(key) == expected)
        })
        .collect();
    let service = match matches.as_slice() {
        [] => return fallback(budget, "No exact Apache service registration was found; manual process arguments remain unverified"),
        [service] => service,
        _ => return unresolved("Multiple Apache service registrations match this installation"),
    };
    if service.name.is_empty()
        || service.name.len() > 256
        || service.name.contains(['\\', '/'])
        || service.name.chars().any(char::is_control)
    {
        return unresolved("The Apache service name is unsupported");
    }
    let command = &service.image_path;
    if command.len() > 32768 || command.chars().any(char::is_control) {
        return unresolved("The Apache service command is oversized or contains controls");
    }
    let Ok(image) = crate::services::windows_args(command) else {
        return unresolved("The Apache service command could not be parsed");
    };
    if image.first().and_then(|exe| path_key(Path::new(exe))) != expected {
        return unresolved("The Apache service executable is ambiguous");
    }
    let Ok(saved) = registry(&service.name) else {
        return unresolved("Apache ConfigArgs are unreadable, malformed, oversized or disagree between registry views");
    };
    let mut args = saved.unwrap_or_default();
    args.extend_from_slice(&image[1..]);
    let (path, base, defines) = match options(roots, service, &args) {
        Ok(options) => options,
        Err(message) => return unresolved(message),
    };
    let mut result = super::super::apache::discover_at(roots, budget, &path, base, &defines);
    for source in &mut result {
        source.partial = true;
        source.notes.push("Apache configuration selected from service ConfigArgs/ImagePath; active-process and start-time overrides remain unverified".into());
    }
    result
}

fn unresolved(message: &str) -> [Source; 2] {
    [SourceId::ApacheError, SourceId::ApacheAccess].map(|id| {
        let mut source = Source::new(id);
        source.note(Status::Unresolved, message);
        source
    })
}

fn options(
    roots: &Roots,
    service: &ServiceInfo,
    args: &[String],
) -> Result<(PathBuf, Option<PathBuf>, Vec<String>), &'static str> {
    if args.len() > 256
        || args.iter().map(String::len).sum::<usize>() > 65536
        || args.iter().any(|arg| arg.chars().any(char::is_control))
    {
        return Err("Apache service argument limits were exceeded");
    }
    let mut file = None;
    let mut base = None;
    let mut defines = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        index += 1;
        let (key, value) = if ["-f", "-d", "-D", "-k", "-n"].contains(&argument.as_str()) {
            let value = args
                .get(index)
                .ok_or("An Apache service option has no value")?;
            index += 1;
            (argument.as_str(), value.as_str())
        } else if argument.len() > 2
            && ["-f", "-d", "-D"]
                .iter()
                .any(|key| argument.starts_with(key))
        {
            (&argument[..2], &argument[2..])
        } else {
            return Err("Unsupported Apache service arguments may override logging");
        };
        match key {
            "-f" => file = Some(value.to_owned()),
            "-d" => base = Some(literal_path(value, None)?),
            "-D" if !value.is_empty()
                && value.len() <= 256
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') =>
            {
                defines.push(value.to_owned())
            }
            "-k" if value == "runservice" => {}
            "-n" if value.eq_ignore_ascii_case(&service.name) => {}
            _ => return Err("An Apache service control or definition argument is unsupported"),
        }
    }
    let path = match file {
        Some(file) => literal_path(&file, base.as_deref())?,
        None => base.as_ref().ok_or("Apache has no proven -f/-d config location; global registry defaults are not assumed")?.join("conf/httpd.conf"),
    };
    let inside = path_key(&path)
        .zip(path_key(roots.install()))
        .is_some_and(|(path, root)| path.starts_with(&(root + "/")));
    if !inside || base.as_ref().is_some_and(|base| path_key(base).is_none()) {
        return Err(
            "The Apache service config/base is external or unsafe; configuration is not read",
        );
    }
    Ok((path, base, defines))
}
