use super::*;
mod apache_runtime;
mod runtime;
mod tomcat_runtime;

#[test]
#[ignore = "needs XAMPP_TOOLBOX_LOG_VENDOR_ROOT; copies vendor text configuration only"]
fn stock_vendor_configs_are_discovered_on_a_text_only_copy() {
    let vendor = PathBuf::from(
        std::env::var_os("XAMPP_TOOLBOX_LOG_VENDOR_ROOT").expect("set a vendor-only XAMPP copy"),
    );
    let f = Fixture::new();
    let install = f.0.join("install");
    let retarget = |text: &str| {
        text.replace("/xampp", &install.display().to_string().replace('\\', "/"))
            .replace(r"\xampp", &install.display().to_string())
    };
    for relative in ["apache/conf", "apache/conf/extra"] {
        for entry in std::fs::read_dir(vendor.join(relative)).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file()
                && entry.path().extension().is_some_and(|ext| ext == "conf")
            {
                let target = Path::new("install").join(relative).join(entry.file_name());
                f.write(
                    target.to_str().unwrap(),
                    &retarget(&std::fs::read_to_string(entry.path()).unwrap()),
                );
            }
        }
    }
    for relative in [
        "php/php.ini",
        "mysql/bin/my.ini",
        "tomcat/conf/logging.properties",
        "MercuryMail/MERCURY.INI",
        "FileZillaFTP/FileZilla Server.xml",
    ] {
        f.write(
            &format!("install/{relative}"),
            &retarget(&std::fs::read_to_string(vendor.join(relative)).unwrap()),
        );
    }
    for relative in [
        "apache/logs/error.log",
        "apache/logs/access.log",
        "php/logs/php_error_log",
        "mysql/data/mysql_error.log",
        "tomcat/logs/catalina.2026-11-28.log",
        "tomcat/logs/localhost.2026-11-28.log",
        "MercuryMail/LOGS/MERCURYS.LOG",
        "MercuryMail/LOGS/MERCURYH.LOG",
        "MercuryMail/LOGS/MAISER.LOG",
        "mailpit/logs/mailpit.log",
    ] {
        f.write(
            &format!("install/{relative}"),
            "synthetic fixture log; never vendor log contents",
        );
    }
    f.write("work/logs/session-20261128T010203.000Z-123.jsonl", "{}");
    let sources = discover(&f.roots());
    for source in &sources {
        let expected = if source.id == SourceId::Filezilla {
            Status::Disabled
        } else {
            Status::Available
        };
        assert_eq!(source.status, expected, "{source:?}");
        assert!(source
            .files
            .iter()
            .filter_map(|file| file.candidate.as_ref())
            .all(|candidate| candidate.path().starts_with(&f.0)));
    }
}

struct Fixture(PathBuf);
impl Fixture {
    fn filezilla(&self, xml: &str) -> Source {
        self.write("install/FileZillaFTP/FileZilla Server.xml", xml);
        discover(&self.roots())
            .into_iter()
            .find(|source| source.id == SourceId::Filezilla)
            .unwrap()
    }

    fn mercury(&self, ini: &str) -> Source {
        self.write("install/MercuryMail/MERCURY.INI", ini);
        discover(&self.roots())
            .into_iter()
            .find(|source| source.id == SourceId::Mercury)
            .unwrap()
    }
    fn maria(&self, options: &str) -> Source {
        self.write("install/mysql/bin/my.ini", &format!("[mysqld]\n{options}"));
        discover(&self.roots())
            .into_iter()
            .find(|source| source.id == SourceId::MariadbError)
            .unwrap()
    }

