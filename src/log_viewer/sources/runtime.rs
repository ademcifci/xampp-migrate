use super::*;
use crate::discover::ServiceInfo;
mod apache;
mod registry;
mod tomcat;
pub(super) use apache::discover as apache;
#[cfg(test)]
pub(super) use apache::discover_with as apache_with_registry;
pub(super) use tomcat::discover as tomcat;
#[cfg(test)]
pub(super) use tomcat::discover_with as tomcat_with_registry;

pub(super) fn mariadb(
    roots: &Roots,
    budget: &mut ConfigBudget,
    source: &mut Source,
    services: Result<&[ServiceInfo], ()>,
) {
    let services = match services {
        Ok(services) => services,
        Err(()) => {
            source.uncertain("Windows service registrations could not be inspected; showing configured MariaDB files only");
            return super::mariadb::discover(roots, budget, source);
        }
    };
    let executables = ["mysqld.exe", "mariadbd.exe"]
        .map(|name| path_key(&roots.install().join("mysql/bin").join(name)).unwrap_or_default());
    let matches: Vec<_> = services
        .iter()
        .filter(|service| {
            crate::services::service_executable_lenient(&service.image_path)
                .is_some_and(|path| path_key(&path).is_some_and(|key| executables.contains(&key)))
        })
        .collect();
    if services
        .iter()
        .any(|service| service.image_path.trim().is_empty())
    {
        source.uncertain("Some Windows service command lines are unreadable; MariaDB registration coverage is incomplete");
    }
    let service = match matches.as_slice() {
        [] => {
            source.uncertain("No matching MariaDB service registration was found; manual process arguments remain unverified");
            return super::mariadb::discover(roots, budget, source);
        }
        [service] => service,
        _ => {
            source.note(Status::Unresolved, "Multiple MariaDB service registrations match this installation; no option file is assumed");
            return;
        }
    };
    let config = match option_file(service, &executables) {
        Ok(path) => path,
        Err(message) => {
            source.note(Status::Unresolved, message);
            return;
        }
    };
    let inside = path_key(&config)
        .zip(path_key(roots.install()))
        .is_some_and(|(config, install)| config.starts_with(&(install + "/")));
    if !inside {
        source.note(Status::Unresolved, "The MariaDB service option file is outside the selected installation; external configuration is not read");
        return;
    }
    super::mariadb::discover_at(roots, budget, source, &config, Some(&service.name));
    source.partial = true;
    source.notes.push("MariaDB option file selected from its registered service command; running-process arguments and configuration loaded before edits remain unverified; unsupported service-specific groups are reported explicitly".into());
}

fn option_file(service: &ServiceInfo, executables: &[String]) -> Result<PathBuf, &'static str> {
    if service.image_path.is_empty()
        || service.image_path.len() > 32768
        || service.image_path.chars().any(char::is_control)
    {
        return Err("The MariaDB service command line is empty, oversized or contains controls");
    }
    let args = crate::services::windows_args(&service.image_path)
        .map_err(|_| "The MariaDB service command line is unreadable or unsupported")?;
    if args
        .first()
        .is_none_or(|exe| path_key(Path::new(exe)).is_none_or(|key| !executables.contains(&key)))
    {
        return Err("The MariaDB service executable is ambiguous; no option file is assumed");
    }
    let option = args.get(1).and_then(|arg| arg.strip_prefix("--defaults-file="))
        .ok_or("The MariaDB service does not name a supported first --defaults-file argument; no stock option file is assumed")?;
    if args.len() > 3
        || args
            .get(2)
            .is_some_and(|arg| arg.starts_with('-') || !arg.eq_ignore_ascii_case(&service.name))
    {
        return Err("Additional MariaDB service arguments may override logging; no file destination is assumed");
    }
    literal_path(option, None)
}

pub(super) fn path_key(path: &Path) -> Option<String> {
    // Compare registry paths without probing unrelated drives or UNC servers.
    files::validate_path(path).ok()?;
    Some(path.to_string_lossy().replace('\\', "/").to_lowercase())
}
