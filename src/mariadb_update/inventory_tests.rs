use super::*;

#[test]
fn shared_server_groups_are_checked_for_external_data_and_cluster_settings() {
    for group in [
        "[mysqld] # comment",
        "[client-server]",
        "[galera] ; comment",
    ] {
        let f = Fixture::new();
        f.write_ini(&format!(
            "{group}\ninnodb_data_home_dir=E:/external/data\nwsrep_on=ON\n"
        ));
        assert!(!data_outside_datadir(&f.root).is_empty(), "{group}");
        let text = std::fs::read_to_string(f.root.join("mysql/bin/my.ini")).unwrap();
        let parsed = parse_server_options(&text);
        assert!(
            parsed.options.iter().any(|(name, _)| name == "wsrep-on"),
            "{group}"
        );
    }
}

#[test]
fn external_innodb_tablespace_links_block_both_upgrade_modes() {
    let f = Fixture::new();
    std::fs::write(
        f.root.join("mysql/data/wp/orders.ISL"),
        b"E:/external/orders.ibd",
    )
    .unwrap();
    assert!(external_tablespace_blocker(&f.root)
        .unwrap()
        .contains("DATA DIRECTORY"));
    assert!(data_outside_datadir(&f.root)
        .iter()
        .any(|p| p.contains("orders.ISL")));
}

/// Audit 2026-11-06: a `.sym` database link was copied as a plain file, so
/// the linked data had no rollback copy.
#[test]
fn symbolic_database_links_block_both_upgrade_modes() {
    let f = Fixture::new();
    assert!(external_tablespace_blocker(&f.root).is_none());
    std::fs::write(f.root.join("mysql/data/shop.SYM"), b"E:\\dbs\\shop\\").unwrap();
    assert!(external_tablespace_blocker(&f.root)
        .unwrap()
        .contains("outside the data folder"));
    assert!(data_outside_datadir(&f.root)
        .iter()
        .any(|p| p.contains("shop.SYM")));
}

#[cfg(windows)]
#[test]
fn a_junctioned_database_folder_blocks_the_upgrade() {
    let f = Fixture::new();
    let outside = f.work.join("elsewhere-shop");
    std::fs::create_dir_all(&outside).unwrap();
    let link = f.root.join("mysql/data/shop");
    let made = std::process::Command::new("cmd.exe")
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(&outside)
        .output()
        .is_ok_and(|o| o.status.success());
    if !made {
        return; // This sandbox can't make junctions.
    }
    assert!(external_tablespace_blocker(&f.root)
        .unwrap()
        .contains("is a link"));
    let _ = std::fs::remove_dir(&link);
}

const BANNER: &str = r"X:\xampp\mysql\bin\mysqld.exe  Ver 10.4.32-MariaDB for Win64 on AMD64 (mariadb.org binary distribution)";

struct Fixture {
    root: PathBuf,
    work: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.root.parent().unwrap());
    }
}

