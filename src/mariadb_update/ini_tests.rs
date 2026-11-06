use super::*;

const STOCK: &str = "[client]\nport=3306\nsocket=\"D:/xampp/mysql/mysql.sock\"\n\n[mysqld]\nport= 3306\n\
    basedir=\"D:/xampp/mysql\"\ntmpdir=\"D:/xampp/tmp\"\ndatadir=\"D:/xampp/mysql/data\"\nkey_buffer = 16M\n\
    plugin_dir=\"D:/xampp/mysql/lib/plugin/\"\ninnodb_data_home_dir=\"D:/xampp/mysql/data\"\n\
    innodb_log_file_size = 5M\nlog_bin_trust_function_creators = 1\n\n[myisamchk]\nkey_buffer = 20M\n";

#[test]
fn retarget_points_every_path_at_the_copy() {
    let out = retarget(
        STOCK,
        Path::new(r"D:\xampp"),
        &Target {
            mysql_dir: Path::new(r"D:\work\new"),
            data_dir: Path::new(r"D:\work\rehearsal\data"),
            tmp_dir: Path::new(r"D:\work\tmp"),
            port: 3307,
        },
    )
    .unwrap();
    assert!(!out.to_ascii_lowercase().contains("d:/xampp"), "{out}");
    assert!(out.contains("basedir=\"D:/work/new\""), "{out}");
    assert!(
        out.contains("plugin_dir=\"D:/work/new/lib/plugin/\""),
        "{out}"
    );
    assert_eq!(
        server_option(&out, "innodb_data_home_dir").as_deref(),
        Some("D:/work/rehearsal/data")
    );
    assert_eq!(
        server_option(&out, "tmpdir").as_deref(),
        Some("D:/work/tmp")
    );
    assert_eq!(
        server_option(&out, "datadir").as_deref(),
        Some("D:/work/rehearsal/data")
    );
    assert_eq!(out.matches("port = 3307").count(), 2, "{out}");
    assert_eq!(
        server_option(&out, "bind-address").as_deref(),
        Some("127.0.0.1")
    );
}

#[test]
fn retarget_refuses_paths_it_cannot_map_but_not_lookalikes() {
    let target = Target {
        mysql_dir: Path::new(r"D:\xampp-work\new"),
        data_dir: Path::new(r"D:\xampp-work\data"),
        tmp_dir: Path::new(r"D:\xampp-work\tmp"),
        port: 3307,
    };
    // A work folder whose name starts with the install's is not the install.
    retarget(STOCK, Path::new(r"D:\xampp"), &target).unwrap();
    let elsewhere =
        format!("{STOCK}[mysqld]\nunknown_output_file = \"D:/xampp/logs/general.log\"\n");
    let err = retarget(&elsewhere, Path::new(r"D:\xampp"), &target)
        .unwrap_err()
        .to_string();
    assert!(err.contains("cannot be isolated safely"), "{err}");
    // A commented-out reference is fine.
    retarget(
        &format!("{STOCK}# old = D:/xampp/x\n"),
        Path::new(r"D:\xampp"),
        &target,
    )
    .unwrap();
    // The current server's own folder as the target (its baseline run): its
    // paths stay, other install paths are still refused.
    let own = Target {
        mysql_dir: Path::new(r"D:\xampp\mysql"),
        data_dir: Path::new(r"D:\work\data"),
        tmp_dir: Path::new(r"D:\work\tmp"),
        port: 3307,
    };
    let out = retarget(STOCK, Path::new(r"D:\xampp"), &own).unwrap();
    assert!(
        out.contains("plugin_dir=\"D:/xampp/mysql/lib/plugin/\"")
            && !out.contains("D:/xampp/mysql/data"),
        "{out}"
    );
    assert!(retarget(&elsewhere, Path::new(r"D:\xampp"), &own).is_err());
}

#[test]
fn rehearsal_log_error_outside_data_is_pinned() {
    let text = "[mysqld]\nlog_error = \"D:/prod/mysql/data/err.log\"\n";
    let data = Path::new(r"D:\work\rehearsal\data");
    let out = pin_rehearsal_log_error(text, data);
    assert_eq!(
        server_option(&out, "log_error").as_deref(),
        Some("D:/work/rehearsal/data/mysql_error.log")
    );
}

