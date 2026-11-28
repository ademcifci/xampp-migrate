use super::*;
use std::collections::HashMap;

pub(in crate::log_viewer::sources) fn discover(
    roots: &Roots,
    budget: &mut ConfigBudget,
    source: &mut Source,
    services: Result<&[ServiceInfo], ()>,
) {
    discover_with(
        roots,
        budget,
        source,
        services,
        |service, section, name, list| {
            registry::read(
                &format!(
                    r"SOFTWARE\Apache Software Foundation\Procrun 2.0\{service}\Parameters{section}"
                ),
                name,
                if list {
                    registry::Kind::List
                } else {
                    registry::Kind::String
                },
            )
        },
    );
}

pub(in crate::log_viewer::sources) fn discover_with(
    roots: &Roots,
    budget: &mut ConfigBudget,
    source: &mut Source,
    services: Result<&[ServiceInfo], ()>,
    read: impl Fn(&str, &str, &str, bool) -> Result<Option<Vec<String>>, ()>,
) {
    let fallback = |budget: &mut ConfigBudget, source: &mut Source, note: &str| {
        super::super::tomcat::discover(roots, budget, source);
        source.partial = true;
        source.notes.push(note.into());
    };
    let Ok(services) = services else {
        return fallback(
            budget,
            source,
            "Tomcat service registrations are unavailable; showing configured-only JULI files",
        );
    };
    let executables = ["tomcat9.exe", "tomcat10.exe", "tomcat11.exe"]
        .map(|exe| path_key(&roots.install().join("tomcat/bin").join(exe)).unwrap_or_default());
    let matches: Vec<_> = services
        .iter()
        .filter(|service| {
            crate::services::service_executable_lenient(&service.image_path)
                .and_then(|path| path_key(&path))
                .is_some_and(|key| executables.contains(&key))
        })
        .collect();
    let service = match matches.as_slice() {
        [] => return fallback(budget, source, "No exact Tomcat service registration was found; manual JVM arguments remain unverified"),
        [service] => service,
        _ => { source.note(Status::Unresolved, "Multiple Tomcat service registrations match this installation"); return; }
    };
    let result = (|| {
        if service.name.is_empty()
            || service.name.len() > 256
            || service.name.contains(['\\', '/'])
            || service.name.chars().any(char::is_control)
        {
            return Err("The Tomcat service name is unsupported");
        }
        if service.image_path.len() > 32768 || service.image_path.chars().any(char::is_control) {
            return Err("The Tomcat service command is oversized or contains controls");
        }
        let args = crate::services::windows_args(&service.image_path)
            .map_err(|_| "The Tomcat service command could not be parsed")?;
        if args.len() != 2
            || args
                .first()
                .and_then(|exe| path_key(Path::new(exe)))
                .is_none_or(|key| !executables.contains(&key))
            || !args[1].eq_ignore_ascii_case(&format!("//RS//{}", service.name))
        {
            return Err(
                "Tomcat service command overrides or an ambiguous executable are unsupported",
            );
        }
        let read = |section, name, list| {
            read(&service.name, section, name, list).map_err(|_| "Tomcat procrun values are unreadable, malformed, oversized or disagree between registry views")
        };
        if read("", "Environment", true)?.is_some_and(|values| !values.is_empty()) {
            return Err("Tomcat procrun environment overrides require runtime resolution");
        }
        if read(r"\Start", "Mode", false)?.as_deref() != Some(&["jvm".to_owned()][..])
            || read(r"\Start", "Class", false)?.as_deref()
                != Some(&["org.apache.catalina.startup.Bootstrap".to_owned()][..])
        {
            return Err("Only a registered Tomcat Bootstrap in procrun jvm mode is mapped to JULI");
        }
        if read(r"\Start", "Params", true)?
            .is_some_and(|values| !values.is_empty() && values != ["start"])
        {
            return Err("Additional Tomcat Bootstrap arguments require runtime resolution");
        }
        let main = read(r"\Java", "Options", true)?
            .ok_or("Tomcat has no explicit registered JVM options")?;
        let extra = read(r"\Java", "Options9", true)?.unwrap_or_default();
        let extra = properties(&extra)?;
        let properties = properties(&main)?;
        for key in [
            "catalina.base",
            "catalina.home",
            "java.util.logging.config.file",
            "java.util.logging.manager",
            "java.util.logging.config.class",
        ] {
            if extra
                .get(key)
                .is_some_and(|value| properties.get(key) != Some(value))
            {
                return Err("Tomcat Java-9 options change log configuration; the effective JVM version is unverified");
            }
        }
        if properties.contains_key("java.util.logging.config.class")
            || properties
                .get("java.util.logging.manager")
                .map(String::as_str)
                != Some("org.apache.juli.ClassLoaderLogManager")
        {
            return Err("Tomcat uses an absent or unsupported JULI logging manager/config class");
        }
        let base = properties
            .get("catalina.base")
            .ok_or("Tomcat has no explicit registered catalina.base")?;
        let config = properties
            .get("java.util.logging.config.file")
            .ok_or("Tomcat has no explicit registered logging configuration file")?;
        let base = local_path(roots, base)?;
        let config = local_path(roots, config)?;
        if let Some(home) = properties.get("catalina.home") {
            local_path(roots, home)?;
        }
        Ok((base, config))
    })();
    match result {
        Ok((base, config)) => {
            super::super::tomcat::discover_at(roots, budget, source, &config, &base);
            source.partial = true;
            source.notes.push("JULI configuration and catalina.base selected from registered procrun JVM options; active-process and inherited environment remain unverified".into());
        }
        Err(message) => source.note(Status::Unresolved, message),
    }
}

fn local_path(roots: &Roots, value: &str) -> Result<PathBuf, &'static str> {
    let path = literal_path(value, None)?;
    if !path_key(&path)
        .zip(path_key(roots.install()))
        .is_some_and(|(path, root)| path.starts_with(&(root + "/")))
    {
        return Err("A Tomcat JVM config/base/home path is external or unsafe; external configuration is not read");
    }
    Ok(path)
}

fn properties(options: &[String]) -> Result<HashMap<String, String>, &'static str> {
    if options.len() > 256 || options.iter().map(String::len).sum::<usize>() > 65536 {
        return Err("Tomcat JVM option limits were exceeded");
    }
    let mut properties = HashMap::new();
    for option in options {
        if option.chars().any(char::is_control)
            || ["-javaagent", "-agentlib", "-agentpath", "@"]
                .iter()
                .any(|prefix| option.starts_with(prefix))
        {
            return Err("Tomcat JVM agents, argument files or control characters require runtime resolution");
        }
        if let Some(property) = option.strip_prefix("-D") {
            let (name, value) = property.split_once('=').unwrap_or((property, ""));
            if properties
                .insert(name.to_owned(), value.to_owned())
                .is_some_and(|old| old != value)
            {
                return Err("Conflicting Tomcat JVM properties require runtime resolution");
            }
        }
    }
    Ok(properties)
}