impl Fixture {
    /// A stock-shaped XAMPP MariaDB folder: XAMPP's my.ini, one InnoDB and
    /// one MyISAM site database, and the extras XAMPP's mysql folder has.
    fn new() -> Self {
        let base = std::env::temp_dir().join(format!(
            "xampp-mariadb-check-{:016x}",
            rand::random::<u64>()
        ));
        let root = base.join("xampp");
        let work = base.join("work");
        for dir in [
            "mysql/bin",
            "mysql/data/mysql",
            "mysql/data/performance_schema",
            "mysql/data/wp",
            "mysql/data/legacy",
            "mysql/backup",
            "mysql/share",
            "mysql/data-staging-backup",
            "work",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::create_dir_all(&work).unwrap();
        for (file, bytes) in [
            ("mysql/data/wp/wp_posts.ibd", 4096),
            ("mysql/data/legacy/c.MYD", 2048),
            ("mysql/data/legacy/c.MYI", 1024),
            ("mysql/data/legacy/c.frm", 100),
            ("mysql/data/mysql/db.MAD", 512),
            ("mysql/data-staging-backup/x", 10),
            ("mysql/resetroot.bat", 1),
            ("mysql/README.md", 1),
        ] {
            std::fs::write(root.join(file), vec![0u8; bytes]).unwrap();
        }
        let fixture = Self { root, work };
        fixture.write_ini("");
        fixture
    }

    fn slash(&self) -> String {
        self.root.to_string_lossy().replace('\\', "/")
    }

    fn write_ini(&self, extra_server_lines: &str) {
        let r = self.slash();
        let ini = format!(
            "[client]\nport=3306\n[mysqld]\nport= 3306\nbasedir = \"{r}/mysql\"\ndatadir = \"{r}/mysql/data\"\nlog_error = \"mysql_error.log\"\nkey_buffer = 16M\n\
             sql_mode=NO_ZERO_IN_DATE,NO_ZERO_DATE,NO_ENGINE_SUBSTITUTION\nlog_bin_trust_function_creators = 1\n{extra_server_lines}\n\
             [mysqldump]\nmax_allowed_packet = 16M\n"
        );
        std::fs::write(self.root.join("mysql/bin/my.ini"), ini).unwrap();
    }

    fn service(&self, args: &str) -> Vec<ServiceInfo> {
        vec![
            ServiceInfo {
                name: "Apache2.4".into(),
                state: "RUNNING".into(),
                image_path: format!(
                    "\"{}\\apache\\bin\\httpd.exe\" -k runservice",
                    self.root.display()
                ),
            },
            ServiceInfo {
                name: "mysql".into(),
                state: "RUNNING".into(),
                image_path: format!(
                    "{}\\mysql\\bin\\mysqld.exe {args} mysql",
                    self.root.display()
                ),
            },
        ]
    }

    fn stock_service(&self) -> Vec<ServiceInfo> {
        // XAMPP's installer writes a lower-case, back-slashed defaults path.
        self.service(&format!(
            "--defaults-file={}\\mysql\\bin\\my.ini",
            self.root.display().to_string().to_lowercase()
        ))
    }

    fn inspect_with(&self, banner: Option<&str>, services: Option<&[ServiceInfo]>) -> CheckReport {
        inspect(
            &self.root,
            &self.work,
            banner,
            services,
            NaiveDate::from_ymd_opt(2026, 10, 31).unwrap(),
        )
    }

    fn inspect(&self) -> CheckReport {
        self.inspect_with(Some(BANNER), Some(&self.stock_service()))
    }
}

fn messages(report: &CheckReport, level: fn(&Level) -> bool) -> Vec<&str> {
    report
        .findings
        .iter()
        .filter(|f| level(&f.level))
        .map(|f| f.message.as_str())
        .collect()
}
fn blockers(report: &CheckReport) -> Vec<&str> {
    messages(report, |l| matches!(l, Level::Blocker))
}
fn warnings(report: &CheckReport) -> Vec<&str> {
    messages(report, |l| matches!(l, Level::Warning))
}

#[test]
fn stock_xampp_is_supported_and_end_of_life() {
    let f = Fixture::new();
    let report = f.inspect();
    assert!(report.update_supported, "{:?}", blockers(&report));
    assert_eq!(report.installed_version.as_deref(), Some("10.4.32"));
    assert!(matches!(
        report.support,
        Some(SupportStatus::EndOfLife { .. })
    ));
    assert!(warnings(&report)
        .iter()
        .any(|m| m.contains("stopped getting security fixes on 2024-06-18")));
    assert_eq!(
        report
            .targets
            .iter()
            .map(|t| t.line.as_str())
            .collect::<Vec<_>>(),
        ["10.11", "11.4", "11.8", "12.3"]
    );
    let service = report.service.as_ref().unwrap();
    assert_eq!(service.name, "mysql");
    assert!(service.uses_install_my_ini);
    assert_eq!(report.port, Some(3306));
    let data = report.data.as_ref().unwrap();
    assert_eq!(
        (
            data.databases,
            data.innodb_tables,
            data.myisam_tables,
            data.aria_tables
        ),
        (2, 1, 1, 1)
    );
    assert_eq!(data.non_innodb_bytes, 2048 + 1024 + 512);
    assert_eq!(
        report
            .extra_items
            .iter()
            .map(|i| i.name.as_str())
            .collect::<Vec<_>>(),
        ["data-staging-backup"]
    );
    assert!(report.leftovers.is_empty());
    assert!(report.latest_backup.is_none());
    assert!(
        !warnings(&report)
            .iter()
            .any(|m| m.contains("binary logging")),
        "log_bin_trust_function_creators is not binary logging"
    );
}

#[test]
fn mysql_and_unreadable_servers_are_refused() {
    let f = Fixture::new();
    let services = f.stock_service();
    let mysql = f.inspect_with(Some(r"C:\xampp\mysql\bin\mysqld.exe  Ver 5.5.27 for Win32 on x86 (MySQL Community Server (GPL))"), Some(&services));
    assert!(blockers(&mysql).iter().any(|m| m.contains("MySQL 5.5.27")));
    assert!(mysql.targets.is_empty());
    for banner in [None, Some("garbage")] {
        let report = f.inspect_with(banner, Some(&services));
        assert!(!report.update_supported);
        assert!(report.installed_version.is_none());
    }
}

#[test]
fn service_wiring_must_belong_to_this_install() {
    let f = Fixture::new();
    assert!(
        !f.inspect_with(Some(BANNER), None).update_supported,
        "services could not be listed"
    );
    let portable = f.inspect_with(Some(BANNER), Some(&[]));
    assert!(blockers(&portable)
        .iter()
        .any(|m| m.contains("Portable XAMPP")));
    let elsewhere = f.service("--defaults-file=\"C:\\Other\\my.ini\"");
    assert!(
        !f.inspect_with(Some(BANNER), Some(&elsewhere))
            .update_supported
    );
    let none = f.service("");
    let report = f.inspect_with(Some(BANNER), Some(&none));
    assert!(
        !report.update_supported,
        "without --defaults-file the server never reads mysql\\bin\\my.ini"
    );
    assert!(blockers(&report)
        .iter()
        .any(|m| m.contains("--defaults-file")));
    let quoted = f.service(&format!(
        "\"--defaults-file={}/mysql/bin/my.ini\"",
        f.slash()
    ));
    assert!(
        f.inspect_with(Some(BANNER), Some(&quoted))
            .service
            .unwrap()
            .uses_install_my_ini
    );
}

#[test]
fn unsupported_my_ini_setups_are_blocked() {
    let f = Fixture::new();
    for line in [
        "!include C:/other.cnf",
        "plugin-load-add = auth_ed25519",
        "plugin_load = x",
        "loose_file_key_management = ON",
        "innodb_encrypt_tables = ON",
        "wsrep_on = ON",
        "bind-address = db.local",
        "port = 0",
        "datadir = \"D:/elsewhere/data\"",
        "basedir = \"D:/elsewhere\"",
    ] {
        f.write_ini(line);
        assert!(!f.inspect().update_supported, "{line} should block");
    }
    f.write_ini("[mysqld-10.4]\nkey_buffer_size = 1M");
    assert!(!f.inspect().update_supported, "version-specific group");
    f.write_ini("log-bin = mysql-bin");
    let report = f.inspect();
    assert!(report.update_supported);
    assert!(warnings(&report)
        .iter()
        .any(|m| m.contains("binary logging")));
    f.write_ini("bind-address = 127.0.0.1\nport = 3307");
    assert_eq!(f.inspect().port, Some(3307));
    f.write_ini("datadir = data");
    assert!(
        f.inspect().update_supported,
        "a relative datadir resolves inside mysql"
    );
    std::fs::remove_file(f.root.join("mysql/bin/my.ini")).unwrap();
    assert!(!f.inspect().update_supported);
}

#[test]
fn earlier_update_folders_and_missing_data_are_reported() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.root.join("mysql-previous-10.4.32")).unwrap();
    let report = f.inspect();
    assert_eq!(report.leftovers, ["mysql-previous-10.4.32"]);
    assert!(warnings(&report)
        .iter()
        .any(|m| m.contains("mysql-previous-10.4.32")));
    std::fs::remove_dir_all(f.root.join("mysql/data")).unwrap();
    assert!(!f.inspect().update_supported);
}