#[test]
fn both_rehearsal_engines_pin_every_configured_output_outside_the_install() {
    for mysql in [Path::new(r"D:\xampp\mysql"), Path::new(r"E:\work\prepared")] {
        for source in [
            r"D:/xampp/mysql/logs",
            r"C:/external/logs",
            "../../production",
        ] {
            let extra = format!("[mysqld]\nlog_error=\"{source}/error.log\"\ngeneral_log_file=\"{source}/general.log\"\nslow_query_log_file=\"{source}/slow.log\"\nlog-bin=\"{source}/bin\"\nlog-bin-index=\"{source}/bin.index\"\nrelay-log=\"{source}/relay\"\nrelay-log-index=\"{source}/relay.index\"\nmaster-info-file=\"{source}/master.info\"\nrelay-log-info-file=\"{source}/relay.info\"\npid-file=\"{source}/mysqld.pid\"\ninnodb-buffer-pool-filename=\"{source}/ib_buffer_pool\"\ninnodb-log-group-home-dir=\"{source}\"\naria-log-dir-path=\"{source}\"\nevent_scheduler=ON\n");
            let data = Path::new(r"E:\work\rehearsal\data");
            let out = retarget(
                &(STOCK.to_owned() + &extra),
                Path::new(r"D:\xampp"),
                &Target {
                    mysql_dir: mysql,
                    data_dir: data,
                    tmp_dir: Path::new(r"E:\work\tmp"),
                    port: 3311,
                },
            )
            .unwrap();
            for key in [
                "log_error",
                "general_log_file",
                "slow_query_log_file",
                "log-bin",
                "log-bin-index",
                "relay-log",
                "relay-log-index",
                "master-info-file",
                "relay-log-info-file",
                "pid-file",
                "innodb-buffer-pool-filename",
                "innodb-log-group-home-dir",
                "aria-log-dir-path",
            ] {
                let value = server_option(&out, key).unwrap();
                assert!(
                    value.starts_with("E:/work/rehearsal/data"),
                    "{key} -> {value}"
                );
            }
            assert_eq!(
                server_option(&out, "event-scheduler").as_deref(),
                Some("OFF")
            );
            assert_eq!(
                server_option(&out, "skip-slave-start").as_deref(),
                Some("1")
            );
        }
    }
}

#[test]
fn absent_empty_bare_and_duplicate_error_logs_get_one_known_path() {
    for setting in [
        "",
        "log_error\n",
        "log_error=\n",
        "log_error=one.log\n[server]\nloose-log-error=two.log\n",
    ] {
        let text = format!("[mysqld]\n{setting}");
        let out = retarget(
            &text,
            Path::new(r"D:\xampp"),
            &Target {
                mysql_dir: Path::new(r"D:\xampp\mysql"),
                data_dir: Path::new(r"E:\work\data"),
                tmp_dir: Path::new(r"E:\work\tmp"),
                port: 3311,
            },
        )
        .unwrap();
        assert_eq!(
            server_option(&out, "log_error").as_deref(),
            Some("E:/work/data/mysql_error.log")
        );
        assert_eq!(
            with_groups(&out)
                .into_iter()
                .filter(|(server, l)| *server && option_name(l).as_deref() == Some("log-error"))
                .count(),
            1
        );
        assert!(
            server_option(&out, "log-bin").is_none(),
            "don't enable optional logging"
        );
    }
}

#[test]
fn unisolatable_paths_and_override_groups_are_refused_before_any_server_runs() {
    let target = Target {
        mysql_dir: Path::new(r"D:\xampp\mysql"),
        data_dir: Path::new(r"E:\work\data"),
        tmp_dir: Path::new(r"E:\work\tmp"),
        port: 3311,
    };
    for extra in [
        "[mysqld]\ninnodb_data_file_path=C:/external/ibdata1:12M:autoextend\n",
        "[mysqld]\ninnodb_temp_data_file_path=../ibtmp1:12M:autoextend\n",
        "[mysqld]\nunknown_log_file=C:/external/log\n",
        "[mysqld]\ngeneral_log_f=C:/external/log\n",
        "[mysqld]\ninit_file=C:/external/start.sql\n",
        "!include C:/external/my.ini\n",
        "[mysqld-10.4]\nlog_error=C:/external/log\n",
    ] {
        assert!(
            retarget(&(STOCK.to_owned() + extra), Path::new(r"D:\xampp"), &target).is_err(),
            "{extra}"
        );
    }
    retarget(
        &(STOCK.to_owned() + "[mysqld]\ninnodb_data_file_path=ibdata1:12M:autoextend\n"),
        Path::new(r"D:\xampp"),
        &target,
    )
    .unwrap();
}

