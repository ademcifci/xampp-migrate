use super::*;
use crate::discover::ServiceInfo;

fn service(fixture: &Fixture, name: &str, args: &str) -> ServiceInfo {
    ServiceInfo {
        name: name.into(),
        state: "Stopped".into(),
        image_path: format!(
            "\"{}\" {args}",
            fixture.0.join("install/mysql/bin/mysqld.exe").display()
        ),
    }
}
fn source(fixture: &Fixture, services: Result<&[ServiceInfo], ()>) -> Source {
    discover_with_services(&fixture.roots(), services)
        .into_iter()
        .find(|source| source.id == SourceId::MariadbError)
        .unwrap()
}
fn config(fixture: &Fixture, name: &str, log: &str) -> PathBuf {
    let log = fixture.write(
        &format!("install/mysql/data/{log}"),
        "[2026-11-28T12:00:00Z] [ERROR] selected service fixture\n",
    );
    fixture.write(
        name,
        &format!(
            "[mysqld]\nlog_error={}\n",
            log.display().to_string().replace('\\', "/")
        ),
    )
}

#[test]
fn registered_option_file_selects_a_custom_local_config_with_windows_quoting() {
    let fixture = Fixture::new();
    config(&fixture, "install/mysql/bin/my.ini", "stock.log");
    let custom = config(&fixture, "install/custom config/service.ini", "service.log");
    for arg in [
        format!("--defaults-file=\"{}\"", custom.display()),
        format!("\"--defaults-file={}\" mysql", custom.display()),
    ] {
        let candidate = source(&fixture, Ok(&[service(&fixture, "mysql", &arg)]));
        assert_eq!(candidate.status, Status::Available);
        assert!(candidate.files[0].path_label.ends_with("service.log"));
        assert!(candidate.partial);
        assert!(candidate
            .notes
            .iter()
            .any(|note| note.contains("registered service")));
        let roots = fixture.roots();
        let snapshot = crate::log_viewer::snapshot::Snapshot::capture(
            &roots,
            &[candidate],
            crate::log_viewer::snapshot::Selection::All,
            &[],
        );
        assert_eq!(snapshot.coverage().retained_entries, 1);
        assert!(snapshot.coverage().configured_paths_only);
    }
    let upper = custom.display().to_string().to_uppercase();
    let selected = source(
        &fixture,
        Ok(&[service(
            &fixture,
            "mysql",
            &format!("\"--defaults-file={upper}\" MYSQL"),
        )]),
    );
    assert_eq!(selected.status, Status::Available);
    let mut alternative = service(
        &fixture,
        "mysql",
        &format!("--defaults-file=\"{}\"", custom.display()),
    );
    alternative.image_path = alternative.image_path.replace("mysqld.exe", "mariadbd.exe");
    assert_eq!(
        source(&fixture, Ok(&[alternative])).status,
        Status::Available
    );
}

#[test]
fn service_probe_failure_and_unrelated_registrations_keep_explicit_configured_only_fallback() {
    let fixture = Fixture::new();
    config(&fixture, "install/mysql/bin/my.ini", "stock.log");
    for services in [
        Err(()),
        Ok(&[][..]),
        Ok(&[ServiceInfo {
            name: "foreign".into(),
            state: "Running".into(),
            image_path: "C:\\foreign\\mysqld.exe --defaults-file=x".into(),
        }][..]),
        Ok(&[ServiceInfo {
            name: "hidden".into(),
            state: "Running".into(),
            image_path: String::new(),
        }][..]),
    ] {
        let fallback = source(&fixture, services);
        assert_eq!(fallback.status, Status::Available);
        assert!(fallback.files[0].path_label.ends_with("stock.log"));
        assert!(fallback.partial);
        assert!(fallback
            .notes
            .iter()
            .any(|note| note.contains("unverified") || note.contains("could not be inspected")));
    }
}

#[test]
fn ambiguous_or_overriding_service_arguments_never_fall_back_to_stock_logs() {
    let fixture = Fixture::new();
    let path = config(&fixture, "install/mysql/bin/my.ini", "stock.log");
    let valid = format!("--defaults-file=\"{}\"", path.display());
    let duplicated = [
        service(&fixture, "one", &valid),
        service(&fixture, "two", &valid),
    ];
    assert!(source(&fixture, Ok(&duplicated)).files.is_empty());
    for args in [
        "".into(),
        "--no-defaults".into(),
        "--defaults-file=relative.ini".into(),
        "--defaults-file=%CONF%".into(),
        format!("{valid} --log-error=elsewhere.log"),
        format!("{valid} --datadir=elsewhere"),
        format!("{valid} --defaults-group-suffix=_other"),
        format!("{valid} wrong-service"),
        format!("{valid} {valid}"),
        format!("{valid}\0 --password=fixture-secret"),
    ] {
        let unresolved = source(&fixture, Ok(&[service(&fixture, "mysql", &args)]));
        assert_eq!(unresolved.status, Status::Unresolved, "{args}");
        assert!(unresolved.files.is_empty());
        assert!(!serde_json::to_string(&unresolved)
            .unwrap()
            .contains("fixture-secret"));
    }
}

