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
        &Target { mysql_dir: Path::new(r"D:\work\new"), data_dir: Path::new(r"D:\work\rehearsal\data"), tmp_dir: Path::new(r"D:\work\tmp"), port: 3307 },
    )
    .unwrap();
    assert!(!out.to_ascii_lowercase().contains("d:/xampp"), "{out}");
    assert!(out.contains("basedir=\"D:/work/new\""), "{out}");
    assert!(out.contains("plugin_dir=\"D:/work/new/lib/plugin/\""), "{out}");
    assert!(out.contains("innodb_data_home_dir=\"D:/work/rehearsal/data\""), "data before mysql: {out}");
    assert!(out.contains("tmpdir=\"D:/work/tmp\""), "{out}");
    assert_eq!(server_option(&out, "datadir").as_deref(), Some("D:/work/rehearsal/data"));
    assert_eq!(out.matches("port = 3307").count(), 2, "{out}");
    assert_eq!(server_option(&out, "bind-address").as_deref(), Some("127.0.0.1"));
}

#[test]
fn retarget_refuses_paths_it_cannot_map_but_not_lookalikes() {
    let target = Target { mysql_dir: Path::new(r"D:\xampp-work\new"), data_dir: Path::new(r"D:\xampp-work\data"), tmp_dir: Path::new(r"D:\xampp-work\tmp"), port: 3307 };
    // A work folder whose name starts with the install's is not the install.
    retarget(STOCK, Path::new(r"D:\xampp"), &target).unwrap();
    let elsewhere = format!("{STOCK}[mysqld]\ngeneral_log_file = \"D:/xampp/logs/general.log\"\n");
    let err = retarget(&elsewhere, Path::new(r"D:\xampp"), &target).unwrap_err().to_string();
    assert!(err.contains("still names the install"), "{err}");
    // A commented-out reference is fine.
    retarget(&format!("{STOCK}# old = D:/xampp/x\n"), Path::new(r"D:\xampp"), &target).unwrap();
    // The current server's own folder as the target (its baseline run): its
    // paths stay, other install paths are still refused.
    let own = Target { mysql_dir: Path::new(r"D:\xampp\mysql"), data_dir: Path::new(r"D:\work\data"), tmp_dir: Path::new(r"D:\work\tmp"), port: 3307 };
    let out = retarget(STOCK, Path::new(r"D:\xampp"), &own).unwrap();
    assert!(out.contains("plugin_dir=\"D:/xampp/mysql/lib/plugin/\"") && !out.contains("D:/xampp/mysql/data"), "{out}");
    assert!(retarget(&elsewhere, Path::new(r"D:\xampp"), &own).is_err());
}

#[test]
fn rehearsal_log_error_outside_data_is_pinned() {
    let text = "[mysqld]\nlog_error = \"D:/prod/mysql/data/err.log\"\n";
    let data = Path::new(r"D:\work\rehearsal\data");
    let out = pin_rehearsal_log_error(text, data);
    assert_eq!(server_option(&out, "log_error").as_deref(), Some("mysql_error.log"));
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
            Complaint::Prefix { short: "key-buffer".into(), full: "key_buffer_size".into() },
            Complaint::Removed("innodb-log-files-in-group".into()),
            Complaint::Unknown("bogus-xyz".into()),
        ]
    );
}

#[test]
fn fixes_touch_only_server_groups() {
    let mut changes = Vec::new();
    let text = format!("{STOCK}[mysqld]\nloose_innodb_log_files_in_group = 2\nbogus_xyz=1\n");
    let text = apply(&text, &Complaint::Prefix { short: "key-buffer".into(), full: "key_buffer_size".into() }, "11.8.9", &mut changes).unwrap();
    assert!(text.contains("key_buffer_size = 16M"), "{text}");
    assert!(text.contains("[myisamchk]\nkey_buffer = 20M"), "other tools' groups are left alone: {text}");
    let text = apply(&text, &Complaint::Removed("innodb-log-files-in-group".into()), "11.8.9", &mut changes).unwrap();
    assert!(text.contains("# xampp-toolbox: removed in MariaDB 11.8.9 (was: loose_innodb_log_files_in_group = 2)"), "{text}");
    let text = apply(&text, &Complaint::Unknown("bogus-xyz".into()), "11.8.9", &mut changes).unwrap();
    assert!(text.contains("# xampp-toolbox: not accepted by MariaDB 11.8.9 (was: bogus_xyz=1)"), "{text}");
    assert!(apply(&text, &Complaint::Unknown("not-set-anywhere".into()), "11.8.9", &mut changes).is_none());
    assert_eq!(changes.iter().map(|c| c.kind.clone()).collect::<Vec<_>>(), [ChangeKind::Renamed, ChangeKind::Removed, ChangeKind::Removed]);
    assert_eq!(server_option(&text, "key_buffer_size").as_deref(), Some("16M"));
    assert!(server_option(&text, "bogus_xyz").is_none());
}

#[test]
fn effective_values_come_from_the_variable_table() {
    let help = "Usage: ...\n  --sql-mode=name  Sets the sql mode\n\nVariables (--variable-name=value)\nand boolean options {FALSE|TRUE}  Value (after reading options)\n\
        ------------------------------------------------------------ -------------\n\
        character-set-server                                         utf8mb4\nsql-mode                                                     NO_ZERO_IN_DATE,NO_ENGINE_SUBSTITUTION\n";
    let values = effective_values(help);
    assert_eq!(values.get("character-set-server").map(String::as_str), Some("utf8mb4"));
    assert_eq!(values.get("sql-mode").map(String::as_str), Some("NO_ZERO_IN_DATE,NO_ENGINE_SUBSTITUTION"));
    assert!(!values.contains_key("--sql-mode=name"));
}

#[test]
fn pins_go_under_mysqld_and_options_are_set_once() {
    let pinned = insert_after_mysqld(STOCK, "# why\ncharacter_set_server = latin1\n");
    assert!(pinned.contains("[mysqld]\n# why\ncharacter_set_server = latin1\nport= 3306"), "{pinned}");
    assert_eq!(server_option(&pinned, "character-set-server").as_deref(), Some("latin1"));
    let set = set_server_option(&format!("{STOCK}[server]\nbind-address = 0.0.0.0\n"), "bind-address", "127.0.0.1");
    assert_eq!(set.matches("bind-address").count(), 1, "{set}");
    assert_eq!(server_option(&set, "bind_address").as_deref(), Some("127.0.0.1"));
}