#[test]
fn shared_server_groups_and_header_comments_cannot_override_rehearsal_paths() {
    for group in [
        "[mysqld] # comment",
        "[server] ; comment",
        "[client-server]",
        "[galera]",
    ] {
        let source = format!("[mysqld]\nport=3306\n{group}\nlog_error=C:/production/error.log\ngeneral_log_file=C:/production/general.log\ndatadir=C:/production/data\nport=3315\n");
        let out = retarget(
            &source,
            Path::new(r"D:\xampp"),
            &Target {
                mysql_dir: Path::new(r"D:\xampp\mysql"),
                data_dir: Path::new(r"E:\work\data"),
                tmp_dir: Path::new(r"E:\work\tmp"),
                port: 3311,
            },
        )
        .unwrap();
        assert_eq!(
            server_option(&out, "log_error").as_deref(),
            Some("E:/work/data/mysql_error.log"),
            "{group}"
        );
        assert_eq!(
            server_option(&out, "general_log_file").as_deref(),
            Some("E:/work/data/general.log"),
            "{group}"
        );
        assert_eq!(
            server_option(&out, "datadir").as_deref(),
            Some("E:/work/data"),
            "{group}"
        );
        assert!(!out.contains("C:/production"), "{out}");
    }
}

#[test]
fn complaints_are_read_from_mariadb_messages() {
    // Verbatim shapes from M0's runs.
    let stderr = "2026-10-31 22:34:01 0 [Note] Using unique option prefix 'key_buffer' is error-prone and can break in the future. Please use the full name 'key_buffer_size' instead.\n\
        2026-10-31 22:34:01 0 [Warning] Could not open mysql.plugin table: \"Table 'mysql.plugin' doesn't exist\". Some options may be missing from the help text\n\
        2026-10-31 22:34:01 0 [Warning] 'innodb-log-files-in-group' was removed. It does nothing now and exists only for compatibility with old my.cnf files.\n\
        2026-10-31 22:34:01 0 [ERROR] D:\\x\\bin\\mysqld.exe: unknown variable 'bogus_xyz=1'\n";
    assert_eq!(
        parse_complaints(stderr),
        [
            Complaint::Prefix {
                short: "key-buffer".into(),
                full: "key_buffer_size".into()
            },
            Complaint::Removed("innodb-log-files-in-group".into()),
            Complaint::Unknown("bogus-xyz".into()),
        ]
    );
}

/// Audit 2026-11-06: a deprecated option still works; commenting it out
/// quietly changed the upgraded server's settings.
#[test]
fn deprecated_options_are_reported_and_kept() {
    let stderr = "2026-11-06 10:00:00 0 [Warning] 'innodb-flush-method' is deprecated and will be removed in a future release\n";
    assert_eq!(
        parse_complaints(stderr),
        [Complaint::Deprecated("innodb-flush-method".into())]
    );
    let mut changes = Vec::new();
    let text = format!("{STOCK}[mysqld]\ninnodb_flush_method = O_DIRECT\n");
    let complaint = Complaint::Deprecated("innodb-flush-method".into());
    assert!(
        apply(&text, &complaint, "11.8.9", &mut changes).is_none(),
        "the text is left as it is"
    );
    assert!(apply(&text, &complaint, "11.8.9", &mut changes).is_none());
    assert_eq!(changes.len(), 1, "reported once: {changes:?}");
    assert_eq!(changes[0].kind, ChangeKind::Deprecated);
    assert_eq!(
        server_option(&text, "innodb_flush_method").as_deref(),
        Some("O_DIRECT")
    );
    assert!(apply(
        &text,
        &Complaint::Deprecated("not-set".into()),
        "11.8.9",
        &mut changes
    )
    .is_none());
    assert_eq!(
        changes.len(),
        1,
        "nothing to report for an option my.ini doesn't set"
    );
}