    fn juli(&self, extra: &str) -> Vec<Source> {
        let stock = "handlers = 1catalina.org.apache.juli.AsyncFileHandler, 2localhost.org.apache.juli.AsyncFileHandler, java.util.logging.ConsoleHandler\n1catalina.org.apache.juli.AsyncFileHandler.directory = ${catalina.base}/logs\n1catalina.org.apache.juli.AsyncFileHandler.prefix = catalina.\n2localhost.org.apache.juli.AsyncFileHandler.directory = ${catalina.base}/logs\n2localhost.org.apache.juli.AsyncFileHandler.prefix = localhost.\n";
        self.write(
            "install/tomcat/conf/logging.properties",
            &format!("{stock}{extra}"),
        );
        discover(&self.roots())
            .into_iter()
            .filter(|source| {
                matches!(
                    source.id,
                    SourceId::TomcatCatalina | SourceId::TomcatLocalhost
                )
            })
            .collect()
    }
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
fn filezilla_stock_logging_is_disabled_and_custom_unknown_settings_are_unresolved() {
    let f = Fixture::new();
    assert_eq!(f.filezilla("<FileZillaServer><Settings><Item name=\"Admin port\">14147</Item></Settings></FileZillaServer>").status, Status::Disabled);
    assert_eq!(f.filezilla("<FileZillaServer><Settings><Item name=\"Enable logging\">0</Item></Settings></FileZillaServer>").status, Status::Disabled);
    for xml in ["<filezilla/>", "<broken", "<FileZillaServer><Settings><Item name=\"Enable logging\">true</Item></Settings></FileZillaServer>", "<FileZillaServer><Settings><Item name=\"Enable logging\">1</Item><Item name=\"Logfile type\">9</Item></Settings></FileZillaServer>"] {
        assert_eq!(f.filezilla(xml).status, Status::Unresolved);
    }
}

#[test]
fn filezilla_enumerates_only_confirmed_single_and_dated_log_names() {
    let f = Fixture::new();
    for name in [
        "FileZilla Server.log",
        "fzs-2026-11-28.log",
        "fzs-2026-02-30.log",
        "fzs-2026-1-2.log",
        "other.log",
        "fzs-2026-11-28.log.gz",
    ] {
        f.write(&format!("install/FileZillaFTP/Logs/{name}"), "not read");
    }
    let source = f.filezilla("<FileZillaServer><Settings><Item name=\"Enable logging\">1</Item><Item name=\"Logfile type\">1</Item></Settings></FileZillaServer>");
    assert_eq!(source.status, Status::Available);
    assert_eq!(source.files.len(), 2);
}

#[test]
fn mercury_discovers_explicit_module_logs_and_preserves_unresolved_branches() {
    let f = Fixture::new();
    let log = f.write("install/MercuryMail/LOGS/MERCURYS.LOG", "not read");
    let source = f.mercury(&format!("[MercuryS]\nlogfile: {} # comment\n[Maiser]\nLogfile: {}\n[MercuryH]\nLogfile: relative.log\n", log.display(), log.display()));
    assert_eq!(source.status, Status::Available);
    assert_eq!(source.files.len(), 1);
    assert!(source.partial);
    assert_eq!(
        f.mercury("[MercuryS]\n# logfile: disabled.log").status,
        Status::Disabled
    );
    let source = f.mercury("[MercuryS]\nSession_logging: G:/transcripts\nlogfile: /xampp/MercuryMail/LOGS/MERCURYS.LOG");
    assert_eq!(source.status, Status::Unresolved);
    assert!(source.files.is_empty());
}

#[test]
fn mercury_external_files_require_approval_and_arbitrary_extensions_are_not_logs() {
    let f = Fixture::new();
    let log = f.write("external-mercury.log", "not read");
    assert_eq!(
        f.mercury(&format!("[MercuryS]\nlogfile: {}", log.display()))
            .status,
        Status::ApprovalRequired
    );
    let source = f.mercury(&format!(
        "[MercuryS]\nlogfile: {}",
        f.0.join("private.ini").display()
    ));
    assert_eq!(source.status, Status::Unresolved);
    assert!(source.files.is_empty());
}

#[test]
fn mariadb_last_bare_or_skip_directives_do_not_reuse_old_destinations() {
    let f = Fixture::new();
    let log = f
        .write("install/mysql/server.log", "not read")
        .display()
        .to_string()
        .replace('\\', "/");
    assert_eq!(
        f.maria(&format!(
            "log_error={log}\nlog_error # default hostname now"
        ))
        .status,
        Status::Unresolved
    );
    assert_eq!(
        f.maria(&format!("log_error={log}\nskip-log-error # disabled now"))
            .status,
        Status::Disabled
    );
    assert_eq!(
        f.maria(&format!("skip-log-error\nloose-enable-log-error={log}"))
            .status,
        Status::Available
    );
    assert_eq!(f.maria("skip-log-error=0").status, Status::Unresolved);
}

#[test]
fn generation_and_descriptor_caps_are_reported_as_partial() {
    let f = Fixture::new();
    for day in 1..=31 {
        f.write(
            &format!("install/tomcat/logs/catalina.2026-10-{day:02}.log"),
            "entry",
        );
    }
    for day in 1..=3 {
        f.write(
            &format!("install/tomcat/logs/catalina.2026-11-{day:02}.log"),
            "entry",
        );
    }
    let sources = f.juli("");
    assert_eq!(sources[0].files.len(), SOURCE_FILES);
    assert!(sources[0].partial);
    assert!(sources[0].files[0].path_label.contains("2026-11-03"));
    let mut source = Source::new(SourceId::Mailpit);
    for i in 0..40 {
        source.add(&f.roots(), &f.0.join(format!("install/missing-{i}.log")));
    }
    assert_eq!(source.files.len(), SOURCE_FILES);
    assert!(source.partial);
}

#[test]
fn mariadb_resolves_relative_logs_against_explicit_datadir_and_reads_server_groups() {
    let f = Fixture::new();
    f.write("install/mysql/custom data/server.log", "not read");
    let data =
        f.0.join("install/mysql/custom data")
            .display()
            .to_string()
            .replace('\\', "/");
    let source = f.maria(&format!("datadir=\"{data}\"\nlog_error=wrong.log\n[mariadb]\nlog-error=server.log\n[client]\nlog_error=client-only.log\n"));
    assert_eq!(source.status, Status::Available);
    assert_eq!(source.files.len(), 1);
    assert!(source.files[0].path_label.ends_with("server.log"));
}

#[test]
fn mariadb_does_not_assume_runtime_base_hostname_or_option_includes() {
    let f = Fixture::new();
    for options in [
        "datadir=data\nlog_error=server.log",
        "log_error",
        "log_error=",
        "!include other.ini\nlog_error=server.log",
        "log-basename=renamed\nlog_error=server.log",
        "console\nlog_error=server.log",
        "[mariadb-11.8]\nlog_error=server.log",
    ] {
        let source = f.maria(options);
        assert_eq!(source.status, Status::Unresolved, "{options}");
        assert!(source.files.is_empty());
    }
    assert_eq!(f.maria("skip-log-error").status, Status::Disabled);
}

#[test]
fn mariadb_absolute_destinations_need_no_datadir_and_require_external_approval() {
    let f = Fixture::new();
    let log = f.write("external-maria.log", "not read");
    let path = log.display().to_string().replace('\\', "/");
    let source = f.maria(&format!("log_error=\"{path}\""));
    assert_eq!(source.status, Status::ApprovalRequired);
    assert_eq!(
        source.files[0].candidate.as_ref().unwrap().identity(),
        Candidate::inspect(&log).unwrap().identity()
    );
}

#[test]
fn mariadb_stock_fallback_is_labelled_and_rotations_are_numbered_only() {
    let f = Fixture::new();
    for name in [
        "mysql_error.log",
        "mysql_error.log.1",
        "mysql_error.log.2",
        "mysql_error.log.10",
        "mysql_error.log.3.gz",
        "mysql_error.log.backup",
        "another.log.1",
    ] {
        f.write(&format!("install/mysql/data/{name}"), "entry");
    }
    let data =
        f.0.join("install/mysql/data")
            .display()
            .to_string()
            .replace('\\', "/");
    let source = f.maria(&format!("datadir=\"{data}\""));
    assert_eq!(source.status, Status::Available);
    assert!(source.partial);
    assert_eq!(source.files.len(), 4);
    assert!(source.files[1].path_label.ends_with(".1"));
    assert!(source.files[3].path_label.ends_with(".10"));
}

#[test]
fn mariadb_rejects_quoted_path_escapes_instead_of_using_a_truncated_helper_value() {
    let f = Fixture::new();
    for path in [
        "C:/data/has;semicolon.log",
        "C:/data/has#hash.log",
        r"C:\data\escaped.log",
    ] {
        assert_eq!(
            f.maria(&format!("log_error=\"{path}\"")).status,
            Status::Unresolved
        );
    }
}

#[test]
fn juli_streams_are_separate_and_only_calendar_dates_are_accepted() {
    let f = Fixture::new();
    for name in [
        "catalina.2026-11-28.log",
        "catalina.2026-11-27.log",
        "localhost.2026-11-28.log",
        "catalina.2026-02-30.log",
        "catalina.2026-1-2.log",
        "catalina.2026-11-28.log.gz",
        "localhost_access_log.2026-11-28.txt",
    ] {
        f.write(&format!("install/tomcat/logs/{name}"), "entry");
    }
    let sources = f.juli("");
    assert_eq!(sources[0].status, Status::Available);
    assert_eq!(sources[0].files.len(), 2);
    assert!(sources[0].files[0].path_label.contains("2026-11-28"));
    assert_eq!(sources[1].files.len(), 1);
}

#[test]
fn juli_literal_custom_destinations_are_mapped_and_nonrotating_files_are_explicit() {
    let f = Fixture::new();
    let dir =
        f.0.join("custom logs")
            .display()
            .to_string()
            .replace('\\', "/");
    f.write("custom logs/custom.2026-11-28.txt", "entry");
    let sources = f.juli(&format!("1catalina.org.apache.juli.AsyncFileHandler.directory={dir}\n1catalina.org.apache.juli.AsyncFileHandler.prefix=custom.\n1catalina.org.apache.juli.AsyncFileHandler.suffix=.txt\n"));
    assert_eq!(sources[0].status, Status::ApprovalRequired);
    f.write("install/tomcat/logs/catalina..log", "entry");
    let sources = f.juli("1catalina.org.apache.juli.AsyncFileHandler.rotatable=false\n");
    assert_eq!(sources[0].status, Status::Available);
    assert_eq!(sources[0].files.len(), 1);
    f.write("install/tomcat/logs/=custom.2026-11-28.log", "entry");
    let sources = f.juli("1catalina.org.apache.juli.AsyncFileHandler.prefix ==custom.\n");
    assert_eq!(sources[0].status, Status::Available);
    assert!(sources[0].files[0].path_label.contains("=custom."));
}

#[test]
fn juli_disabled_and_unresolved_handlers_do_not_guess_files() {
    let f = Fixture::new();
    let sources = f.juli("handlers=java.util.logging.ConsoleHandler\n");
    assert!(sources
        .iter()
        .all(|source| source.status == Status::Disabled));
    for extra in ["1catalina.org.apache.juli.AsyncFileHandler.directory=logs\n", "1catalina.org.apache.juli.AsyncFileHandler.directory=${user.home}/logs\n", "1catalina.org.apache.juli.AsyncFileHandler.prefix=../escape\n", "handlers=custom.org.apache.juli.FileHandler\n", "handlers=1catalina.org.apache.juli.AsyncFileHandler,\\\njava.util.logging.ConsoleHandler\n"] {
        let sources = f.juli(extra);
        assert_eq!(sources[0].status, Status::Unresolved, "{extra}");
        assert!(sources[0].files.is_empty());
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
    let sources = f.apache(&"IncludeOptional conf/not-created/*.conf\n".repeat(40));
    assert!(sources[0]
        .notes
        .iter()
        .any(|note| note.contains("expansion limit")));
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
fn toolbox_prefers_the_current_file_before_its_older_numbered_rotations() {
    let f = Fixture::new();
    let newest = "session-20261128T010203.000Z-123.jsonl";
    let older = "session-20261127T010203.000Z-123.jsonl";
    for name in [
        format!("{newest}.2"),
        older.into(),
        format!("{newest}.1"),
        newest.into(),
    ] {
        f.write(&format!("work/logs/{name}"), "{}");
    }
    let catalog = discover(&f.roots());
    let source = catalog
        .iter()
        .find(|source| source.id == SourceId::Toolbox)
        .unwrap();
    for (file, expected) in source.files.iter().zip([
        newest.to_owned(),
        format!("{newest}.1"),
        format!("{newest}.2"),
        older.to_owned(),
    ]) {
        assert!(file.path_label.ends_with(&expected), "{}", file.path_label);
    }
    assert_eq!(source.files.len(), 4);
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