#[test]
fn defaults_file_parsing() {
    assert_eq!(
        defaults_file(
            r"D:\xampp\mysql\bin\mysqld.exe --defaults-file=d:\xampp\mysql\bin\my.ini mysql"
        ),
        Some(PathBuf::from(r"d:\xampp\mysql\bin\my.ini"))
    );
    assert_eq!(
        defaults_file(r#""C:\X Y\mysqld.exe" "--defaults-file=C:\X Y\my.ini" mysql"#),
        Some(PathBuf::from(r"C:\X Y\my.ini"))
    );
    assert_eq!(defaults_file(r"C:\x\mysqld.exe mysql"), None);
    assert!(same_path(
        Path::new("d:/xampp/mysql/bin/my.ini"),
        Path::new(r"D:\XAMPP\mysql\bin\my.ini")
    ));
    assert!(!same_path(
        Path::new(r"D:\xampp\mysql"),
        Path::new(r"D:\xampp\mysql2")
    ));
}

/// An `.ibd` whose first page names tablespace `id` in both header fields.
fn ibd_with_space_id(id: u32) -> Vec<u8> {
    let mut page = vec![0u8; 16384];
    page[34..38].copy_from_slice(&id.to_be_bytes());
    page[38..42].copy_from_slice(&id.to_be_bytes());
    page
}

#[test]
fn ibd_files_sharing_a_tablespace_id_block_preparing() {
    let f = Fixture::new();
    assert!(
        blockers(&f.inspect()).is_empty(),
        "zero-filled files carry no ID"
    );
    for dir in ["blogdb2017", "crm"] {
        std::fs::create_dir_all(f.root.join("mysql/data").join(dir)).unwrap();
    }
    std::fs::write(
        f.root.join("mysql/data/blogdb2017/blog_options.ibd"),
        ibd_with_space_id(475),
    )
    .unwrap();
    std::fs::write(
        f.root.join("mysql/data/wp/wp_posts.ibd"),
        ibd_with_space_id(30),
    )
    .unwrap();
    assert!(blockers(&f.inspect()).is_empty(), "distinct IDs are fine");

    std::fs::write(
        f.root.join("mysql/data/crm/assessments.ibd"),
        ibd_with_space_id(475),
    )
    .unwrap();
    let report = f.inspect();
    let b = blockers(&report);
    assert_eq!(b.len(), 1, "{b:?}");
    assert!(
        b[0].contains(r"blogdb2017\blog_options.ibd and crm\assessments.ibd (ID 475)"),
        "{}",
        b[0]
    );
    assert!(b[0].contains("repair-tablespaces"), "{}", b[0]);
    assert_eq!(
        report.tablespace_clashes,
        [super::super::tablespaces::Clash {
            space_id: 475,
            files: vec![
                r"blogdb2017\blog_options.ibd".into(),
                r"crm\assessments.ibd".into()
            ],
        }]
    );
    assert!(!report.update_supported);
}

#[test]
fn innodb_and_aria_folders_outside_the_data_folder_are_reported() {
    let root = Path::new(r"D:\xampp");
    let ini = |text: &str| data_dirs_outside(&parse_server_options(text).options, root);
    // XAMPP's own layout, relative paths and subfolders of mysql\data are fine.
    assert!(ini("[mysqld]\ninnodb_data_home_dir=\"D:/xampp/mysql/data\"\ninnodb_log_group_home_dir=\"D:/xampp/mysql/data\"\n").is_empty());
    assert!(ini("[mysqld]\ninnodb_undo_directory=.\naria_log_dir_path=logs\n").is_empty());
    assert!(
        ini("[client]\ninnodb_data_home_dir=E:/ibdata\n").is_empty(),
        "not a server group"
    );
    let found = ini(
        "[mysqld]\ninnodb_data_home_dir=E:/ibdata\nloose-innodb_undo_directory=\"D:/xampp-undo\"\n",
    );
    assert_eq!(
        found,
        [
            "innodb_data_home_dir = \"E:/ibdata\"",
            "innodb_undo_directory = \"D:/xampp-undo\""
        ]
    );
    // Empty: innodb_data_file_path may name files anywhere.
    assert_eq!(ini("[mysqld]\ninnodb_data_home_dir=\n").len(), 1);
}

#[test]
fn a_my_ini_that_isnt_utf8_is_named_as_such() {
    let dir = std::env::temp_dir().join(format!("xampp-myini-enc-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let ini = dir.join("my.ini");
    assert!(read_my_ini(&ini)
        .unwrap_err()
        .to_string()
        .contains("missing"));
    std::fs::write(&ini, b"[mysqld]\n# D\xe9veloppement\nport=3306\n").unwrap();
    assert!(read_my_ini(&ini)
        .unwrap_err()
        .to_string()
        .contains("isn't UTF-8"));
    std::fs::write(&ini, "[mysqld]\nport=3306\n").unwrap();
    assert!(read_my_ini(&ini).is_ok());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_my_ini_without_an_error_log_blocks_before_the_server_is_stopped() {
    let f = Fixture::new();
    f.write_ini("");
    assert!(f.inspect().update_supported);
    // The fixture carries XAMPP's stock log_error line; take it out, or leave it empty or bare.
    let path = f.root.join("mysql/bin/my.ini");
    let text = std::fs::read_to_string(&path).unwrap();
    let without = text.replace("log_error = \"mysql_error.log\"\n", "");
    assert_ne!(text, without);
    for variant in [
        without.clone(),
        without.replace("[mysqld]\n", "[mysqld]\nlog-error\n"),
        without.replace("[mysqld]\n", "[mysqld]\nlog_error=\n"),
    ] {
        std::fs::write(&path, variant).unwrap();
        let report = f.inspect();
        assert!(!report.update_supported);
        assert!(
            blockers(&report).iter().any(|m| m.contains("error log")),
            "{:?}",
            blockers(&report)
        );
    }
}

/// Makes `link` a junction to `target`.
#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let made = crate::platform::command("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("mklink /J");
    assert!(made.status.success(), "junction fixture: {made:?}");
}

/// Pass 31 M1: a data folder that is itself a junction is refused before
/// anything is stopped; the copy that follows the stop would refuse it.
#[cfg(windows)]
#[test]
fn a_data_folder_that_is_a_junction_is_a_blocker_before_the_stop() {
    let f = Fixture::new();
    assert_eq!(external_tablespace_blocker(&f.root), None);
    let real = f.root.parent().unwrap().join("moved-data");
    std::fs::rename(f.root.join("mysql/data"), &real).unwrap();
    junction(&f.root.join("mysql").join("data"), &real);
    let reason = external_tablespace_blocker(&f.root).expect("the data junction is refused");
    assert!(reason.contains("junction or symbolic link"), "{reason}");
    assert!(reason.contains("data"), "{reason}");
    assert!(data_outside_datadir(&f.root)
        .iter()
        .any(|p| p.contains("junction")));
    std::fs::remove_dir(f.root.join("mysql/data")).unwrap();
}

/// Pass 31 L1: a `mysql` folder that is itself a junction would be renamed as
/// a link, moving the databases to the install's drive.
#[cfg(windows)]
#[test]
fn a_mysql_folder_that_is_a_junction_is_a_blocker() {
    let f = Fixture::new();
    let real = f.root.parent().unwrap().join("moved-mysql");
    std::fs::rename(f.root.join("mysql"), &real).unwrap();
    junction(&f.root.join("mysql"), &real);
    let reason = external_tablespace_blocker(&f.root).expect("the mysql junction is refused");
    assert!(reason.contains("junction or symbolic link"), "{reason}");
    std::fs::remove_dir(f.root.join("mysql")).unwrap();
}
