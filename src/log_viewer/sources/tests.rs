use super::*;

struct Fixture(PathBuf);
impl Fixture {
    fn apache(&self, text: &str) -> Vec<Source> {
        let root = self.0.join("install/apache");
        self.write(
            "install/apache/conf/httpd.conf",
            &format!("ServerRoot \"{}\"\n{text}", root.display()),
        );
        discover(&self.roots())
            .into_iter()
            .filter(|source| matches!(source.id, SourceId::ApacheError | SourceId::ApacheAccess))
            .collect()
    }
    fn new() -> Self {
        let path = std::env::current_dir()
            .unwrap()
            .join(".local-work")
            .join(format!("xt-log-sources-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(path.join("install/php")).unwrap();
        std::fs::create_dir_all(path.join("work")).unwrap();
        Self(path)
    }
    fn roots(&self) -> Roots {
        Roots::new(&self.0.join("install"), &self.0.join("work")).unwrap()
    }
    fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.0.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }
    fn php(&self, text: &str) -> Source {
        self.write("install/php/php.ini", text);
        discover(&self.roots())
            .into_iter()
            .find(|source| source.id == SourceId::PhpError)
            .unwrap()
    }
}

#[test]
fn apache_reads_includes_vhosts_and_known_module_branches_and_deduplicates() {
    let f = Fixture::new();
    f.write("install/apache/logs/error.log", "not read");
    f.write("install/apache/logs/site error.log", "not read");
    f.write("install/apache/logs/access.log", "not read");
    f.write("install/apache/conf/sites.conf", "<VirtualHost *:80>\nErrorLog \"logs/site error.log\"\n</VirtualHost>\n<VirtualHost *:81>\nErrorLog logs/error.log\n</VirtualHost>");
    let sources = f.apache("ErrorLog logs/superseded.log\nErrorLog logs/error.log\nLoadModule log_config_module modules/mod_log_config.so\n<IfModule log_config_module>\nCustomLog logs/access.log combined\n</IfModule>\nInclude conf/sites.conf");
    assert_eq!(sources[0].status, Status::Available);
    assert_eq!(sources[0].files.len(), 2);
    assert!(!sources[0].partial);
    assert_eq!(sources[1].files.len(), 1);
    assert!(!sources[1].included_by_default);
}

#[test]
fn apache_resolves_literal_defines_and_marks_unknown_conditionals() {
    let f = Fixture::new();
    let root = f.0.join("install/apache");
    f.write("install/apache/logs/error.log", "entry");
    f.write("install/apache/conf/httpd.conf", &format!("Define SRVROOT \"{}\"\nServerRoot \"${{SRVROOT}}\"\nDefine LOGGING\n<IfDefine LOGGING>\nErrorLog logs/error.log\n</IfDefine>\n<IfDefine RUNTIME_ONLY>\nErrorLog logs/do-not-guess.log\n</IfDefine>", root.display()));
    let sources = discover(&f.roots());
    assert_eq!(sources[0].status, Status::Available);
    assert_eq!(sources[0].files.len(), 1);
    assert!(sources[0].partial);
    assert!(sources[0]
        .notes
        .iter()
        .any(|note| note.contains("conditional")));
}

#[test]
fn apache_dynamic_serverroot_does_not_reuse_a_previous_base() {
    let f = Fixture::new();
    let sources = f.apache("ServerRoot ${UNKNOWN}\nErrorLog logs/error.log");
    assert!(sources[0].partial);
    assert!(sources[0].files.is_empty());
}

#[test]
fn apache_wildcard_includes_are_sorted_and_optional_missing_is_empty() {
    let f = Fixture::new();
    f.write("install/apache/conf/sites/b.conf", "ErrorLog logs/b.log");
    f.write("install/apache/conf/sites/a.conf", "ErrorLog logs/a.log");
    f.write(
        "install/apache/conf/sites/not.conf.bak",
        "ErrorLog logs/not.log",
    );
    let sources = f.apache("IncludeOptional conf/absent.conf\nIncludeOptional conf/empty/*.conf\nInclude conf/sites/*.conf");
    assert_eq!(sources[0].files.len(), 1);
    assert!(sources[0].files[0].path_label.ends_with("b.log"));
    assert!(!sources[0].partial);
}

#[test]
fn apache_cycles_depth_and_config_limits_are_explicit_and_bounded() {
    let f = Fixture::new();
    f.write("install/apache/conf/cycle.conf", "Include conf/cycle.conf");
    let sources = f.apache("Include conf/cycle.conf");
    assert!(sources[0].notes.iter().any(|note| note.contains("cycle")));
    for i in 0..6 {
        f.write(
            &format!("install/apache/conf/level{i}.conf"),
            &format!("Include conf/level{}.conf", i + 1),
        );
    }
    let sources = f.apache("Include conf/level0.conf");
    assert!(sources[0].notes.iter().any(|note| note.contains("depth")));
    for i in 0..40 {
        f.write(
            &format!("install/apache/conf/many/{i:02}.conf"),
            "# bounded",
        );
    }
    let sources = f.apache("Include conf/many/*.conf");
    assert!(sources[0].notes.iter().any(|note| note.contains("limit")));
}

#[test]
fn apache_external_log_files_require_approval_but_external_configs_are_not_read() {
    let f = Fixture::new();
    let external = f.write("external.log", "not read");
    let config = f.write("external.conf", "ErrorLog this-must-not-appear.log");
    let sources = f.apache(&format!(
        "ErrorLog \"{}\"\nInclude \"{}\"",
        external.display(),
        config.display()
    ));
    assert_eq!(sources[0].files[0].status, Status::ApprovalRequired);
    assert!(sources[0].partial);
    assert_eq!(sources[0].files.len(), 1);
    let escaped = f.write("escaped.log", "not read");
    let sources = f.apache("ErrorLog ../../escaped.log");
    assert_eq!(
        sources[0].files[0].candidate.as_ref().unwrap().identity(),
        Candidate::inspect(&escaped).unwrap().identity()
    );
    assert_eq!(sources[0].status, Status::ApprovalRequired);
}

#[test]
fn apache_pipes_providers_and_unreadable_includes_do_not_suppress_other_sources() {
    let f = Fixture::new();
    f.write("install/mailpit/logs/mailpit.log", "still available");
    let sources = f.apache("ErrorLog \"|rotatelogs.exe logs/error.log\"\nCustomLog syslog:local7 combined\nInclude conf/missing.conf");
    assert!(sources
        .iter()
        .all(|source| source.files.is_empty() && source.partial));
    assert_eq!(
        discover(&f.roots())
            .iter()
            .find(|source| source.id == SourceId::Mailpit)
            .unwrap()
            .status,
        Status::Available
    );
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn registry_ids_are_stable_and_server_ids_match_servers() {
    let f = Fixture::new();
    let sources = discover(&f.roots());
    assert_eq!(sources.len(), 10);
    let ids: Vec<_> = sources
        .iter()
        .map(|source| serde_json::to_value(source.id).unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "apache-error",
            "apache-access",
            "php-error",
            "mariadb-error",
            "tomcat-catalina",
            "tomcat-localhost",
            "mailpit",
            "mercury",
            "filezilla",
            "toolbox"
        ]
    );
    for source in &sources {
        if let Some(server) = source.server_id {
            assert!(crate::modules::MODULES
                .iter()
                .any(|module| module.id == server));
        }
        assert_eq!(
            source.included_by_default,
            source.id != SourceId::ApacheAccess
        );
    }
    assert_eq!(sources[0].status, Status::Missing);
    assert_eq!(sources[2].status, Status::Missing);
}

#[test]
fn php_discovers_literal_quoted_paths_with_spaces_and_last_value_wins() {
    let f = Fixture::new();
    let log = f.write(
        "install/php/logs/error with spaces.log",
        "not read during discovery",
    );
    let text = format!(
        "[PHP]\nlog_errors=On\nerror_log=syslog\n[Other]\nerror_log=\"{}\" ; comment\n",
        log.display()
    );
    let source = f.php(&text);
    assert_eq!(source.status, Status::Available);
    assert_eq!(source.files.len(), 1);
    assert_eq!(
        source.files[0].candidate.as_ref().unwrap().identity(),
        Candidate::inspect(&log).unwrap().identity()
    );
}

#[test]
fn php_does_not_guess_relative_paths_or_ignore_runtime_overrides() {
    let f = Fixture::new();
    for text in [
        "error_log=logs/php.log",
        "error_log=${LOG_DIR}/php.log",
        "error_log=%LOG_DIR%/php.log",
        "[PATH=/shop]\nerror_log=shop.log",
        "[HOST=example.test]\nlog_errors=Off",
        "[PATH = /shop]\nerror_log=shop.log",
        "error_log=\"unterminated",
    ] {
        let source = f.php(text);
        assert_eq!(source.status, Status::Unresolved, "{text}");
        assert!(source.files.is_empty());
    }
    assert_eq!(
        f.php("log_errors=Off\nerror_log=unused").status,
        Status::Disabled
    );
    assert_eq!(f.php("error_log=syslog").status, Status::Unsupported);
    assert_eq!(f.php("error_log=\"\"").status, Status::Unresolved);
}

#[test]
fn php_external_destination_requires_exact_approval() {
    let f = Fixture::new();
    let external = f.write("external.log", "do not read before approval");
    let source = f.php(&format!("error_log=\"{}\"", external.display()));
    assert_eq!(source.status, Status::ApprovalRequired);
    let candidate = source.files[0].candidate.as_ref().unwrap();
    assert!(
        super::super::files::AuthorizedFile::approve_external(candidate)
            .open()
            .is_ok()
    );
    assert_eq!(
        f.roots().authorize(candidate).unwrap_err(),
        FileError::ApprovalRequired
    );
}

#[test]
fn missing_php_log_is_distinct_from_unresolved_configuration() {
    let f = Fixture::new();
    let missing = f.0.join("install/php/not-created.log");
    let source = f.php(&format!("error_log=\"{}\"", missing.display()));
    assert_eq!(source.status, Status::Missing);
    assert_eq!(source.files.len(), 1);
    assert!(source.files[0].candidate.is_none());
}

#[test]
fn mailpit_uses_installed_layout_and_toolbox_includes_only_owned_sessions() {
    let f = Fixture::new();
    f.write("install/mailpit/logs/mailpit.log", "mailpit");
    f.write(
        "work/logs/session-20261128T010203.000Z-123.jsonl",
        "session one",
    );
    f.write(
        "work/logs/session-20261127T010203.000Z-123.jsonl.1",
        "session two",
    );
    f.write("work/logs/session-test.jsonl", "ignored");
    f.write("work/logs/credentials.json", "ignored");
    let sources = discover(&f.roots());
    let mailpit = sources.iter().find(|s| s.id == SourceId::Mailpit).unwrap();
    assert_eq!(mailpit.status, Status::Available);
    assert_eq!(
        mailpit.files[0].candidate.as_ref().unwrap().identity(),
        Candidate::inspect(&crate::mailpit_update::layout::log_path(
            f.roots().install()
        ))
        .unwrap()
        .identity()
    );
    let toolbox = sources.iter().find(|s| s.id == SourceId::Toolbox).unwrap();
    assert_eq!(toolbox.status, Status::Available);
    assert_eq!(toolbox.files.len(), 2);
    assert!(toolbox.files[0].path_label.contains("20261128"));
}

#[test]
fn toolbox_caps_generation_count_and_reports_partial_discovery() {
    let f = Fixture::new();
    for i in 0..35 {
        f.write(
            &format!("work/logs/session-20261128T010203.000Z-{i}.jsonl"),
            "entry",
        );
    }
    let source = discover(&f.roots())
        .into_iter()
        .find(|s| s.id == SourceId::Toolbox)
        .unwrap();
    assert_eq!(source.files.len(), SOURCE_FILES);
    assert!(source.notes.iter().any(|note| note.contains("limit")));
    let (entries, capped) = files::directory_entries(&f.0.join("work/logs"), 2).unwrap();
    assert_eq!(entries.len(), 2);
    assert!(capped);
}

#[test]
fn config_reader_enforces_file_size_count_and_install_root() {
    let f = Fixture::new();
    let config = f.write("install/php/php.ini", "error_log=syslog");
    let roots = f.roots();
    let mut budget = ConfigBudget::default();
    for _ in 0..CONFIG_FILES {
        assert!(budget.read(&roots, &config).is_ok());
    }
    assert!(matches!(
        budget.read(&roots, &config),
        Err(ConfigError::Limit)
    ));
    std::fs::write(&config, vec![b'a'; CONFIG_BYTES as usize + 1]).unwrap();
    assert!(matches!(
        ConfigBudget::default().read(&roots, &config),
        Err(ConfigError::Limit)
    ));
    let work_config = f.write("work/config.ini", "error_log=ignored");
    assert!(matches!(
        ConfigBudget::default().read(&roots, &work_config),
        Err(ConfigError::File(FileError::ApprovalRequired))
    ));
}

#[test]
fn config_reader_handles_boms_and_rejects_malformed_utf16() {
    let f = Fixture::new();
    let config = f.write("install/php/php.ini", "");
    let roots = f.roots();
    for little_endian in [true, false] {
        let mut bytes = if little_endian {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        bytes.extend("error_log=syslog".encode_utf16().flat_map(|unit| {
            if little_endian {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            }
        }));
        std::fs::write(&config, bytes).unwrap();
        assert_eq!(
            ConfigBudget::default().read(&roots, &config).unwrap(),
            "error_log=syslog"
        );
    }
    std::fs::write(&config, b"\xef\xbb\xbferror_log=syslog").unwrap();
    assert_eq!(
        ConfigBudget::default().read(&roots, &config).unwrap(),
        "error_log=syslog"
    );
    std::fs::write(&config, [0xff, 0xfe, 0x00]).unwrap();
    assert!(ConfigBudget::default().read(&roots, &config).is_err());
}

#[test]
fn serialized_catalog_redacts_path_secrets_and_omits_internal_candidates() {
    let f = Fixture::new();
    let secret = format!("fixture-secret-{:016x}", rand::random::<u64>());
    crate::diagnostics::register_secrets(std::slice::from_ref(&secret));
    let path = f.write(
        &format!("install/php/{secret}.log"),
        "contents must never be serialized",
    );
    let source = f.php(&format!("error_log=\"{}\"", path.display()));
    let json = serde_json::to_string(&source).unwrap();
    assert!(json.contains("REDACTED"));
    assert!(!json.contains(&secret));
    assert!(!json.contains("candidate"));
    assert!(!json.contains("contents must never"));
}