#[test]
fn external_or_missing_service_option_files_do_not_reuse_stock_configuration() {
    let fixture = Fixture::new();
    config(&fixture, "install/mysql/bin/my.ini", "stock.log");
    let outside = fixture.write("outside.ini", "[mysqld]\nlog_error=unapproved.log\n");
    let missing = fixture.0.join("install/missing.ini");
    for (path, status) in [(outside, Status::Unresolved), (missing, Status::Missing)] {
        let result = source(
            &fixture,
            Ok(&[service(
                &fixture,
                "mysql",
                &format!("--defaults-file=\"{}\"", path.display()),
            )]),
        );
        assert_eq!(result.status, status);
        assert!(result.files.is_empty());
    }
    let off = fixture.write("install/off.ini", "[mysqld]\nskip-log-error\n");
    assert_eq!(
        source(
            &fixture,
            Ok(&[service(
                &fixture,
                "mysql",
                &format!("--defaults-file=\"{}\"", off.display())
            )])
        )
        .status,
        Status::Disabled
    );
}

#[test]
fn changed_service_selection_is_reflected_in_subsequent_discovery() {
    let fixture = Fixture::new();
    let first = config(&fixture, "install/first.ini", "first.log");
    let second = config(&fixture, "install/second.ini", "second.log");
    for (path, log) in [(first, "first.log"), (second, "second.log")] {
        let result = source(
            &fixture,
            Ok(&[service(
                &fixture,
                "mysql",
                &format!("--defaults-file=\"{}\"", path.display()),
            )]),
        );
        assert_eq!(result.files.len(), 1);
        assert!(result.files[0].path_label.ends_with(log));
    }
}

#[test]
fn custom_mariadb_service_groups_are_not_silently_ignored() {
    let fixture = Fixture::new();
    let log = fixture.write(
        "install/mysql/data/base.log",
        "not the custom service log\n",
    );
    let config = fixture.write(
        "install/service.ini",
        &format!(
            "[mysqld]\nlog_error={}\n[CustomDB]\nlog_error=override-secret-fixture.log\n",
            log.display().to_string().replace('\\', "/")
        ),
    );
    let args = format!("--defaults-file=\"{}\" CustomDB", config.display());
    let result = source(&fixture, Ok(&[service(&fixture, "CustomDB", &args)]));
    assert_eq!(result.status, Status::Unresolved);
    assert!(result.files.is_empty());
    assert!(result
        .notes
        .iter()
        .any(|note| note.contains("service-specific option group")));
    assert!(!serde_json::to_string(&result)
        .unwrap()
        .contains("override-secret-fixture"));
    fixture.write(
        "install/service.ini",
        &format!(
            "[mysqld]\nlog_error={}\n[mysql]\nlog_error=client-only.log\n",
            log.display().to_string().replace('\\', "/")
        ),
    );
    let result = source(
        &fixture,
        Ok(&[service(
            &fixture,
            "mysql",
            &format!("--defaults-file=\"{}\" mysql", config.display()),
        )]),
    );
    assert_eq!(result.status, Status::Available);
    assert!(result.files[0].path_label.ends_with("base.log"));
}

#[test]
fn unquoted_executables_with_spaces_are_unresolved_and_external_logs_still_need_approval() {
    let fixture = Fixture::new();
    let install = fixture.0.join("install with spaces");
    std::fs::create_dir_all(&install).unwrap();
    let roots = Roots::new(&install, &fixture.0.join("work")).unwrap();
    let registration = ServiceInfo {
        name: "mysql".into(),
        state: "Running".into(),
        image_path: format!(
            "{} --defaults-file=C:/not-read.ini",
            install.join("mysql/bin/mysqld.exe").display()
        ),
    };
    let result = discover_with_services(&roots, Ok(&[registration]))
        .into_iter()
        .find(|source| source.id == SourceId::MariadbError)
        .unwrap();
    assert_eq!(result.status, Status::Unresolved);
    assert!(result.files.is_empty());
    let log = fixture.write("external.log", "not read\n");
    let config = fixture.write(
        "install/service.ini",
        &format!(
            "[mysqld]\nlog_error={}\n",
            log.display().to_string().replace('\\', "/")
        ),
    );
    let result = source(
        &fixture,
        Ok(&[service(
            &fixture,
            "mysql",
            &format!("--defaults-file=\"{}\"", config.display()),
        )]),
    );
    assert_eq!(result.status, Status::ApprovalRequired);
    assert_eq!(result.files.len(), 1);
}