#[test]
fn fixes_touch_only_server_groups() {
    let mut changes = Vec::new();
    let text = format!("{STOCK}[mysqld]\nloose_innodb_log_files_in_group = 2\nbogus_xyz=1\n");
    let text = apply(
        &text,
        &Complaint::Prefix {
            short: "key-buffer".into(),
            full: "key_buffer_size".into(),
        },
        "11.8.9",
        &mut changes,
    )
    .unwrap();
    assert!(text.contains("key_buffer_size = 16M"), "{text}");
    assert!(
        text.contains("[myisamchk]\nkey_buffer = 20M"),
        "other tools' groups are left alone: {text}"
    );
    let text = apply(
        &text,
        &Complaint::Removed("innodb-log-files-in-group".into()),
        "11.8.9",
        &mut changes,
    )
    .unwrap();
    assert!(
        text.contains(
            "# xampp-toolbox: removed in MariaDB 11.8.9 (was: loose_innodb_log_files_in_group = 2)"
        ),
        "{text}"
    );
    let text = apply(
        &text,
        &Complaint::Unknown("bogus-xyz".into()),
        "11.8.9",
        &mut changes,
    )
    .unwrap();
    assert!(
        text.contains("# xampp-toolbox: not accepted by MariaDB 11.8.9 (was: bogus_xyz=1)"),
        "{text}"
    );
    assert!(apply(
        &text,
        &Complaint::Unknown("not-set-anywhere".into()),
        "11.8.9",
        &mut changes
    )
    .is_none());
    assert_eq!(
        changes.iter().map(|c| c.kind.clone()).collect::<Vec<_>>(),
        [
            ChangeKind::Renamed,
            ChangeKind::Removed,
            ChangeKind::Removed
        ]
    );
    assert_eq!(
        server_option(&text, "key_buffer_size").as_deref(),
        Some("16M")
    );
    assert!(server_option(&text, "bogus_xyz").is_none());
}

#[test]
fn effective_values_come_from_the_variable_table() {
    let help = "Usage: ...\n  --sql-mode=name  Sets the sql mode\n\nVariables (--variable-name=value)\nand boolean options {FALSE|TRUE}  Value (after reading options)\n\
        ------------------------------------------------------------ -------------\n\
        character-set-server                                         utf8mb4\nsql-mode                                                     NO_ZERO_IN_DATE,NO_ENGINE_SUBSTITUTION\n";
    let values = effective_values(help);
    assert_eq!(
        values.get("character-set-server").map(String::as_str),
        Some("utf8mb4")
    );
    assert_eq!(
        values.get("sql-mode").map(String::as_str),
        Some("NO_ZERO_IN_DATE,NO_ENGINE_SUBSTITUTION")
    );
    assert!(!values.contains_key("--sql-mode=name"));
}

#[test]
fn pins_go_under_mysqld_and_options_are_set_once() {
    let pinned = insert_after_mysqld(STOCK, "# why\ncharacter_set_server = latin1\n");
    assert!(
        pinned.contains("[mysqld]\n# why\ncharacter_set_server = latin1\nport= 3306"),
        "{pinned}"
    );
    assert_eq!(
        server_option(&pinned, "character-set-server").as_deref(),
        Some("latin1")
    );
    let set = set_server_option(
        &format!("{STOCK}[server]\nbind-address = 0.0.0.0\n"),
        "bind-address",
        "127.0.0.1",
    );
    assert_eq!(set.matches("bind-address").count(), 1, "{set}");
    assert_eq!(
        server_option(&set, "bind_address").as_deref(),
        Some("127.0.0.1")
    );
}

#[test]
fn the_rehearsal_port_is_set_for_the_server_even_when_my_ini_names_none() {
    for source in [
        "[mysqld]\ndatadir=\"D:/xampp/mysql/data\"\n",
        "[client]\nport=3306\n\n[mysqld]\ndatadir=\"D:/xampp/mysql/data\"\n",
        "[client]\nport=3306\n",
    ] {
        let out = retarget(
            source,
            Path::new(r"D:\xampp"),
            &Target {
                mysql_dir: Path::new(r"D:\work\new"),
                data_dir: Path::new(r"D:\work\rehearsal\data"),
                tmp_dir: Path::new(r"D:\work\tmp"),
                port: 3307,
            },
        )
        .unwrap();
        assert_eq!(
            server_option(&out, "port").as_deref(),
            Some("3307"),
            "{source:?} -> {out}"
        );
        assert_eq!(
            with_groups(&out)
                .into_iter()
                .filter(|(server, l)| *server && option_name(l).as_deref() == Some("port"))
                .count(),
            1,
            "{out}"
        );
        assert!(
            !out.contains("3306"),
            "client tools reach the copy too: {out}"
        );
    }
}
