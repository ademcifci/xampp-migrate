#[cfg(not(target_os = "windows"))]
compile_error!("xampp-toolbox supports Windows only");

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
mod cli_logs;
use std::path::{Path, PathBuf};

use xampp_toolbox::apache_smoke::apache_smoke_test;
use xampp_toolbox::audit::{run_audit, write_audit_report};
use xampp_toolbox::backup::{
    explicit_or_latest_backup, run_backup, BackupOptions, LatestBackupPolicy,
};
use xampp_toolbox::config_pack::{build_config_package, ConfigPackageOptions};
use xampp_toolbox::cutover::{
    build_plan, execute_cutover, list_production_service_registrations, run_backup_services,
    run_gates, CutoverOptions,
};
use xampp_toolbox::cutover_wizard::{
    confirm_service_registrations, ensure_session, list_step_descriptions, parse_step_id,
    production_reads_allowed, production_writes_allowed, repair_candidates, run_step_with_options,
    stage_corrupt_db_actions, start_session, write_default_profile, CorruptDbAction,
    CorruptDbActionEntry, RunStepOptions, WizardContext,
};
use xampp_toolbox::discover::{discover, is_probable_xampp, COMMON_ROOTS};
use xampp_toolbox::isolate::{run_isolate, run_validate};
use xampp_toolbox::phase::Phase;
use xampp_toolbox::plan::MigrationPlan;
use xampp_toolbox::prepare::{run_prepare, PrepareOptions};
use xampp_toolbox::rehearse::{run_rehearsal, RehearseOptions};
use xampp_toolbox::release::load_known_releases;
use xampp_toolbox::release_discovery::{fetch_available_versions, pin_version_expecting};
use xampp_toolbox::stage::{run_stage, staged_xampp_root, StageOptions};
use xampp_toolbox::test_db::{
    import_backup_sql, init_test_database, start_test_database, stop_test_database,
};
use xampp_toolbox::verify::verify_backup;
use xampp_toolbox::wordpress::{blocked_from_plan, scan_wordpress_sites};
use xampp_toolbox::wordpress_rollout::{
    configure_site_db, load_catalog, prepare_rollout_http, rollout_readiness,
};

#[derive(Parser)]
#[command(
    name = "xampp-toolbox",
    version,
    about = "Guided XAMPP backup and migration assistant for Windows"
)]
struct Cli {
    /// XAMPP installation root (default: auto-detect)
    #[arg(long, global = true)]
    xampp_root: Option<PathBuf>,

    /// Workspace for backups, reports, and staged installs (default: %LOCALAPPDATA%\xampp-toolbox-work, or %ProgramData%\xampp-toolbox-work\<your SID> when that path isn't plain ASCII)
    #[arg(long, global = true)]
    work_root: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

impl Cli {
    fn resolved_work_root(&self) -> PathBuf {
        self.work_root
            .clone()
            .unwrap_or_else(xampp_toolbox::default_work_root)
    }
}

#[derive(Subcommand)]
enum Commands {
    /// List workflow phases (read-only)
    Phases,
    /// Auto-detect XAMPP and print JSON
    Detect,
    /// Read-only audit; writes report under work_root/reports
    Audit,
    /// Create migration-plan.json from current install
    Plan,
    /// Logical DB export + file copy (excludes mysql/data)
    Backup {
        #[arg(long)]
        skip_file_copy: bool,
        /// Only these databases (default: all visible user DBs)
        #[arg(long)]
        database: Vec<String>,
        #[arg(long)]
        exclude_database: Vec<String>,
        /// Exit 0 even if one or more database exports failed (default:
        /// exit 2, matching audit/verify, so a failed export can't silently
        /// flow into stage/cutover unnoticed)
        #[arg(long)]
        allow_partial: bool,
        /// Also back up Mailpit's messages (mailpit\data\mailpit.db*).
        /// Left out by default; Mailpit must be stopped
        #[arg(long)]
        include_mailpit_messages: bool,
    },
    /// Verify an existing backup folder (or latest under work_root). Reads
    /// and hashes every backed-up file (slow on a large install); pass
    /// --quick to compare paths, sizes and modification times with the last
    /// full verification instead.
    Verify {
        #[arg(long)]
        backup_path: Option<PathBuf>,
        #[arg(long)]
        quick: bool,
    },
    /// Download (or verify) official XAMPP ZIP and extract under work_root/staged
    Stage {
        #[arg(long, default_value = "8.2.12")]
        version: String,
        #[arg(long)]
        archive_path: Option<PathBuf>,
        #[arg(long)]
        backup_path: Option<PathBuf>,
        #[arg(long)]
        skip_backup_check: bool,
        /// Allow staging when backup verification reports partial/failed DB exports
        #[arg(long)]
        allow_partial_backup: bool,
        /// Remove an existing staged/xampp-{version} directory and re-extract
        #[arg(long)]
        force: bool,
    },
    /// Read-only compare existing install vs staged tree
    Prepare {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
        #[arg(long)]
        backup_path: Option<PathBuf>,
    },
    /// Write path-rewritten config package from staged defaults (does not install)
    ConfigPackage {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
        /// Final XAMPP path after cutover (default: detected or --xampp-root production root)
        #[arg(long)]
        target_root: Option<String>,
    },
    /// Isolated test stack on staged XAMPP (ports 8080 / 3307)
    Test {
        #[command(subcommand)]
        command: TestCommands,
    },
    /// Scan WordPress sites under staged (or live) htdocs
    Wordpress {
        #[command(subcommand)]
        command: WordpressCommands,
    },
    /// Read-only cutover rehearsal checklist (no system changes)
    Rehearse {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
        /// Where production is moved during cutover (default: sibling `{xampp}-original` on same drive)
        #[arg(long)]
        rollback_root: Option<PathBuf>,
    },
    /// Cutover planning, gates, and safe pre-cutover actions
    Cutover {
        #[command(subcommand)]
        command: CutoverCommands,
    },
    /// List or pin XAMPP Windows versions available to stage
    Release {
        #[command(subcommand)]
        command: ReleaseCommands,
    },
    /// Register Apache and MariaDB as Windows services (like the XAMPP
    /// Control Panel's Service boxes), or remove the ones Toolbox created
    Services {
        #[command(subcommand)]
        command: ServicesCommands,
    },
    /// Update PHP only (replace the php folder; Apache and MariaDB stay)
    Php {
        #[command(subcommand)]
        command: PhpCommands,
    },
    /// Tomcat: read-only check (Java, service, AJP, web apps, what an update
    /// could offer) and Apache's releases (list, pin)
    Tomcat {
        #[command(subcommand)]
        command: TomcatCommands,
    },
    /// Mailpit in place of Mercury for test mail: check, releases, set up,
    /// start, stop, Start with Windows, switch back, remove, recover
    Mailpit {
        #[command(subcommand)]
        command: MailpitCommands,
    },
    /// Inspect and control this XAMPP installation's servers
    Servers {
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        command: Option<ServersCommands>,
    },
    /// Read configured server logs without starting servers or querying databases
    Logs {
        #[command(subcommand)]
        command: cli_logs::Commands,
    },
    /// Update MariaDB only (replace the mysql folder; Apache and PHP stay)
    #[command(name = "mariadb")]
    MariaDb {
        #[command(subcommand)]
        command: MariaDbCommands,
    },
    /// FileZilla Server, Mercury and Tomcat: check them, turn one off (stop it,
    /// disable its service, stop the Control Panel starting it) or back on
    Other {
        #[command(subcommand)]
        command: OtherCommands,
    },
    /// FileZilla Server: a guided move from XAMPP's 0.9 to 1.x (the app never
    /// downloads, installs or configures 1.x): check, save a settings copy,
    /// print the guide, check the result
    #[command(name = "filezilla")]
    FileZilla {
        #[command(subcommand)]
        command: FileZillaCommands,
    },
    /// Read the databases of the install a rollback moved aside, from a copy
    /// in the work folder (the moved-aside folder is only read)
    RecoveryCopy {
        #[command(subcommand)]
        command: RecoveryCopyCommands,
    },
    /// Inspect phpMyAdmin independently of PHP and MariaDB
    #[command(name = "phpmyadmin")]
    PhpMyAdmin {
        #[command(subcommand)]
        command: PhpMyAdminCommands,
    },
    /// Local HTTPS: a certificate browsers trust for https://localhost and
    /// the install's local site names
    Https {
        #[command(subcommand)]
        command: HttpsCommands,
    },
    /// Local domains: serve a folder at a name of its own (mysite.test)
    Sites {
        #[command(subcommand)]
        command: SitesCommands,
    },
}

#[derive(Subcommand)]
enum ServersCommands {
    Start { module: String },
    Stop { module: String },
    Restart { module: String },
}

#[derive(Subcommand)]
enum SitesCommands {
    /// Read-only: the local domains this app set up
    List,
    /// Read-only: what adding a site would mean
    Check {
        #[arg(long)]
        domain: String,
        #[arg(long)]
        folder: PathBuf,
        #[arg(long)]
        https: bool,
        #[arg(long)]
        hosts_file: Option<PathBuf>,
        /// Allow a folder outside htdocs (still under the XAMPP root)
        #[arg(long)]
        allow_outside_htdocs: bool,
    },
    /// Serve --folder at --domain: virtual hosts, a hosts-file entry, and
    /// with --https a certificate that covers it (Local HTTPS)
    Add {
        #[arg(long)]
        domain: String,
        #[arg(long)]
        folder: PathBuf,
        #[arg(long)]
        https: bool,
        /// Serve this site to this computer only. The default, like stock
        /// XAMPP: open to the network inside htdocs, this computer only
        /// for a folder outside it
        #[arg(long, conflicts_with = "allow_network")]
        local_only: bool,
        /// Let other devices on the network open this site (needed to open
        /// a folder outside htdocs)
        #[arg(long)]
        allow_network: bool,
        /// With --https, when Local HTTPS hasn't made a certificate yet:
        /// trust it for every account (administrator)
        #[arg(long)]
        all_users: bool,
        /// With --https: don't ask Windows to trust the certificate
        #[arg(long)]
        no_trust: bool,
        /// Write this hosts file instead of Windows' own (testing)
        #[arg(long)]
        hosts_file: Option<PathBuf>,
        /// Required. On a real install also needs
        /// XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1 and administrator rights.
        #[arg(long)]
        approve: bool,
        /// Required: the XAMPP folder, typed again to confirm
        #[arg(long)]
        confirm_root: String,
        /// Allow a folder outside htdocs (still under the XAMPP root)
        #[arg(long)]
        allow_outside_htdocs: bool,
    },
    /// Take a local domain out again (the folder isn't touched)
    Remove {
        domain: String,
        #[arg(long)]
        hosts_file: Option<PathBuf>,
        #[arg(long)]
        approve: bool,
        /// Required: the XAMPP folder, typed again to confirm
        #[arg(long)]
        confirm_root: String,
    },
}

#[derive(Subcommand)]
enum HttpsCommands {
    /// Read-only: HTTPS virtual hosts, their certificates, and the names
    /// a certificate could cover
    Status,
    /// Make a certificate for the names, point the HTTPS virtual hosts they
    /// cover at it, restart Apache, and ask Windows to trust it
    Apply {
        /// Names to cover (repeat); default: localhost, *.localhost,
        /// 127.0.0.1, ::1 and the local-looking names of the virtual hosts
        #[arg(long = "name")]
        names: Vec<String>,
        /// Trust it for every account on this computer (administrator)
        /// instead of only yours
        #[arg(long)]
        all_users: bool,
        /// Don't ask Windows to trust it (do it later with `https trust`)
        #[arg(long)]
        no_trust: bool,
        /// Required. On a real install (not a test instance) also needs
        /// XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1 and administrator rights.
        #[arg(long)]
        approve: bool,
        /// Required: the XAMPP folder, typed again to confirm
        #[arg(long)]
        confirm_root: String,
    },
    /// Ask Windows (again) to trust the current certificate
    Trust {
        #[arg(long)]
        all_users: bool,
    },
    /// Put the previous HTTPS settings back, restart Apache, and remove the
    /// certificate and its trust
    Remove {
        #[arg(long)]
        approve: bool,
        /// Required: the XAMPP folder, typed again to confirm
        #[arg(long)]
        confirm_root: String,
    },
}

#[derive(Subcommand)]
enum RecoveryCopyCommands {
    /// Copy the moved-aside mysql folder into the work folder (first time
    /// only) and start it on 127.0.0.1. Root password of the moved-aside
    /// install, if set, from XAMPP_TOOLBOX_DB_PASSWORD.
    Start {
        /// The moved-aside install (default: the one the last Rollback
        /// production recorded)
        #[arg(long)]
        from: Option<PathBuf>,
        #[arg(long, default_value_t = xampp_toolbox::recovery_copy::DEFAULT_PORT)]
        port: u16,
    },
    /// Export databases from the running copy, one SQL file each, under
    /// recovery-copy-exports in the work folder
    Export {
        /// Database to export (repeat); default: every non-system database
        #[arg(long = "database")]
        databases: Vec<String>,
    },
    /// Stop the copy's MariaDB (the copy is kept)
    Stop,
    /// Stop it and delete the copy (exports are kept)
    Remove,
}

#[derive(Subcommand)]
enum MariaDbCommands {
    /// Read-only check: version, support dates, service, my.ini and data folder.
    /// Doesn't connect to the database.
    Check,
    /// List supported long-term lines and pins, or pin a release
    Release {
        #[command(subcommand)]
        command: MariaDbReleaseCommands,
    },
    /// Download (if needed), verify and extract a pinned MariaDB release into
    /// the work folder. Production is not touched.
    Download {
        /// Version (10.11.19) or line (10.11) of a pinned release
        version: String,
    },
    /// Build the new MariaDB folder and rehearse the upgrade on a copy of the
    /// data taken with the running server's own mariabackup. The install's
    /// files are only read. Root password, if set, from XAMPP_TOOLBOX_DB_PASSWORD.
    Prepare {
        /// Version (10.11.19) or line (10.11) of a pinned release
        version: String,
        /// Port for the rehearsal server (default 3307, or the next free
        /// port when this install's MariaDB uses 3307)
        #[arg(long)]
        rehearsal_port: Option<u16>,
        /// Keep the rehearsal's full copy of the data in the work folder
        #[arg(long)]
        keep_rehearsal: bool,
    },
    /// Install a prepared release: SQL backup, slow shutdown, copy the data,
    /// swap the mysql folder, start, mariadb-upgrade, restart, verify. Rolls
    /// back on failure unless --no-auto-rollback. On a real install also needs
    /// XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1 and administrator rights.
    Switch {
        version: String,
        #[arg(long)]
        approve: bool,
        /// The XAMPP folder, typed again
        #[arg(long)]
        confirm_root: String,
        #[arg(long)]
        no_auto_rollback: bool,
    },
    /// Put the previous MariaDB and its original data back (after a switch,
    /// or to recover an interrupted one). Writes since the switch are lost.
    Rollback {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
        /// First dump every database from the new server into the work
        /// folder's reports
        #[arg(long)]
        dump_first: bool,
    },
    /// End a finished update; --delete-old deletes the previous (or failed)
    /// MariaDB folder, which ends the rollback window. On a real install that
    /// also needs --approve and XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1.
    /// Before deleting it checks the live server's version and table count;
    /// a root password, if set, comes from XAMPP_TOOLBOX_DB_PASSWORD.
    Finalize {
        #[arg(long)]
        delete_old: bool,
        #[arg(long)]
        confirm_root: Option<String>,
        #[arg(long)]
        approve: bool,
        /// After a rollback in which the new MariaDB ran: delete its folder
        /// even though it may hold writes the restored server lacks
        #[arg(long)]
        discard_newer_writes: bool,
    },
    /// Show the update journal, retained folders and prepared releases
    Status,
    /// InnoDB files that share a tablespace ID (they stop preparing): show
    /// what the server uses each one for and, with --approve, repair the
    /// others. Copies every file to the work folder first. Re-importing
    /// restarts MariaDB once; on a real install that also needs
    /// XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1 and administrator rights.
    /// Root password, if set, from XAMPP_TOOLBOX_DB_PASSWORD.
    RepairTablespaces {
        #[arg(long)]
        approve: bool,
        /// The XAMPP folder, typed again (with --approve)
        #[arg(long)]
        confirm_root: Option<String>,
    },
    /// After a tablespace repair stopped part-way: put its files back and
    /// start MariaDB. Needs --approve, the folder typed again and
    /// XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1 on a real install.
    RecoverTablespaces {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    /// Start or stop a test instance's MariaDB (--xampp-root is the instance;
    /// add one with `php test-instance create --db-port`)
    TestInstance {
        #[command(subcommand)]
        command: MariaDbTestInstanceCommands,
    },
}

#[derive(Subcommand)]
enum MariaDbTestInstanceCommands {
    Start,
    /// Clean shutdown (root password, if set, from XAMPP_TOOLBOX_DB_PASSWORD)
    Stop,
}

#[derive(Subcommand)]
enum MariaDbReleaseCommands {
    /// Supported long-term lines with their pins; --online adds each line's
    /// newest release and refreshes the support dates from mariadb.org
    List {
        #[arg(long)]
        online: bool,
    },
    /// Download a line's newest release (10.11) or a version (10.11.19), check
    /// it against both SHA-256 hashes mariadb.org publishes, and pin it
    Pin {
        version: String,
        /// Write the pin to known-mariadb-releases.json (without this, only
        /// downloads and verifies)
        #[arg(long)]
        approve: bool,
    },
}

#[derive(Subcommand)]
enum PhpMyAdminCommands {
    /// Read-only configuration, alias and website PHP compatibility check
    Check,
    /// List published releases (recorded offline by default)
    Release {
        #[command(subcommand)]
        command: PhpMyAdminReleaseCommands,
    },
    /// Verify and extract a pinned release into the work folder only
    Download { version: String },
    /// Verify an archived release as a comparison baseline, never an update pin
    Baseline {
        version: String,
        #[arg(long)]
        offline: bool,
    },
    /// Render a prepared release's login page/assets on isolated Apache (no database credentials)
    WebCheck {
        version: String,
        #[arg(long, default_value_t = 8189)]
        port: u16,
    },
    /// Check configuration-storage SELECT access (optional root password via XAMPP_TOOLBOX_DB_PASSWORD)
    StorageCheck { version: String },
    /// Grant storage access or resume its pending repair (root password via XAMPP_TOOLBOX_DB_PASSWORD)
    StorageRepair {
        version: String,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
        /// Also approve stopping MariaDB, backing up data and repairing mysql.db offline
        #[arg(long)]
        allow_offline_repair: bool,
    },
    /// Read the storage repair record without connecting to MariaDB; uses its recorded install when --xampp-root is absent
    StorageStatus,
    /// Create only missing storage tables from the pinned release (never ALTER or GRANT)
    CreateMissingTables {
        version: String,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    /// End an interrupted or failed storage repair without repairing: put the
    /// verified backup back, start MariaDB (root password via XAMPP_TOOLBOX_DB_PASSWORD)
    StorageRecover {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    /// Validate preserved configuration, storage and login before switching
    Validate {
        version: String,
        #[arg(long, default_value_t = 8189)]
        port: u16,
        #[arg(long)]
        allow_skipped_login: bool,
        #[arg(long)]
        acknowledge_schema_change: bool,
    },
    /// Install an exactly validated preparation (no service restart)
    Switch {
        version: String,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
        #[arg(long)]
        no_auto_rollback: bool,
    },
    /// Restore the previous copy, including recovery after an interrupted rename
    Rollback {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    /// Recover an interrupted update by restoring the previous copy
    Recover {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    /// Archive a finished update; deleting the retained copy requires write approval
    Finalize {
        #[arg(long)]
        delete_old: bool,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: Option<String>,
    },
    /// Show recovery state and preparations whose validation is still current
    Status,
    /// Create a credential-free test instance from copied programs and verified original phpMyAdmin
    TestInstanceCreate {
        destination: PathBuf,
        #[arg(long, default_value_t = 8088)]
        port: u16,
        #[arg(long, default_value_t = 3307)]
        db_port: u16,
    },
    /// Prepare files for review in the work folder; runtime validation is still required
    Prepare {
        version: String,
        #[arg(long)]
        offline: bool,
        #[arg(long, value_enum)]
        fix: Vec<PhpMyAdminFix>,
        #[arg(long)]
        allow_unsupported_php: bool,
    },
}

#[derive(Clone, clap::ValueEnum)]
enum PhpMyAdminFix {
    CookieSecret,
    CookieAuth,
    RetiredSettings,
}

#[derive(Subcommand)]
enum PhpMyAdminReleaseCommands {
    List {
        #[arg(long)]
        online: bool,
    },
    /// Verify the archive against both published hashes; --approve records trust
    Pin {
        version: String,
        #[arg(long)]
        approve: bool,
    },
}

#[derive(Subcommand)]
enum FileZillaCommands {
    /// Read-only: FileZilla 0.9 (version, services, settings summary), any
    /// FileZilla Server 1.x service, and what answers on the FTP port
    Check {
        /// Print JSON instead of readable text
        #[arg(long)]
        json: bool,
    },
    /// Copy 0.9's settings file into a private folder in the work folder
    /// (it holds password hashes); reads the install, never overwrites
    SaveSettings,
    /// Print the numbered steps for moving to FileZilla Server 1.x
    Guide,
    /// Check the move: exit 0 when 1.x answers and 0.9 is off, 2 otherwise
    Verify,
}

#[derive(Subcommand)]
enum OtherCommands {
    /// Read-only: each detected component's version, support status, Windows
    /// services (start type, running), programs started from the Control
    /// Panel and its Autostart setting
    Check {
        /// filezilla, mercury, tomcat or mailpit (default: every one that is installed)
        #[arg(long)]
        component: Option<String>,
        /// Print JSON instead of readable text
        #[arg(long)]
        json: bool,
    },
    /// Stop a component, set its Windows service to Disabled and clear its
    /// Control Panel Autostart flag. Nothing is deleted. Needs administrator
    /// rights and XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1. Repeat it to finish
    /// an interrupted run.
    TurnOff {
        /// filezilla, mercury, tomcat or mailpit
        component: String,
        /// Required
        #[arg(long)]
        approve: bool,
        /// The XAMPP folder, typed again
        #[arg(long)]
        confirm_root: String,
    },
    /// Put back what turn-off recorded: start type, running state, Autostart
    TurnOn {
        /// filezilla, mercury, tomcat or mailpit
        component: String,
        /// Required
        #[arg(long)]
        approve: bool,
        /// The XAMPP folder, typed again
        #[arg(long)]
        confirm_root: String,
    },
}

#[derive(Subcommand)]
enum TomcatCommands {
    /// Read-only: the installed Tomcat, the Java it will run on (Control Panel
    /// start and service), AJP, your own web apps, and which versions an
    /// update could offer or must refuse
    Check {
        /// Print JSON instead of readable text
        #[arg(long)]
        json: bool,
    },
    /// List or pin Tomcat releases from Apache
    Release {
        #[command(subcommand)]
        command: TomcatReleaseCommands,
    },
    /// Build the new Tomcat from a pinned release (conf, own web apps and
    /// XAMPP's scripts carried), check it with configtest and a test copy on
    /// free ports. Writes only to the work folder.
    Prepare {
        /// A pinned version (9.0.124) or line (9.0)
        version: String,
        /// Also start your own web apps in the test copy (they may connect
        /// to your databases)
        #[arg(long)]
        deploy_own_apps: bool,
    },
    /// Install a prepared Tomcat: the current folder is kept as
    /// tomcat-previous-<version>, the service (if any) is repointed on a line
    /// change, and the pages are checked; a failed check rolls back
    Switch {
        /// A prepared version (9.0.124)
        version: String,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
        /// Tomcat 10 and newer use jakarta: your javax web apps are converted
        /// when Tomcat starts and some may not work
        #[arg(long)]
        accept_javax_conversion: bool,
        /// On a failed check, stop and leave the journal open instead of
        /// rolling back
        #[arg(long)]
        no_auto_rollback: bool,
    },
    /// Put the previous Tomcat back after a switch (finished or not); also
    /// how an interrupted switch is recovered
    Rollback {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    /// Finish an interrupted update: a switched one is kept (the service is
    /// started if it should run), any other is rolled back
    Recover {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    /// Archive a finished update; deleting the previous Tomcat folder needs
    /// --delete-old with the folder typed again
    Finalize {
        #[arg(long)]
        delete_old: bool,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: Option<String>,
    },
    /// Show the update in progress, if any, and the prepared versions
    Status,
}

#[derive(Subcommand)]
enum TomcatReleaseCommands {
    /// Show pinned Tomcat releases, or the releases Apache lists now
    List {
        #[arg(long)]
        online: bool,
    },
    /// Download a version (9.0.124), check it against the SHA-512 Apache
    /// publishes, and pin it
    Pin {
        version: String,
        /// Write the pin to known-tomcat-releases.json (without this, only
        /// downloads and verifies)
        #[arg(long)]
        approve: bool,
    },
}

#[derive(Subcommand)]
enum MailpitCommands {
    /// Read-only: whether Mailpit is set up and running, who holds ports 25
    /// and 8025, the Start with Windows task, Mercury, and where PHP sends mail
    Check {
        /// Print JSON instead of readable text
        #[arg(long)]
        json: bool,
    },
    /// List or pin Mailpit releases from GitHub
    Release {
        #[command(subcommand)]
        command: MailpitReleaseCommands,
    },
    /// Set up Mailpit in place of Mercury for test mail: Mercury is turned off
    /// (nothing is deleted), Mailpit is installed from a pinned release and
    /// started on 127.0.0.1:25 (mail) and 127.0.0.1:8025 (web page), and a
    /// test message is sent. Any failure puts everything back.
    Setup {
        /// A pinned version, such as 1.34.0
        version: String,
        #[arg(long)]
        approve: bool,
        /// The XAMPP folder, typed again
        #[arg(long)]
        confirm_root: String,
        /// Also register the Start with Windows task (needs administrator
        /// rights)
        #[arg(long)]
        start_with_windows: bool,
        /// Also send a test message through PHP's own mail()
        #[arg(long)]
        php_test: bool,
        /// On a failed step, stop and leave the journal open instead of
        /// rolling back
        #[arg(long)]
        no_auto_rollback: bool,
        /// Tests only: Mailpit's mail port (needs XAMPP_TOOLBOX_MAILPIT_TEST_PORTS=1)
        #[arg(long, hide = true)]
        test_smtp_port: Option<u16>,
        /// Tests only: Mailpit's web port (needs XAMPP_TOOLBOX_MAILPIT_TEST_PORTS=1)
        #[arg(long, hide = true)]
        test_http_port: Option<u16>,
    },
    /// Start Mailpit (through its task when it has one, otherwise detached)
    Start,
    /// Stop Mailpit: only the program at this install's mailpit\mailpit.exe
    Stop,
    /// Turn Start with Windows on or off
    Task {
        #[command(subcommand)]
        command: MailpitTaskCommands,
    },
    /// Stop Mailpit, remove its task and turn Mercury back on. Mailpit and its
    /// messages are kept.
    SwitchBack {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    /// Delete Mailpit's files and the two .bat files (only what mailpit.json
    /// lists as this app's own)
    Remove {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    /// Finish an interrupted set up (rolled back), switch back or remove
    /// (carried through)
    Recover {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    /// Update Mailpit to a newer pinned release: the old one is stopped and
    /// kept in mailpit-previous-<version>, the messages and logs are moved to
    /// the new one, it is started again if it was running, and any failure
    /// puts the old one back
    Update {
        /// A pinned version, such as 1.35.0
        version: String,
        #[arg(long)]
        approve: bool,
        /// The XAMPP folder, typed again
        #[arg(long)]
        confirm_root: String,
        /// On a failed step, stop and leave the journal open instead of
        /// rolling back
        #[arg(long)]
        no_auto_rollback: bool,
        /// Tests only: accept the version Mailpit already has (needs
        /// XAMPP_TOOLBOX_MAILPIT_TEST_PORTS=1)
        #[arg(long, hide = true)]
        allow_same_version: bool,
    },
    /// Keep or delete the earlier Mailpit an update kept
    /// (mailpit-previous-*)
    Finalize {
        /// Delete it (this ends the way back to the old version)
        #[arg(long)]
        delete_old: bool,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
}

#[derive(Subcommand)]
enum MailpitTaskCommands {
    /// Register the Start with Windows task (runs Mailpit as Local Service at
    /// startup). Needs administrator rights.
    On {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    /// Remove the task; Mailpit keeps running if it is running
    Off {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
}

#[derive(Subcommand)]
enum MailpitReleaseCommands {
    /// Show pinned Mailpit releases, or the releases GitHub lists now
    List {
        #[arg(long)]
        online: bool,
    },
    /// Download a version (1.34.0), check it against the SHA-256 GitHub
    /// publishes, and pin it
    Pin {
        version: String,
        /// Write the pin to known-mailpit-releases.json (without this, only
        /// downloads and verifies)
        #[arg(long)]
        approve: bool,
    },
}

#[derive(Subcommand)]
enum PhpCommands {
    /// List, install, switch or remove PHP versions kept inside this install
    Versions {
        #[command(subcommand)]
        command: PhpVersionsCommands,
    },
    /// Review or change PHP settings
    Settings {
        #[command(subcommand)]
        command: PhpSettingsCommands,
    },
    /// List or change PHP extensions
    Extensions {
        #[command(subcommand)]
        command: PhpExtensionsCommands,
    },
    /// Inspect, install or remove Xdebug
    Xdebug {
        #[command(subcommand)]
        command: PhpXdebugCommands,
    },
    /// Read-only: the PHP this install and its website run, how Apache loads
    /// it, and how far behind the security minimums it is
    Check,
    /// List or pin PHP builds from windows.php.net
    Release {
        #[command(subcommand)]
        command: PhpReleaseCommands,
    },
    /// Download (if needed), verify and extract a pinned PHP build into the
    /// work folder. Production is not touched.
    Download {
        /// Version (8.2.35-1, 8.2.35) or line (8.2) of a pinned build
        version: String,
    },
    /// Prepare a pinned PHP build to replace this install's: copy XAMPP's
    /// extras and php.ini into it, check extensions, and try it under
    /// Apache on 127.0.0.1:8080. Only reads the XAMPP folder.
    Prepare {
        /// Version (8.2.35-1, 8.2.35) or line (8.2) of a pinned build
        version: String,
        /// Skip the test web server on 8080
        #[arg(long)]
        no_test_server: bool,
        /// Download a matching Xdebug build if the enabled one cannot be carried
        #[arg(long)]
        download_matching_xdebug: bool,
    },
    /// Install a prepared PHP build: stop Apache, swap the php folder, add
    /// any LoadFile lines prepare found necessary, start Apache, and check
    /// the website. Rolls back on failure unless --no-auto-rollback.
    Switch {
        version: String,
        /// Required. On a real install (not a test instance) also needs
        /// XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1 and administrator rights.
        #[arg(long)]
        approve: bool,
        /// The XAMPP folder, typed again
        #[arg(long)]
        confirm_root: String,
        #[arg(long)]
        no_auto_rollback: bool,
    },
    /// Put the previous PHP back (after a switch, or an interrupted one)
    Rollback {
        #[arg(long)]
        approve: bool,
        /// The XAMPP folder, typed again
        #[arg(long)]
        confirm_root: String,
    },
    /// End an update: archive its journal, and with --delete-old delete the
    /// previous PHP (or a rolled-back new one). On a real install that also
    /// needs --approve and XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1.
    Finalize {
        /// Move the previous PHP into php-versions instead of deleting it
        #[arg(long, conflicts_with = "delete_old")]
        keep_installed: bool,
        #[arg(long)]
        delete_old: bool,
        #[arg(long)]
        confirm_root: Option<String>,
        #[arg(long)]
        approve: bool,
    },
    /// Show the PHP update in progress, if any
    Status,
    /// Test instances: copies of an install for trying the switch safely
    TestInstance {
        #[command(subcommand)]
        command: TestInstanceCommands,
    },
}

#[derive(Subcommand)]
enum ServicesCommands {
    /// Which services this install has (read-only)
    Status,
    /// Create the Apache2.4 and mysql services; without --approve, only says what it would do
    Install {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: Option<String>,
    },
    /// Remove the services Toolbox created; without --approve, only says what it would do
    Remove {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: Option<String>,
    },
}

#[derive(Subcommand)]
enum PhpVersionsCommands {
    List,
    /// Install a pinned, prepared version without changing the active PHP
    Install {
        version: String,
        /// Extra confirmation for a line that no longer gets security fixes
        #[arg(long)]
        confirm_end_of_life: bool,
        #[arg(long)]
        download_matching_xdebug: bool,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    Switch {
        version: String,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
        #[arg(long)]
        no_auto_rollback: bool,
    },
    Remove {
        version: String,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
}

#[derive(Subcommand)]
enum PhpSettingsCommands {
    Show,
    Set {
        #[arg(required = true)]
        values: Vec<String>,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    Recover {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
}
#[derive(Subcommand)]
enum PhpExtensionsCommands {
    List,
    Enable {
        name: String,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    Disable {
        name: String,
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
}
#[derive(Subcommand)]
enum PhpXdebugCommands {
    Status,
    Install {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
    Remove {
        #[arg(long)]
        approve: bool,
        #[arg(long)]
        confirm_root: String,
    },
}

#[derive(Subcommand)]
enum TestInstanceCommands {
    /// Copy --xampp-root's apache and php folders to a new folder (reads the
    /// source only), on 127.0.0.1:<port> with SSL off (or on
    /// 127.0.0.1:<ssl-port> with --ssl-port)
    Create {
        #[arg(long)]
        to: PathBuf,
        #[arg(long, default_value_t = 8181)]
        port: u16,
        #[arg(long)]
        ssl_port: Option<u16>,
        /// Also give the instance its own MariaDB on 127.0.0.1:<db-port>, made
        /// from the source's programs and XAMPP's empty-data template (never
        /// the source's data)
        #[arg(long)]
        db_port: Option<u16>,
    },
    /// Start the test instance's Apache (--xampp-root is the instance)
    Start,
    /// Stop the test instance's Apache (--xampp-root is the instance)
    Stop,
}

#[derive(Subcommand)]
enum PhpReleaseCommands {
    /// Show pinned PHP builds, or the current builds on windows.php.net
    List {
        #[arg(long)]
        online: bool,
    },
    /// Download the current build of a line (8.3) or version (8.3.36),
    /// check it against both SHA-256 hashes windows.php.net publishes, and
    /// pin it
    Pin {
        version: String,
        /// Write the pin to known-php-releases.json (without this, only
        /// downloads and verifies)
        #[arg(long)]
        approve: bool,
    },
}

#[derive(Subcommand)]
enum ReleaseCommands {
    /// Show pinned (trusted) versions, or the live SourceForge list
    List {
        /// Fetch the live version list from SourceForge instead of only
        /// showing what's already pinned locally
        #[arg(long)]
        online: bool,
    },
    /// Download a version, verify its hash, and pin it for `stage` to trust
    Pin {
        version: String,
        /// Write the pin to known-releases.json (without this, only shows
        /// what would be pinned)
        #[arg(long)]
        approve: bool,
        /// Allow `--approve` when the SourceForge feed did not publish an MD5
        /// (pin trusts the locally computed SHA256 only).
        #[arg(long)]
        without_feed_md5: bool,
        /// A SHA-256 you obtained independently of SourceForge. The pin is
        /// refused unless the download matches it.
        #[arg(long)]
        expected_sha256: Option<String>,
    },
}

#[derive(Subcommand)]
enum CutoverCommands {
    /// Write phased cutover plan JSON (manual runbook)
    Plan {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
        #[arg(long)]
        rollback_root: Option<PathBuf>,
    },
    /// Blocking/review gate checklist for cutover
    Gates {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
        #[arg(long)]
        rollback_root: Option<PathBuf>,
    },
    /// Export sc.exe service config to work_root/service-backup
    BackupServices {
        /// Service to back up (repeatable). Default: the Apache/MySQL
        /// services registered for the XAMPP root.
        #[arg(long)]
        service: Vec<String>,
    },
    /// Always fails: confirms gates; production switch remains manual
    Execute {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
        #[arg(long)]
        rollback_root: Option<PathBuf>,
        #[arg(long)]
        approve: bool,
    },
    /// Guided cutover session (dry-run on production by default)
    Wizard {
        #[command(subcommand)]
        command: WizardCommands,
    },
}

#[derive(Subcommand)]
enum WizardCommands {
    /// List wizard steps and default mode (safe / dry_run / live)
    ListSteps {
        #[arg(long)]
        allow_production_reads: bool,
        #[arg(long)]
        allow_production_cutover: bool,
    },
    /// Create or reset cutover-wizard-session.json
    Start {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
        #[arg(long)]
        rollback_root: Option<PathBuf>,
        #[arg(long)]
        allow_production_reads: bool,
        #[arg(long)]
        allow_production_cutover: bool,
        /// PromoteTree's htdocs-resync and preview-to-production copies use
        /// robocopy /COPY:DATSO (preserves NTFS ACLs/ownership) instead of
        /// the default /COPY:DAT. Requires running elevated.
        #[arg(long)]
        preserve_acls: bool,
    },
    /// Print current session JSON
    Status,
    /// Write default assembly-profile.json under work-root/cutover-wizard/
    WriteProfile,
    /// Run one wizard step (default: current step from session)
    Run {
        #[arg(long)]
        step: Option<String>,
        /// With `--step`, allow running a step other than the session's current step
        /// (pre-flight RunGates must still be completed in this session).
        #[arg(long)]
        force_step: bool,
        #[arg(long)]
        allow_production_reads: bool,
        #[arg(long)]
        allow_production_cutover: bool,
        /// Required with --allow-production-cutover: the session's XAMPP
        /// folder, typed again to confirm which install is changed
        #[arg(long)]
        confirm_root: Option<String>,
    },
    /// Acknowledge a weak HTTP health baseline so Promote can proceed (DB-only regressions).
    AcknowledgeWeakBaseline,
    /// List databases from the latest backup's verify report that failed
    /// with damaged tables (mysqldump error 1932, `fix: repair`) or tables
    /// needing a rebuild (error 1707, `fix: rebuild`). Read-only.
    CorruptDbCandidates,
    /// Stage rebuild/repair/exclude/leave-failing choices for `cutover wizard
    /// run --step handle_corrupt_databases --force-step` to act on. Each name
    /// must also appear in `corrupt-db-candidates`; anything else is
    /// ignored by the step itself, not by this command.
    StageCorruptDbActions {
        /// Database to attempt `mariadb-check`/`mysqlcheck --auto-repair` on
        /// (only for `fix: repair`).
        #[arg(long)]
        repair: Vec<String>,
        /// Database whose tables need a rebuild (only for `fix: rebuild`):
        /// each one the server lists is rewritten with `ALTER TABLE … FORCE`,
        /// keeping its data, after a free-space check.
        #[arg(long)]
        rebuild: Vec<String>,
        /// Database to leave out of the backup with an explicit, confirmed
        /// exclusion. The live upgrade still touches it; if the upgrade
        /// damages it further, there is no backup to recover it from.
        #[arg(long)]
        exclude: Vec<String>,
        /// Database to leave as an ordinary backup-verify failure for now.
        #[arg(long)]
        leave_failing: Vec<String>,
        /// Allow --repair or --rebuild when the server on the configured port can't be
        /// positively identified as this install's (for instance its listener
        /// or data folder can't be read). Never overrides evidence that a
        /// different server answers there.
        #[arg(long)]
        allow_unverified_server: bool,
    },
    /// List Windows service registrations whose path references the
    /// session's production root (read-only).
    ServiceRegistrations,
    /// Confirm which listed service registrations are expected, ahead of
    /// `cutover wizard run --step review_service_registrations`.
    ConfirmServiceRegistrations {
        /// Service name to mark expected. Repeat for more than one.
        #[arg(long)]
        confirmed: Vec<String>,
    },
    /// Show autopilot/wizard lock files under work_root
    LockStatus,
    /// Remove stale work-root lock files (dead PID or invalid contents only)
    BreakLock {
        /// `autopilot-run.lock` or `cutover-wizard-session.lock` (default: both when safe)
        #[arg(long)]
        lock_file: Option<String>,
    },
}

#[derive(Subcommand)]
enum TestCommands {
    /// Rewrite staged configs for isolated HTTP/MariaDB test ports
    Isolate {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
    },
    /// Offline validation + httpd -t on staged tree
    Validate {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
    },
    /// Copy bundled MariaDB template into work_root/isolated-mariadb
    DbInit {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
    },
    /// Start isolated MariaDB on 127.0.0.1:3307
    DbStart {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
    },
    /// Stop isolated MariaDB started by db-start
    DbStop {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
    },
    /// Import successful SQL files from backup into running test DB
    DbImport {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
        #[arg(long)]
        backup_path: Option<PathBuf>,
        /// Import only databases that exported successfully (skip failed exports).
        #[arg(long)]
        allow_partial_backup: bool,
    },
    /// Foreground Apache smoke test on 127.0.0.1:8080
    ApacheSmoke {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
    },
}

#[derive(Subcommand)]
enum WordpressCommands {
    Scan {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
        /// Scan live htdocs instead of staged
        #[arg(long)]
        live: bool,
        #[arg(long)]
        blocked_database: Vec<String>,
    },
    /// Read-only rollout readiness against isolated MariaDB on 3307
    Readiness {
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
        #[arg(long)]
        site: Option<String>,
    },
    /// Preview or apply dedicated DB user + staged wp-config (requires --approve)
    ConfigureDb {
        #[arg(long)]
        site: String,
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
        #[arg(long)]
        approve: bool,
    },
    /// Preview or apply local HTTP guards for one catalog site
    PrepareHttp {
        #[arg(long)]
        site: String,
        #[arg(long, default_value = "8.2.12")]
        staged_version: String,
        #[arg(long)]
        approve: bool,
    },
    /// Write default rollout catalog to work_root (edit before rollout)
    InitCatalog,
}

fn main() -> anyhow::Result<()> {
    xampp_toolbox::platform::set_process_error_mode();
    xampp_toolbox::platform::ensure_windows();
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches)?;
    let work_root = cli.resolved_work_root();
    let log = xampp_toolbox::diagnostics::init(&work_root, "cli");
    if let Some(error) = log.error {
        eprintln!("Diagnostic logging unavailable: {error}");
    }
    let mut command = matches.subcommand();
    let mut names = Vec::new();
    while let Some((name, args)) = command {
        names.push(name);
        command = args.subcommand();
    }
    let operation = names.last().map(|s| s.as_ref()).unwrap_or("cli");
    xampp_toolbox::diagnostics::record("command_started", "cli", operation);
    // Keeps Windows awake for the command, and makes the Inno installer
    // wait for it (AppMutex). A console has no window, so it can't ask
    // Windows to hold a shutdown the way the desktop app does.
    let _operation = xampp_toolbox::keep_awake::OperationGuard::new();
    let result = xampp_toolbox::jobs::with_job(xampp_toolbox::jobs::console_job(), || {
        run_cli(cli, work_root)
    });
    match &result {
        Ok(_) => xampp_toolbox::diagnostics::record("completed", "cli", "Command completed"),
        Err(error) => xampp_toolbox::diagnostics::record("failed", "cli", &format!("{error:#}")),
    }
    result
}

fn run_cli(cli: Cli, work_root: PathBuf) -> anyhow::Result<()> {
    warn_on_drive_mismatch(&cli, &work_root);

    match cli.command {
        Commands::Phases => {
            for phase in Phase::all() {
                let flag = if phase.is_destructive() {
                    "destructive"
                } else {
                    "safe"
                };
                println!("{:<16} {}", phase.label(), flag);
            }
        }
        Commands::Detect => {
            let install = match cli.xampp_root.as_deref() {
                Some(p) => discover(Some(p))?,
                None => discover(None)?,
            };
            println!("{}", serde_json::to_string_pretty(&install)?);
        }
        Commands::Audit => {
            let report = run_audit(cli.xampp_root.as_deref(), &work_root)?;
            let path = write_audit_report(&report, &work_root)?;
            println!("Audit report: {}", path.display());
            for f in &report.findings {
                println!(
                    "[{}] {} — {}",
                    severity_label(&f.severity),
                    f.area,
                    f.message
                );
            }
            if !report.workflow.blockers.is_empty() {
                eprintln!("Blockers: {}", report.workflow.blockers.join("; "));
                diagnostic_exit(2, &report.workflow.blockers.join("; "));
            }
        }
        Commands::Plan => {
            let install = discover(cli.xampp_root.as_deref())?;
            let plan = MigrationPlan::from_install(&install, &work_root);
            let path = plan.save(&work_root)?;
            println!("Migration plan: {}", path.display());
            println!(
                "Next recommended phase: {}",
                plan.next_recommended_phase().label()
            );
        }
        Commands::Backup {
            skip_file_copy,
            database,
            exclude_database,
            allow_partial,
            include_mailpit_messages,
        } => {
            // No --db-password flag: a CLI arg would sit in plaintext in this
            // process's own command line for as long as it runs (visible via
            // `Get-CimInstance Win32_Process` etc.). Use the env var instead;
            // run_backup falls back to it internally.
            let (backup_dir, manifest) = run_backup(BackupOptions {
                xampp_root: cli.xampp_root,
                work_root: work_root.clone(),
                databases: database,
                exclude_databases: exclude_database,
                skip_file_copy,
                db_password: None,
                allow_partial_exports: allow_partial,
                confirmed_corrupt_exclusions: vec![],
                include_mailpit_messages,
            })?;
            println!("Backup folder: {}", backup_dir.display());
            println!("Summary: {}", manifest.summary_label());
            println!(
                "To restore from it: {}",
                xampp_toolbox::manifest::BackupManifest::restore_guide_path(&backup_dir).display()
            );
            let failed = manifest.databases.iter().filter(|d| !d.success).count();
            if failed > 0 {
                eprintln!(
                    "{} failed — see database-failures.json",
                    xampp_toolbox::plural(failed, "database export")
                );
                if !allow_partial {
                    eprintln!(
                        "latest-backup.json was not updated; fix the failed exports or pass --allow-partial"
                    );
                    diagnostic_exit(2, "Database exports failed; see database-failures.json");
                }
            }
        }
        Commands::Verify { backup_path, quick } => {
            let dir = explicit_or_latest_backup(
                backup_path,
                &work_root,
                LatestBackupPolicy::PreferPointer,
            )?
            .ok_or_else(|| anyhow::anyhow!("no backup folder; pass --backup-path"))?;
            let report = if quick {
                verify_backup(&dir)
            } else {
                xampp_toolbox::verify::verify_backup_full(&dir)
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
            if !report.errors.is_empty() {
                diagnostic_exit(2, "Backup verification has errors; inspect its report");
            }
        }
        Commands::Stage {
            version,
            archive_path,
            backup_path,
            skip_backup_check,
            allow_partial_backup,
            force,
        } => {
            let report = run_stage(StageOptions {
                work_root: work_root.clone(),
                version,
                archive_path,
                backup_path,
                skip_backup_check,
                allow_partial_backup,
                force,
                // Without --xampp-root, the detected install still counts:
                // a work folder inside it would get a vendor tree extracted
                // into the live install (pass 30 L9).
                production_root: cli
                    .xampp_root
                    .clone()
                    .or_else(|| xampp_toolbox::discover::auto_detect_root().ok()),
            })?;
            println!("Staged XAMPP at: {}", report.xampp_root.display());
            println!("Archive SHA256: {}", report.archive_sha256);
            if let Some(s) = &report.verify_summary {
                println!("Backup check: {}", s);
            }
            for w in &report.warnings {
                eprintln!("warning: {}", w);
            }
        }
        Commands::Prepare {
            staged_version,
            backup_path,
        } => {
            let source = cli
                .xampp_root
                .or_else(|| discover(None).ok().map(|i| i.root))
                .ok_or_else(|| anyhow::anyhow!("could not detect XAMPP root; pass --xampp-root"))?;
            let report = run_prepare(PrepareOptions {
                source_root: source,
                work_root: work_root.clone(),
                staged_version,
                backup_path,
            })?;
            println!("Prepare report: {}", report.report_path.display());
            println!(
                "Ready for planning: {}; ready for cutover: {}",
                report.ready_for_planning, report.ready_for_cutover
            );
            for w in &report.warnings {
                eprintln!("warning: {}", w);
            }
            if !report.ready_for_planning {
                diagnostic_exit(
                    2,
                    "Preparation is not ready for planning; inspect its report",
                );
            }
        }
        Commands::ConfigPackage {
            staged_version,
            target_root,
        } => {
            let production = cli
                .xampp_root
                .or_else(|| discover(None).ok().map(|i| i.root))
                .ok_or_else(|| anyhow::anyhow!("could not detect XAMPP root; pass --xampp-root"))?;
            let target = target_root
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| xampp_toolbox::default_config_target_root(&production));
            let manifest = build_config_package(ConfigPackageOptions {
                work_root: work_root.clone(),
                staged_version,
                target_xampp_root: target,
            })?;
            println!("Config package: {}", manifest.package_dir.display());
            println!("Files: {}", manifest.files_written.join(", "));
            for w in &manifest.warnings {
                eprintln!("Warning: {w}");
            }
        }
        Commands::Test { command } => {
            let production = cli
                .xampp_root
                .or_else(|| discover(None).ok().map(|i| i.root))
                .ok_or_else(|| anyhow::anyhow!("pass --xampp-root for test commands"))?;
            match command {
                TestCommands::Isolate { staged_version } => {
                    let r = run_isolate(&work_root, &staged_version, &production)?;
                    println!("Isolated staged tree: {}", r.staged_root.display());
                    println!("Report: {}", r.report_path.display());
                }
                TestCommands::Validate { staged_version } => {
                    let r = run_validate(&work_root, &staged_version, &production)?;
                    println!("Validation passed: {}", r.report_path.display());
                }
                TestCommands::DbInit { staged_version } => {
                    let r = init_test_database(&work_root, &staged_version, &production)?;
                    println!("Test DB data: {}", r.data_dir.display());
                    println!("Config: {}", r.config_file.display());
                }
                TestCommands::DbStart { staged_version } => {
                    let pid = start_test_database(&work_root, &staged_version)?;
                    println!("MariaDB test server started (pid {}) on port 3307", pid);
                }
                TestCommands::DbStop { staged_version } => {
                    stop_test_database(&work_root, &staged_version)?;
                    println!("Stop signal sent to test MariaDB");
                }
                TestCommands::DbImport {
                    staged_version,
                    backup_path,
                    allow_partial_backup,
                } => {
                    let dir = explicit_or_latest_backup(
                        backup_path,
                        &work_root,
                        LatestBackupPolicy::PreferPointer,
                    )?
                    .ok_or_else(|| anyhow::anyhow!("no backup folder; pass --backup-path"))?;
                    let pw = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                    let names = import_backup_sql(
                        &work_root,
                        &staged_version,
                        &dir,
                        pw.as_deref(),
                        allow_partial_backup,
                    )?;
                    println!(
                        "Imported {}: {}",
                        xampp_toolbox::plural(names.len(), "database"),
                        names.join(", ")
                    );
                }
                TestCommands::ApacheSmoke { staged_version } => {
                    let r = apache_smoke_test(&work_root, &staged_version)?;
                    println!("URL: {}", r.url);
                    if !r.body_matches {
                        anyhow::bail!("Apache smoke test failed");
                    }
                    println!("Apache smoke test passed");
                }
            }
        }
        Commands::Wordpress { command } => match command {
            WordpressCommands::Scan {
                staged_version,
                live,
                blocked_database,
            } => {
                let htdocs = if live {
                    discover(cli.xampp_root.as_deref())?.htdocs
                } else {
                    staged_xampp_root(&work_root, &staged_version).join("htdocs")
                };
                let blocked = if blocked_database.is_empty() {
                    blocked_from_plan(&work_root)
                } else {
                    blocked_database
                };
                let report = scan_wordpress_sites(&htdocs, &work_root, &blocked)?;
                println!("WordPress scan: {}", report.report_path.display());
                println!(
                    "{} found",
                    xampp_toolbox::plural(report.sites.len(), "site")
                );
                for site in &report.sites {
                    println!("{} — {:?} — {}", site.site_folder, site.status, site.reason);
                }
            }
            WordpressCommands::Readiness {
                staged_version,
                site,
            } => {
                let pw = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                let rows =
                    rollout_readiness(&work_root, &staged_version, site.as_deref(), pw.as_deref())?;
                for row in &rows {
                    println!(
                        "{} — {:?} — db={} tables={}",
                        row.site, row.state, row.db_exists, row.base_tables
                    );
                }
            }
            WordpressCommands::ConfigureDb {
                site,
                staged_version,
                approve,
            } => {
                let pw = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                let report =
                    configure_site_db(&work_root, &staged_version, &site, approve, pw.as_deref())?;
                println!("Report: {}", report.report_dir.display());
                if report.preview {
                    println!("PREVIEW only — rerun with --approve to apply");
                }
            }
            WordpressCommands::PrepareHttp {
                site,
                staged_version,
                approve,
            } => {
                let report = prepare_rollout_http(&work_root, &staged_version, &site, approve)?;
                println!("URL: {}", report.url);
                println!("Report: {}", report.report_dir.display());
                if !approve {
                    println!("PREVIEW only — rerun with --approve to apply");
                }
            }
            WordpressCommands::InitCatalog => {
                let catalog = load_catalog(&work_root)?;
                xampp_toolbox::wordpress_rollout::save_catalog(&work_root, &catalog)?;
                println!(
                    "Wrote {}",
                    work_root.join("wordpress-rollout-catalog.json").display()
                );
            }
        },
        Commands::Cutover { command } => {
            let explicit_root = cli.xampp_root.clone();
            let production = cli
                .xampp_root
                .or_else(|| discover(None).ok().map(|i| i.root))
                .ok_or_else(|| anyhow::anyhow!("pass --xampp-root"))?;
            let opts = |staged_version: String,
                        rollback_root: Option<PathBuf>|
             -> anyhow::Result<CutoverOptions> {
                Ok(CutoverOptions {
                    work_root: work_root.clone(),
                    production_root: production.clone(),
                    staged_version,
                    rollback_root: resolve_rollback_cli(&production, rollback_root)?,
                })
            };
            match command {
                CutoverCommands::Plan {
                    staged_version,
                    rollback_root,
                } => {
                    let plan = build_plan(&opts(staged_version, rollback_root)?)?;
                    println!("Cutover plan: {}", plan.report_path.display());
                    for phase in &plan.phases {
                        println!("{} — {}", phase.id, phase.title);
                    }
                }
                CutoverCommands::Gates {
                    staged_version,
                    rollback_root,
                } => {
                    let report = run_gates(&opts(staged_version, rollback_root)?)?;
                    println!("Decision: {}", report.decision);
                    println!("Report: {}", report.report_path.display());
                    for c in &report.checks {
                        println!(
                            "[{}] {} — {}",
                            status_label_rehearse(&c.status),
                            c.name,
                            c.detail
                        );
                    }
                    if report.decision == "NO_GO" {
                        diagnostic_exit(2, "Cutover decision is NO_GO; inspect its report");
                    }
                }
                CutoverCommands::BackupServices { service } => {
                    let report = run_backup_services(&work_root, Some(&production), service)?;
                    println!("Service backup: {}", report.backup_dir.display());
                    for s in &report.services {
                        println!("{} — {}", s.name, s.image_path);
                    }
                }
                CutoverCommands::Execute {
                    staged_version,
                    rollback_root,
                    approve,
                } => {
                    execute_cutover(&opts(staged_version, rollback_root)?, approve)?;
                    println!("Use the cutover wizard or automatic upgrade mode to perform production steps.");
                }
                CutoverCommands::Wizard { command } => {
                    match command {
                        WizardCommands::ListSteps {
                            allow_production_reads,
                            allow_production_cutover,
                        } => {
                            let steps = list_step_descriptions(
                                production_writes_allowed(allow_production_cutover),
                                production_reads_allowed(allow_production_reads),
                            );
                            println!("{}", serde_json::to_string_pretty(&steps)?);
                        }
                        WizardCommands::Start {
                            staged_version,
                            rollback_root,
                            allow_production_reads,
                            allow_production_cutover,
                            preserve_acls,
                        } => {
                            // A session binds every later live step to this
                            // install; with two XAMPPs, detection could pick
                            // the wrong one.
                            if explicit_root.is_none() {
                                anyhow::bail!(
                                    "name the XAMPP folder this upgrade is for with --xampp-root; a wizard session is never bound to an auto-detected install"
                                );
                            }
                            let rollback = resolve_rollback_cli(&production, rollback_root)?;
                            let session = start_session(
                                work_root.clone(),
                                production.clone(),
                                staged_version,
                                rollback,
                                preserve_acls,
                            )?;
                            println!("Wizard session started.");
                            println!("{}", serde_json::to_string_pretty(&session)?);
                            if !allow_production_reads {
                                eprintln!("note: production reads disabled — cold snapshot and httpd -t will dry-run");
                            }
                            if !allow_production_cutover {
                                eprintln!("note: production writes disabled — service stop/promote/rollback will dry-run");
                            }
                        }
                        WizardCommands::Status => {
                            let session =
                                xampp_toolbox::cutover_wizard::session_status(&work_root)?
                                    .ok_or_else(|| {
                                        anyhow::anyhow!("no session; run cutover wizard start")
                                    })?;
                            println!("{}", serde_json::to_string_pretty(&session)?);
                        }
                        WizardCommands::CorruptDbCandidates => {
                            let session = ensure_session(&work_root)?;
                            let candidates = repair_candidates(&session)?;
                            println!("{}", serde_json::to_string_pretty(&candidates)?);
                        }
                        WizardCommands::StageCorruptDbActions {
                            repair,
                            rebuild,
                            exclude,
                            leave_failing,
                            allow_unverified_server,
                        } => {
                            let mut session = ensure_session(&work_root)?;
                            let actions = repair
                                .into_iter()
                                .map(|name| CorruptDbActionEntry {
                                    name,
                                    action: CorruptDbAction::Repair,
                                    allow_unverified_server,
                                })
                                .chain(rebuild.into_iter().map(|name| CorruptDbActionEntry {
                                    name,
                                    action: CorruptDbAction::Rebuild,
                                    allow_unverified_server,
                                }))
                                .chain(exclude.into_iter().map(|name| CorruptDbActionEntry {
                                    name,
                                    action: CorruptDbAction::Exclude,
                                    allow_unverified_server: false,
                                }))
                                .chain(leave_failing.into_iter().map(|name| CorruptDbActionEntry {
                                    name,
                                    action: CorruptDbAction::LeaveFailing,
                                    allow_unverified_server: false,
                                }))
                                .collect();
                            stage_corrupt_db_actions(&mut session, actions)?;
                            println!("Staged. Run: cutover wizard run --step handle_corrupt_databases --force-step");
                        }
                        WizardCommands::ServiceRegistrations => {
                            let session = ensure_session(&work_root)?;
                            let registrations =
                                list_production_service_registrations(&session.production_root)?;
                            println!("{}", serde_json::to_string_pretty(&registrations)?);
                        }
                        WizardCommands::ConfirmServiceRegistrations { confirmed } => {
                            let mut session = ensure_session(&work_root)?;
                            confirm_service_registrations(&mut session, confirmed)?;
                            println!("Confirmed. Run: cutover wizard run --step review_service_registrations --force-step");
                        }
                        WizardCommands::WriteProfile => {
                            let path = write_default_profile(&work_root)?;
                            println!("Wrote {}", path.display());
                        }
                        WizardCommands::Run {
                            step,
                            force_step,
                            allow_production_reads,
                            allow_production_cutover,
                            confirm_root,
                        } => {
                            let mut session = ensure_session(&work_root)?;
                            wizard_live_root_confirmed(
                                &session.production_root,
                                explicit_root.as_deref(),
                                confirm_root.as_deref(),
                                allow_production_cutover,
                            )?;
                            let explicit = step.is_some();
                            let step_id = match step {
                                Some(name) => parse_step_id(&name)?,
                                None => session.current_step,
                            };
                            // The CLI keeps the settings flag + env var
                            // opt-in; in-app authorization is GUI-only.
                            let ctx = WizardContext {
                                allow_production_writes: allow_production_cutover,
                                allow_production_reads,
                                authorization: None,
                                db_password: None,
                            };
                            let report = run_step_with_options(
                                &mut session,
                                step_id,
                                &ctx,
                                RunStepOptions {
                                    explicit_step: explicit,
                                    force_step,
                                },
                            )?;
                            println!("{}", serde_json::to_string_pretty(&report)?);
                            println!("Next step: {:?}", session.current_step);
                        }
                        WizardCommands::AcknowledgeWeakBaseline => {
                            let mut session = ensure_session(&work_root)?;
                            xampp_toolbox::cutover_wizard::acknowledge_weak_health_baseline(
                                &mut session,
                            )?;
                            println!("Weak health baseline acknowledged for this session.");
                            println!("{}", serde_json::to_string_pretty(&session)?);
                        }
                        WizardCommands::LockStatus => {
                            let rows =
                                xampp_toolbox::work_root_guard::work_root_lock_status(&work_root);
                            println!("{}", serde_json::to_string_pretty(&rows)?);
                        }
                        WizardCommands::BreakLock { lock_file } => {
                            let removed = xampp_toolbox::work_root_guard::break_work_root_lock(
                                &work_root,
                                lock_file.as_deref(),
                            )?;
                            if removed.is_empty() {
                                println!("No lock files removed.");
                            } else {
                                for path in &removed {
                                    println!("Removed {}", path.display());
                                }
                            }
                        }
                    }
                }
            }
        }
        Commands::RecoveryCopy { command } => {
            use xampp_toolbox::recovery_copy;
            let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
            match command {
                RecoveryCopyCommands::Start { from, port } => {
                    let status = recovery_copy::start(
                        &recovery_copy::StartOptions {
                            work_root: &work_root,
                            from: from.as_deref(),
                            production_root: cli.xampp_root.as_deref(),
                            port,
                        },
                        password.as_deref(),
                    )?;
                    println!("{}", serde_json::to_string_pretty(&status)?);
                }
                RecoveryCopyCommands::Export { databases } => {
                    let report =
                        recovery_copy::export(&work_root, &databases, password.as_deref())?;
                    println!("{}", serde_json::to_string_pretty(&report)?);
                }
                RecoveryCopyCommands::Stop => {
                    recovery_copy::stop(&work_root, password.as_deref())?;
                    println!("The recovery copy's MariaDB is stopped; the copy is kept.");
                }
                RecoveryCopyCommands::Remove => {
                    recovery_copy::remove(&work_root, password.as_deref())?;
                    println!("The recovery copy is removed; exports under recovery-copy-exports are kept.");
                }
            }
        }
        Commands::Other { command } => match command {
            OtherCommands::Check { component, json } => {
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                let reports = match &component {
                    Some(id) => vec![
                        xampp_toolbox::component_power::check(&root, &work_root, id)?.ok_or_else(
                            || anyhow::anyhow!("{id} isn't installed in {}", root.display()),
                        )?,
                    ],
                    None => xampp_toolbox::component_power::check_all(&root, &work_root),
                };
                if json {
                    println!("{}", serde_json::to_string_pretty(&reports)?);
                } else {
                    print_other_check(&root, &reports);
                }
            }
            OtherCommands::TurnOff {
                component,
                approve,
                confirm_root,
            } => {
                if !approve {
                    anyhow::bail!("this changes the install; re-run with --approve");
                }
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                let report = xampp_toolbox::component_power::turn_off(
                    xampp_toolbox::component_power::PowerOptions {
                        xampp_root: Some(&root),
                        work_root: &work_root,
                        id: &component,
                        typed_root: &confirm_root,
                        allow_production_writes: production_writes_allowed(approve),
                    },
                )?;
                println!("{}", report.message);
            }
            OtherCommands::TurnOn {
                component,
                approve,
                confirm_root,
            } => {
                if !approve {
                    anyhow::bail!("this changes the install; re-run with --approve");
                }
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                let report = xampp_toolbox::component_power::turn_on(
                    xampp_toolbox::component_power::PowerOptions {
                        xampp_root: Some(&root),
                        work_root: &work_root,
                        id: &component,
                        typed_root: &confirm_root,
                        allow_production_writes: production_writes_allowed(approve),
                    },
                )?;
                println!("{}", report.message);
            }
        },
        Commands::FileZilla { command } => {
            use xampp_toolbox::filezilla_update as fz;
            let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
            match command {
                FileZillaCommands::Check { json } => {
                    let check = fz::check(&root, &work_root)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&check)?);
                    } else {
                        print_filezilla_check(&check);
                    }
                }
                FileZillaCommands::SaveSettings => {
                    let dir = fz::save_settings_copy(&root, &work_root)?;
                    println!(
                        "Saved a copy of your FileZilla 0.9 settings in {}.",
                        dir.display()
                    );
                    println!("It holds password hashes, so the folder is private to your account and administrators.");
                }
                FileZillaCommands::Guide => {
                    let check = fz::check(&root, &work_root)?;
                    if !check.installed {
                        println!("No FileZillaFTP folder in {}.", root.display());
                    } else if !check.in_use() {
                        println!("You don't seem to use FileZilla. Turning it off is enough; you don't need 1.x.");
                    }
                    for (i, step) in fz::guide::guide(&check).steps.iter().enumerate() {
                        println!();
                        let state = match step.done {
                            Some(true) => " [Done]",
                            Some(false) => " [To do]",
                            None => "",
                        };
                        println!("{}. {}{state}", i + 1, step.title);
                        for line in &step.body {
                            println!("   {line}");
                        }
                        for line in &step.list {
                            println!("     - {line}");
                        }
                    }
                }
                FileZillaCommands::Verify => {
                    let check = fz::check(&root, &work_root)?;
                    let items = fz::verify::after_check(&check);
                    for item in &items {
                        let state = if item.ok { "Done" } else { "Not yet" };
                        println!("{state}: {}", item.label);
                        println!("    {}", item.detail);
                    }
                    println!();
                    println!("{}", fz::verify::overall_line(&check, &items));
                    if !fz::verify::is_migrated(&items) {
                        diagnostic_exit(2, "FileZilla 1.x is not answering or 0.9 is still on");
                    }
                }
            }
        }
        Commands::Tomcat { command } => match command {
            TomcatCommands::Check { json } => {
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                let report = xampp_toolbox::tomcat_update::inventory::check(&root, &work_root);
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    print_tomcat_check(&report);
                }
            }
            TomcatCommands::Prepare {
                version,
                deploy_own_apps,
            } => {
                use xampp_toolbox::tomcat_update::prepare;
                let report = prepare::prepare(prepare::PrepareOptions {
                    xampp_root: cli.xampp_root.as_deref(),
                    work_root: &work_root,
                    version: &version,
                    deploy_own_apps,
                })?;
                print_tomcat_prepare(&report);
                if !report.ready {
                    diagnostic_exit(2, "Tomcat preparation is not ready; inspect its report");
                }
            }
            TomcatCommands::Switch {
                version,
                approve,
                confirm_root,
                accept_javax_conversion,
                no_auto_rollback,
            } => {
                use xampp_toolbox::tomcat_update::switch;
                if !approve {
                    anyhow::bail!("switching Tomcat changes the install; re-run with --approve");
                }
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                xampp_toolbox::component_swap::confirm_typed_root(&confirm_root, &root)?;
                let report = switch::run_tomcat_switch(switch::SwitchOptions {
                    xampp_root: Some(&root),
                    work_root: &work_root,
                    version: &version,
                    auto_rollback: !no_auto_rollback,
                    accept_javax_conversion,
                    typed_root: &confirm_root,
                    allow_production_writes: production_writes_allowed(approve),
                })?;
                print_tomcat_switch(&report);
                match &report.outcome {
                    switch::SwitchOutcome::Switched => {}
                    switch::SwitchOutcome::RolledBack { reason } => diagnostic_exit(2, reason),
                    switch::SwitchOutcome::NeedsRollback { reason } => diagnostic_exit(3, reason),
                }
            }
            TomcatCommands::Rollback {
                approve,
                confirm_root,
            } => {
                if !approve {
                    anyhow::bail!("rolling back changes the install; re-run with --approve");
                }
                let root = xampp_toolbox::component_swap::recovery_root(
                    cli.xampp_root.as_deref(),
                    &work_root,
                    xampp_toolbox::component_swap::Component::Tomcat,
                )?;
                xampp_toolbox::component_swap::confirm_typed_root(&confirm_root, &root)?;
                let (journal, report) = xampp_toolbox::tomcat_update::switch::rollback_on(
                    &xampp_toolbox::tomcat_update::env::LiveEnv::new(),
                    Some(&root),
                    &work_root,
                    &confirm_root,
                    production_writes_allowed(approve),
                )?;
                println!(
                    "Tomcat {} is back; {} was moved aside.",
                    journal.from_version, journal.to_version
                );
                for line in &report.restored {
                    println!("  {line}");
                }
                if let Some(failed) = &report.failed_dir {
                    println!(
                        "The new Tomcat is kept in {} (finalize never deletes it).",
                        failed.display()
                    );
                }
                println!("Run `tomcat finalize --approve` to close the record.");
            }
            TomcatCommands::Recover {
                approve,
                confirm_root,
            } => {
                if !approve {
                    anyhow::bail!("recovering changes the install; re-run with --approve");
                }
                let root = xampp_toolbox::component_swap::recovery_root(
                    cli.xampp_root.as_deref(),
                    &work_root,
                    xampp_toolbox::component_swap::Component::Tomcat,
                )?;
                xampp_toolbox::component_swap::confirm_typed_root(&confirm_root, &root)?;
                let report = xampp_toolbox::tomcat_update::switch::recover(
                    Some(&root),
                    &work_root,
                    &confirm_root,
                    production_writes_allowed(approve),
                )?;
                println!("{}", report.message);
                if let Some(r) = &report.rollback {
                    for line in &r.restored {
                        println!("  {line}");
                    }
                }
            }
            TomcatCommands::Finalize {
                delete_old,
                confirm_root,
                approve,
            } => {
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                if delete_old {
                    let typed = confirm_root.as_deref().ok_or_else(|| anyhow::anyhow!(
                        "deleting the previous Tomcat ends the rollback window; pass --confirm-root <folder>"
                    ))?;
                    xampp_toolbox::component_swap::confirm_typed_root(typed, &root)?;
                }
                let report = xampp_toolbox::tomcat_update::switch::finalize(
                    Some(&root),
                    &work_root,
                    confirm_root.as_deref(),
                    delete_old,
                    production_writes_allowed(approve),
                )?;
                for d in &report.deleted {
                    println!("Deleted {}", d.display());
                }
                for k in &report.kept {
                    println!("Kept {}", k.display());
                }
                println!(
                    "Journal archived to {}",
                    report.journal_archived_to.display()
                );
            }
            TomcatCommands::Status => {
                let status = xampp_toolbox::tomcat_update::switch::update_status(
                    cli.xampp_root.as_deref(),
                    &work_root,
                );
                if let Some(e) = &status.error {
                    println!("Problem: {e}");
                }
                if let Some(v) = &status.current_version {
                    println!("Installed Tomcat: {v}");
                }
                match &status.journal {
                    Some(j) => {
                        println!(
                            "Tomcat {} -> {} in {}: {:?} ({})",
                            j.from_version,
                            j.to_version,
                            j.xampp_root.display(),
                            j.step,
                            match j.mode {
                                xampp_toolbox::tomcat_update::switch::RunMode::Service =>
                                    "Windows service",
                                xampp_toolbox::tomcat_update::switch::RunMode::ControlPanel =>
                                    "Control Panel",
                            }
                        );
                        if let Some(m) = &j.message {
                            println!("Last message: {m}");
                        }
                    }
                    None => println!("No Tomcat update in progress."),
                }
                if !status.ready_to_switch.is_empty() {
                    println!(
                        "Prepared and ready to switch: {}",
                        status.ready_to_switch.join(", ")
                    );
                }
            }
            TomcatCommands::Release { command } => match command {
                TomcatReleaseCommands::List { online } => {
                    use xampp_toolbox::tomcat_update::release;
                    if online {
                        let listing = release::fetch_available(&release::LiveNet);
                        for a in &listing.versions {
                            println!("Tomcat {} ({})", a.version, a.zip_name);
                        }
                        for e in &listing.errors {
                            eprintln!("{e}");
                        }
                        if listing.versions.is_empty() && !listing.errors.is_empty() {
                            anyhow::bail!("Apache's release lists couldn't be read");
                        }
                    } else {
                        let pins = release::load_pinned(&work_root);
                        if pins.is_empty() {
                            println!("No Tomcat releases pinned. Pin one with `tomcat release pin <version>`, e.g. `tomcat release pin 9.0.124 --approve`.");
                        }
                        for p in pins {
                            println!("Tomcat {} sha512 {}", p.version, p.sha512);
                        }
                    }
                }
                TomcatReleaseCommands::Pin { version, approve } => {
                    let report = xampp_toolbox::tomcat_update::release::pin_tomcat_release(
                        &work_root, &version, approve,
                    )?;
                    println!("Tomcat {}: {}", report.version, report.zip_name);
                    println!(
                        "Download: {} ({} bytes)",
                        report.archive_path.display(),
                        report.archive_bytes
                    );
                    println!("SHA-512 {} matches the one Apache publishes", report.sha512);
                    if report.pinned {
                        println!("Pinned in known-tomcat-releases.json");
                    } else {
                        println!("Not pinned: re-run with --approve to trust this release");
                    }
                }
            },
        },
        Commands::Logs { command } => {
            cli_logs::run(cli.xampp_root.as_deref(), &work_root, command)?
        }
        Commands::Servers { json, command } => {
            let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
            if let Some(command) = command {
                let (action, module) = match command {
                    ServersCommands::Start { module } => ("start", module),
                    ServersCommands::Stop { module } => ("stop", module),
                    ServersCommands::Restart { module } => ("restart", module),
                };
                let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                let report = xampp_toolbox::modules::action(
                    &root,
                    &work_root,
                    &module,
                    action,
                    password.as_deref(),
                )?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    for outcome in &report.outcomes {
                        println!("{}: {}", outcome.id, outcome.message);
                    }
                }
                if report.outcomes.iter().any(|o| !o.success) {
                    anyhow::bail!("One or more server actions failed");
                }
            } else {
                let report = xampp_toolbox::modules::snapshot(&root, &work_root)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    for row in report.rows {
                        println!(
                            "{} {}: {} — {}",
                            row.name,
                            row.version.as_deref().unwrap_or("(version unknown)"),
                            row.status,
                            row.how
                        );
                        if !row.pids.is_empty() {
                            println!(
                                "  PID: {}",
                                row.pids
                                    .iter()
                                    .map(u32::to_string)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            );
                        }
                        for port in row.ports {
                            println!(
                                "  Port {}: {}",
                                port.port,
                                port.holder.as_deref().unwrap_or("free")
                            );
                        }
                        if let Some(reason) = row.reason {
                            println!("  {reason}");
                        }
                    }
                }
            }
        }
        Commands::Mailpit { command } => {
            use xampp_toolbox::mailpit_update as mp;
            match command {
                MailpitCommands::Check { json } => {
                    let root =
                        xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                    let report = mp::check::check(&root, &work_root);
                    if json {
                        println!("{}", serde_json::to_string_pretty(&report)?);
                    } else {
                        print_mailpit_check(&report);
                    }
                }
                MailpitCommands::Release { command } => match command {
                    MailpitReleaseCommands::List { online } => {
                        if online {
                            let list = mp::release::fetch_available(&mp::release::LiveNet)?;
                            if list.is_empty() {
                                println!("GitHub lists no Mailpit release this app can install (1.34.0 or newer, with a SHA-256).");
                            }
                            for a in &list {
                                println!(
                                    "Mailpit {} ({} bytes) sha256 {}",
                                    a.version, a.size, a.sha256
                                );
                            }
                        } else {
                            let pins = mp::release::load_pinned(&work_root);
                            if pins.is_empty() {
                                println!("No Mailpit releases pinned. Pin one with `mailpit release pin <version> --approve`, e.g. `mailpit release pin 1.34.0 --approve`.");
                            }
                            for p in pins {
                                println!("Mailpit {} sha256 {}", p.version, p.sha256);
                            }
                        }
                    }
                    MailpitReleaseCommands::Pin { version, approve } => {
                        let report =
                            mp::release::pin_mailpit_release(&work_root, &version, approve)?;
                        println!("Mailpit {}: {}", report.version, report.zip_name);
                        println!(
                            "Download: {} ({} bytes)",
                            report.archive_path.display(),
                            report.archive_bytes
                        );
                        println!("SHA-256 {} matches the one GitHub publishes", report.sha256);
                        if report.pinned {
                            println!("Pinned in known-mailpit-releases.json");
                        } else {
                            println!("Not pinned: re-run with --approve to trust this release");
                        }
                    }
                },
                MailpitCommands::Setup {
                    version,
                    approve,
                    confirm_root,
                    start_with_windows,
                    php_test,
                    no_auto_rollback,
                    test_smtp_port,
                    test_http_port,
                } => {
                    if !approve {
                        anyhow::bail!(
                            "setting up Mailpit changes the install; re-run with --approve"
                        );
                    }
                    let mut ports = mp::layout::Ports::default();
                    if test_smtp_port.is_some() || test_http_port.is_some() {
                        if std::env::var("XAMPP_TOOLBOX_MAILPIT_TEST_PORTS").as_deref() != Ok("1") {
                            anyhow::bail!(
                                "other ports are for tests only; set XAMPP_TOOLBOX_MAILPIT_TEST_PORTS=1 to use them (PHP sends mail to port 25)"
                            );
                        }
                        ports.smtp = test_smtp_port.unwrap_or(ports.smtp);
                        ports.http = test_http_port.unwrap_or(ports.http);
                    }
                    let root =
                        xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                    xampp_toolbox::component_swap::confirm_typed_root(&confirm_root, &root)?;
                    let report = mp::setup::run_setup(mp::setup::SetupOptions {
                        xampp_root: Some(&root),
                        work_root: &work_root,
                        version: &version,
                        start_with_windows,
                        php_test,
                        auto_rollback: !no_auto_rollback,
                        ports,
                        typed_root: &confirm_root,
                        allow_production_writes: production_writes_allowed(approve),
                    })?;
                    match &report.outcome {
                        mp::setup::SetupOutcome::Done => {
                            println!("Mailpit {} is set up and running.", report.version);
                            println!("Read mail at {}.", report.web_address);
                            println!(
                                "Mail sent to 127.0.0.1:{} is caught, not delivered.",
                                report.ports.smtp
                            );
                            if report.mercury_turned_off {
                                println!("Mercury was turned off (nothing was deleted). `mailpit switch-back` turns it on again.");
                            }
                            if report.task_registered {
                                println!("Mailpit starts with Windows.");
                            }
                            if report.php_test == Some(true) {
                                println!("A test message sent through PHP arrived.");
                            }
                            for w in &report.warnings {
                                println!("Note: {w}");
                            }
                        }
                        mp::setup::SetupOutcome::RolledBack { reason } => {
                            println!("Set up failed: {reason}");
                            println!("Everything was put back.");
                            if let Some(r) = &report.rollback {
                                for line in &r.restored {
                                    println!("  {line}");
                                }
                            }
                            diagnostic_exit(2, reason);
                        }
                        mp::setup::SetupOutcome::NeedsRollback { reason } => {
                            println!("Set up failed: {reason}");
                            println!("Run `mailpit recover --approve --confirm-root <folder>` to put everything back.");
                            diagnostic_exit(3, reason);
                        }
                    }
                }
                MailpitCommands::Start => {
                    let report = mp::control::start(cli.xampp_root.as_deref(), &work_root)?;
                    println!("{}", report.message);
                }
                MailpitCommands::Stop => {
                    let report = mp::control::stop(cli.xampp_root.as_deref(), &work_root)?;
                    println!("{}", report.message);
                }
                MailpitCommands::Task { command } => {
                    let root =
                        xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                    let report = match command {
                        MailpitTaskCommands::On {
                            approve,
                            confirm_root,
                        } => mp::control::run_task_on(&mailpit_common(
                            &root,
                            &work_root,
                            approve,
                            &confirm_root,
                        )?)?,
                        MailpitTaskCommands::Off {
                            approve,
                            confirm_root,
                        } => mp::control::run_task_off(&mailpit_common(
                            &root,
                            &work_root,
                            approve,
                            &confirm_root,
                        )?)?,
                    };
                    println!("{}", report.message);
                }
                MailpitCommands::SwitchBack {
                    approve,
                    confirm_root,
                } => {
                    let root =
                        xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                    let report = mp::back::run_switch_back(&mailpit_common(
                        &root,
                        &work_root,
                        approve,
                        &confirm_root,
                    )?)?;
                    println!("{}", report.message);
                    for w in &report.warnings {
                        println!("Note: {w}");
                    }
                }
                MailpitCommands::Remove {
                    approve,
                    confirm_root,
                } => {
                    let root =
                        xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                    let report = mp::back::run_remove(&mailpit_common(
                        &root,
                        &work_root,
                        approve,
                        &confirm_root,
                    )?)?;
                    println!("{}", report.message);
                    for d in &report.deleted {
                        println!("Deleted {}", d.display());
                    }
                    for k in &report.kept {
                        println!("Kept: {k}");
                    }
                }
                MailpitCommands::Recover {
                    approve,
                    confirm_root,
                } => {
                    if !approve {
                        anyhow::bail!("recovering changes the install; re-run with --approve");
                    }
                    let report = mp::setup::recover(
                        cli.xampp_root.as_deref(),
                        &work_root,
                        &confirm_root,
                        production_writes_allowed(approve),
                    )?;
                    println!("{}", report.message);
                    if let Some(r) = &report.rollback {
                        for line in &r.restored {
                            println!("  {line}");
                        }
                    }
                }
                MailpitCommands::Update {
                    version,
                    approve,
                    confirm_root,
                    no_auto_rollback,
                    allow_same_version,
                } => {
                    if !approve {
                        anyhow::bail!(
                            "updating Mailpit changes the install; re-run with --approve"
                        );
                    }
                    if allow_same_version
                        && std::env::var("XAMPP_TOOLBOX_MAILPIT_TEST_PORTS").as_deref() != Ok("1")
                    {
                        anyhow::bail!(
                            "--allow-same-version is for tests only; set XAMPP_TOOLBOX_MAILPIT_TEST_PORTS=1 to use it"
                        );
                    }
                    let root =
                        xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                    xampp_toolbox::component_swap::confirm_typed_root(&confirm_root, &root)?;
                    let report = mp::update::run_update(mp::update::UpdateOptions {
                        xampp_root: Some(&root),
                        work_root: &work_root,
                        version: &version,
                        auto_rollback: !no_auto_rollback,
                        typed_root: &confirm_root,
                        allow_production_writes: production_writes_allowed(approve),
                        allow_same_version,
                    })?;
                    match &report.outcome {
                        mp::update::UpdateOutcome::Done => {
                            println!(
                                "Mailpit was updated from {} to {}.",
                                report.from_version, report.version
                            );
                            if let (Some(a), Some(b)) =
                                (report.messages_before, report.messages_after)
                            {
                                println!("Messages: {a} before, {b} after.");
                            }
                            if let Some(p) = &report.previous_dir {
                                println!(
                                    "The earlier Mailpit is kept in {}. `mailpit finalize --delete-old` deletes it.",
                                    p.display()
                                );
                            }
                            for w in &report.warnings {
                                println!("Note: {w}");
                            }
                        }
                        mp::update::UpdateOutcome::RolledBack { reason } => {
                            println!("The update failed: {reason}");
                            println!("The old Mailpit is back.");
                            if let Some(r) = &report.rollback {
                                for line in &r.restored {
                                    println!("  {line}");
                                }
                            }
                            diagnostic_exit(2, reason);
                        }
                        mp::update::UpdateOutcome::NeedsRollback { reason } => {
                            println!("The update failed: {reason}");
                            println!("Run `mailpit recover --approve --confirm-root <folder>` to put the old Mailpit back.");
                            diagnostic_exit(3, reason);
                        }
                    }
                }
                MailpitCommands::Finalize {
                    delete_old,
                    approve,
                    confirm_root,
                } => {
                    let root =
                        xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                    let report = mp::update::run_finalize(
                        &mailpit_common(&root, &work_root, approve, &confirm_root)?,
                        delete_old,
                    )?;
                    println!("{}", report.message);
                }
            }
        }
        Commands::MariaDb { command } => match command {
            MariaDbCommands::Check => {
                let report = xampp_toolbox::mariadb_update::inventory::check(
                    cli.xampp_root.as_deref(),
                    &work_root,
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                if !report.update_supported {
                    diagnostic_exit(2, "MariaDB check has blockers; inspect its findings");
                }
            }
            MariaDbCommands::Release {
                command: MariaDbReleaseCommands::List { online },
            } => {
                let choices = xampp_toolbox::mariadb_update::release::choices(&work_root, online)?;
                println!("{}", serde_json::to_string_pretty(&choices)?);
            }
            MariaDbCommands::Release {
                command: MariaDbReleaseCommands::Pin { version, approve },
            } => {
                if let Some(root) = cli.xampp_root.as_deref() {
                    xampp_toolbox::safety_io::separate(root, &work_root)?;
                }
                let report =
                    xampp_toolbox::mariadb_update::release::pin(&work_root, &version, approve)?;
                println!("MariaDB {}: {}", report.version, report.zip_name);
                println!(
                    "Download: {} ({} bytes)",
                    report.archive_path.display(),
                    report.archive_bytes
                );
                println!("SHA-256 {} matches both published hashes", report.sha256);
                if report.pinned {
                    println!("Pinned in known-mariadb-releases.json");
                } else {
                    println!("Not pinned: re-run with --approve to trust this release");
                }
            }
            MariaDbCommands::Download { version } => {
                if let Some(root) = cli.xampp_root.as_deref() {
                    xampp_toolbox::safety_io::separate(root, &work_root)?;
                }
                let release = xampp_toolbox::mariadb_update::release::find_pinned(&work_root, &version).ok_or_else(|| {
                    anyhow::anyhow!("no pinned MariaDB release matches {version}; pin one first with `mariadb release pin {version} --approve`")
                })?;
                let dir = xampp_toolbox::mariadb_update::release::download_and_extract(
                    &work_root, &release,
                )?;
                println!("MariaDB {} extracted to {}", release.version, dir.display());
            }
            MariaDbCommands::Prepare {
                version,
                rehearsal_port,
                keep_rehearsal,
            } => {
                let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                let marker = xampp_toolbox::mariadb_update::prepare::prepare(
                    &xampp_toolbox::mariadb_update::prepare::PrepareOptions {
                        xampp_root: cli.xampp_root.as_deref(),
                        work_root: &work_root,
                        version: &version,
                        rehearsal_port,
                        keep_rehearsal,
                        root_password: password.as_deref(),
                    },
                )?;
                println!("{}", serde_json::to_string_pretty(&marker)?);
                if !marker.ready {
                    diagnostic_exit(2, "MariaDB preparation has blockers; inspect its findings");
                }
            }
            MariaDbCommands::Switch {
                version,
                approve,
                confirm_root,
                no_auto_rollback,
            } => {
                use xampp_toolbox::mariadb_update::switch;
                if !approve {
                    anyhow::bail!("switching MariaDB stops the database and changes the install; re-run with --approve");
                }
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                xampp_toolbox::component_swap::confirm_typed_root(&confirm_root, &root)?;
                let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                let report = switch::run_switch(switch::SwitchOptions {
                    xampp_root: Some(&root),
                    work_root: &work_root,
                    version: &version,
                    auto_rollback: !no_auto_rollback,
                    typed_root: &confirm_root,
                    allow_production_writes: production_writes_allowed(approve),
                    root_password: password.as_deref(),
                })?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                match &report.outcome {
                    switch::SwitchOutcome::Switched => println!(
                        "Switched. The previous MariaDB and its original data are kept in {}. Rolling back loses anything written since the switch.",
                        report.journal.previous_dir.display()
                    ),
                    switch::SwitchOutcome::RolledBack { reason } => diagnostic_exit(2, reason),
                    switch::SwitchOutcome::NeedsRollback { reason } => {
                        println!("Failed and NOT rolled back. Run `mariadb rollback --approve --confirm-root <folder>`.");
                        diagnostic_exit(3, reason);
                    }
                }
            }
            MariaDbCommands::Rollback {
                approve,
                confirm_root,
                dump_first,
            } => {
                if !approve {
                    anyhow::bail!("rolling back loses everything written since the switch; re-run with --approve");
                }
                let root = xampp_toolbox::component_swap::recovery_root(
                    cli.xampp_root.as_deref(),
                    &work_root,
                    xampp_toolbox::component_swap::Component::MariaDb,
                )?;
                xampp_toolbox::component_swap::confirm_typed_root(&confirm_root, &root)?;
                let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                let report = xampp_toolbox::mariadb_update::switch::rollback(
                    Some(&root),
                    &work_root,
                    &confirm_root,
                    production_writes_allowed(approve),
                    dump_first,
                    password.as_deref(),
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                match (&report.dump, &report.dump_for_old_version, &report.no_dump_reason) {
                    (Some(full), Some(old), _) => println!(
                        "Full dump: {}. To keep what was written since the switch, import {} (your databases only, never mysql) into MariaDB {}.",
                        full.display(), old.display(), report.journal.from_version
                    ),
                    (Some(full), None, _) => println!("Full dump: {}. There were no databases of your own to copy for the old version.", full.display()),
                    (None, _, Some(reason)) => println!("No dump was made. {reason}."),
                    (None, _, None) => println!("No dump was made."),
                }
            }
            MariaDbCommands::Finalize {
                delete_old,
                confirm_root,
                approve,
                discard_newer_writes,
            } => {
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                if delete_old {
                    let typed = confirm_root.as_deref().ok_or_else(|| anyhow::anyhow!("deleting the previous MariaDB ends the rollback window; pass --confirm-root <folder>. Users and grants stay in the SQL backup under backups\\ (including mysql), not in the deleted folder"))?;
                    xampp_toolbox::component_swap::confirm_typed_root(typed, &root)?;
                }
                let report = xampp_toolbox::mariadb_update::switch::finalize(
                    Some(&root),
                    &work_root,
                    delete_old,
                    confirm_root.as_deref(),
                    production_writes_allowed(approve),
                    discard_newer_writes,
                    std::env::var("XAMPP_TOOLBOX_DB_PASSWORD")
                        .ok()
                        .filter(|p| !p.is_empty())
                        .as_deref(),
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            MariaDbCommands::Status => {
                let status = xampp_toolbox::mariadb_update::switch::status(
                    cli.xampp_root.as_deref(),
                    &work_root,
                );
                println!("{}", serde_json::to_string_pretty(&status)?);
            }
            MariaDbCommands::RecoverTablespaces {
                approve,
                confirm_root,
            } => {
                anyhow::ensure!(approve, "recovering the tablespace repair may stop and start MariaDB; re-run with --approve");
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                xampp_toolbox::component_swap::confirm_typed_root(&confirm_root, &root)?;
                let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                let report = xampp_toolbox::mariadb_update::tablespaces::recover(
                    Some(&root),
                    &work_root,
                    &confirm_root,
                    production_writes_allowed(approve),
                    password.as_deref(),
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                println!("{}", report.message);
            }
            MariaDbCommands::RepairTablespaces {
                approve,
                confirm_root,
            } => {
                use xampp_toolbox::mariadb_update::tablespaces;
                let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                let plan = tablespaces::plan(cli.xampp_root.as_deref(), password.as_deref())?;
                if plan.files.is_empty() {
                    println!(
                        "No InnoDB files share a tablespace ID in {}.",
                        plan.xampp_root.join("mysql").join("data").display()
                    );
                    return Ok(());
                }
                for f in &plan.files {
                    println!(
                        "{} (ID {}): {:?}. {}",
                        f.file, f.space_id, f.action, f.reason
                    );
                }
                if !approve {
                    if plan.has_work() {
                        println!("Nothing changed. To repair, re-run with --approve --confirm-root <XAMPP folder>{}.", if plan.restart_needed { " (MariaDB restarts once)" } else { "" });
                    }
                    return Ok(());
                }
                let typed = confirm_root.ok_or_else(|| anyhow::anyhow!("repairing changes files in mysql\\data; pass --confirm-root <XAMPP folder>"))?;
                xampp_toolbox::component_swap::confirm_typed_root(&typed, &plan.xampp_root)?;
                let report = tablespaces::repair(&tablespaces::RepairOptions {
                    xampp_root: Some(&plan.xampp_root),
                    work_root: &work_root,
                    root_password: password.as_deref(),
                    typed_root: &typed,
                    allow_production_writes: production_writes_allowed(approve),
                    expected: &plan.files,
                })?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                if !report.remaining.is_empty() || report.outcomes.iter().any(|o| !o.done) {
                    diagnostic_exit(2, "some files weren't repaired; see the report");
                }
            }
            MariaDbCommands::TestInstance { command } => {
                use xampp_toolbox::mariadb_update::control::{DbControl, InstanceMariaDb};
                let root = cli
                    .xampp_root
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("pass --xampp-root <test instance folder>"))?;
                let mut db = InstanceMariaDb::for_root(&root).ok_or_else(|| {
                    anyhow::anyhow!("{} isn't a test instance with a MariaDB", root.display())
                })?;
                db.root_password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                match command {
                    MariaDbTestInstanceCommands::Start => db.start()?,
                    MariaDbTestInstanceCommands::Stop => db.stop()?,
                }
                println!(
                    "{}: {}",
                    if matches!(command, MariaDbTestInstanceCommands::Start) {
                        "Started"
                    } else {
                        "Stopped"
                    },
                    db.describe()
                );
            }
        },
        Commands::PhpMyAdmin { command } => match command {
            PhpMyAdminCommands::Check => {
                let report = xampp_toolbox::phpmyadmin_update::inventory::check(
                    cli.xampp_root.as_deref(),
                    &work_root,
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                if !report.configuration_supported {
                    diagnostic_exit(
                        2,
                        "phpMyAdmin configuration has blockers; inspect its findings",
                    );
                }
            }
            PhpMyAdminCommands::Release {
                command: PhpMyAdminReleaseCommands::List { online },
            } => {
                let releases =
                    xampp_toolbox::phpmyadmin_update::release::choices(&work_root, online)?;
                println!("{}", serde_json::to_string_pretty(&releases)?);
            }
            PhpMyAdminCommands::Release {
                command: PhpMyAdminReleaseCommands::Pin { version, approve },
            } => {
                if let Some(root) = cli.xampp_root.as_deref() {
                    xampp_toolbox::safety_io::separate(root, &work_root)?;
                }
                let report =
                    xampp_toolbox::phpmyadmin_update::artifact::pin(&work_root, &version, approve)?;
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            PhpMyAdminCommands::Download { version } => {
                if let Some(root) = cli.xampp_root.as_deref() {
                    xampp_toolbox::safety_io::separate(root, &work_root)?;
                }
                let report =
                    xampp_toolbox::phpmyadmin_update::artifact::download(&work_root, &version)?;
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            PhpMyAdminCommands::Baseline { version, offline } => {
                if let Some(root) = cli.xampp_root.as_deref() {
                    xampp_toolbox::safety_io::separate(root, &work_root)?;
                }
                let report = xampp_toolbox::phpmyadmin_update::artifact::baseline(
                    &work_root, &version, offline,
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            PhpMyAdminCommands::WebCheck { version, port } => {
                let report = xampp_toolbox::phpmyadmin_update::web_check::check(
                    xampp_toolbox::phpmyadmin_update::web_check::WebCheckOptions {
                        xampp_root: cli.xampp_root.as_deref(),
                        work_root: &work_root,
                        version: &version,
                        port,
                    },
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            PhpMyAdminCommands::StorageCheck { version } => {
                let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                let report = xampp_toolbox::phpmyadmin_update::storage::check(
                    xampp_toolbox::phpmyadmin_update::storage::StorageOptions {
                        xampp_root: cli.xampp_root.as_deref(),
                        work_root: &work_root,
                        version: &version,
                        root_password: password.as_deref(),
                    },
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                if !report.storage_passed {
                    diagnostic_exit(2, "phpMyAdmin storage check failed; see reports/phpmyadmin-storage-check.json");
                }
            }
            PhpMyAdminCommands::StorageRecover {
                approve,
                confirm_root,
            } => {
                anyhow::ensure!(approve, "recovering the storage repair starts MariaDB and may put back database files; re-run with --approve");
                let root = cli
                    .xampp_root
                    .clone()
                    .map(Ok)
                    .unwrap_or_else(xampp_toolbox::discover::auto_detect_root)?;
                let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").unwrap_or_default();
                let report = xampp_toolbox::phpmyadmin_update::storage_repair::recover_stopped(
                    xampp_toolbox::phpmyadmin_update::storage_repair::RecoverOptions {
                        root: &root,
                        work: &work_root,
                        typed_path: &confirm_root,
                        approved: production_writes_allowed(approve),
                        password: &password,
                    },
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                println!("{}", report.message);
            }
            PhpMyAdminCommands::StorageRepair {
                version,
                approve,
                confirm_root,
                allow_offline_repair,
            } => {
                anyhow::ensure!(approve, "repairing storage changes database permissions and may stop MariaDB; re-run with --approve");
                let root = cli
                    .xampp_root
                    .clone()
                    .map(Ok)
                    .unwrap_or_else(xampp_toolbox::discover::auto_detect_root)?;
                let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").unwrap_or_default();
                let report = xampp_toolbox::phpmyadmin_update::storage_repair::repair(
                    xampp_toolbox::phpmyadmin_update::storage_repair::Options {
                        root: &root,
                        work: &work_root,
                        version: &version,
                        typed_path: &confirm_root,
                        approved: production_writes_allowed(approve),
                        allow_offline_repair,
                        password: &password,
                    },
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                if !report.storage_passed {
                    diagnostic_exit(2, &report.message);
                }
            }
            PhpMyAdminCommands::StorageStatus => {
                let status = match cli.xampp_root.as_deref() {
                    Some(root) => {
                        xampp_toolbox::phpmyadmin_update::storage_repair::recovery_status(
                            root, &work_root,
                        )?
                    }
                    None => xampp_toolbox::phpmyadmin_update::storage_repair::recovery_status_in(
                        &work_root,
                    )?,
                };
                println!("{}", serde_json::to_string_pretty(&status)?);
            }
            PhpMyAdminCommands::CreateMissingTables {
                version,
                approve,
                confirm_root,
            } => {
                anyhow::ensure!(approve, "creating storage tables requires --approve");
                let root = cli
                    .xampp_root
                    .clone()
                    .map(Ok)
                    .unwrap_or_else(xampp_toolbox::discover::auto_detect_root)?;
                let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                let report = xampp_toolbox::phpmyadmin_update::schema::create_missing(
                    &root,
                    &work_root,
                    &version,
                    &confirm_root,
                    production_writes_allowed(approve),
                    password.as_deref(),
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                if !report.storage_passed {
                    diagnostic_exit(2, "phpMyAdmin storage repair did not pass recheck; see reports/phpmyadmin-storage-check.json");
                }
            }
            PhpMyAdminCommands::Validate {
                version,
                port,
                allow_skipped_login,
                acknowledge_schema_change,
            } => {
                let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                let report = xampp_toolbox::phpmyadmin_update::validate::validate(
                    xampp_toolbox::phpmyadmin_update::validate::ValidateOptions {
                        xampp_root: cli.xampp_root.as_deref(),
                        work_root: &work_root,
                        version: &version,
                        password: password.as_deref(),
                        port,
                        allow_skipped_login,
                        acknowledge_schema_change,
                    },
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            PhpMyAdminCommands::Switch {
                version,
                approve,
                confirm_root,
                no_auto_rollback,
            } => {
                anyhow::ensure!(approve, "switching phpMyAdmin requires --approve");
                let password = std::env::var("XAMPP_TOOLBOX_DB_PASSWORD").ok();
                let report = xampp_toolbox::phpmyadmin_update::switch::switch(
                    xampp_toolbox::phpmyadmin_update::switch::SwitchOptions {
                        xampp_root: cli.xampp_root.as_deref(),
                        work_root: &work_root,
                        version: &version,
                        password: password.as_deref(),
                        typed_path: &confirm_root,
                        allow_production_writes: production_writes_allowed(approve),
                        auto_rollback: !no_auto_rollback,
                    },
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                // The switch's own reason, which the journal message may not carry.
                if report.outcome != "switched" {
                    let why = report
                        .reason
                        .clone()
                        .or_else(|| report.journal.message.clone())
                        .unwrap_or_else(|| "phpMyAdmin switch did not complete".into());
                    diagnostic_exit(2, &why);
                }
            }
            PhpMyAdminCommands::Rollback {
                approve,
                confirm_root,
            }
            | PhpMyAdminCommands::Recover {
                approve,
                confirm_root,
            } => {
                anyhow::ensure!(
                    approve,
                    "recovering/rolling back phpMyAdmin requires --approve"
                );
                let status = xampp_toolbox::phpmyadmin_update::switch::status(
                    cli.xampp_root.as_deref(),
                    &work_root,
                )?;
                let report = xampp_toolbox::phpmyadmin_update::switch::rollback(
                    &status.xampp_root,
                    &work_root,
                    &confirm_root,
                    production_writes_allowed(approve),
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                // Files back but unverified isn't a clean success for scripts.
                if report.restored_health_verified == Some(false) {
                    diagnostic_exit(
                        2,
                        report.message.as_deref().unwrap_or(
                            "phpMyAdmin was restored, but its health couldn't be verified",
                        ),
                    );
                }
            }
            PhpMyAdminCommands::Finalize {
                delete_old,
                approve,
                confirm_root,
            } => {
                anyhow::ensure!(
                    !delete_old || approve,
                    "deleting retained phpMyAdmin needs --approve and --confirm-root"
                );
                let status = xampp_toolbox::phpmyadmin_update::switch::status(
                    cli.xampp_root.as_deref(),
                    &work_root,
                )?;
                let report = xampp_toolbox::phpmyadmin_update::switch::finalize(
                    &status.xampp_root,
                    &work_root,
                    confirm_root.as_deref().unwrap_or(""),
                    production_writes_allowed(approve),
                    delete_old,
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            PhpMyAdminCommands::Status => println!(
                "{}",
                serde_json::to_string_pretty(&xampp_toolbox::phpmyadmin_update::switch::status(
                    cli.xampp_root.as_deref(),
                    &work_root
                )?)?
            ),
            PhpMyAdminCommands::TestInstanceCreate {
                destination,
                port,
                db_port,
            } => {
                let source = cli
                    .xampp_root
                    .clone()
                    .map(Ok)
                    .unwrap_or_else(xampp_toolbox::discover::auto_detect_root)?;
                let report = xampp_toolbox::phpmyadmin_update::test_instance::create(
                    &source,
                    &destination,
                    &work_root,
                    port,
                    db_port,
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            PhpMyAdminCommands::Prepare {
                version,
                offline,
                fix,
                allow_unsupported_php,
            } => {
                let report = xampp_toolbox::phpmyadmin_update::prepare::prepare(
                    xampp_toolbox::phpmyadmin_update::prepare::PrepareOptions {
                        xampp_root: cli.xampp_root.as_deref(),
                        work_root: &work_root,
                        version: &version,
                        offline,
                        fix_cookie_secret: fix
                            .iter()
                            .any(|f| matches!(f, PhpMyAdminFix::CookieSecret)),
                        allow_unsupported_php,
                        fix_cookie_auth: fix.iter().any(|f| matches!(f, PhpMyAdminFix::CookieAuth)),
                        fix_retired_settings: fix
                            .iter()
                            .any(|f| matches!(f, PhpMyAdminFix::RetiredSettings)),
                    },
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                if !report.ready_to_switch {
                    diagnostic_exit(2, "phpMyAdmin files prepared; runtime validation is still required; see reports/phpmyadmin-prepare.json");
                }
            }
        },
        Commands::Services { command } => {
            use xampp_toolbox::service_setup as setup;
            let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
            let status = setup::status(&root, &work_root)?;
            let (approve, typed, install) = match command {
                ServicesCommands::Status => {
                    println!("{}", serde_json::to_string_pretty(&status)?);
                    return Ok(());
                }
                ServicesCommands::Install {
                    approve,
                    confirm_root,
                } => (approve, confirm_root, true),
                ServicesCommands::Remove {
                    approve,
                    confirm_root,
                } => (approve, confirm_root, false),
            };
            if !approve {
                println!(
                    "Dry run, nothing changed. Would {} for {}.\nCurrent state: {}\nRe-run with --approve and --confirm-root to do it.",
                    if install {
                        format!(
                            "register {} and {} for whichever of Apache and MariaDB has no service yet",
                            setup::APACHE_SERVICE,
                            setup::MARIADB_SERVICE
                        )
                    } else {
                        "remove only the services recorded as created by XAMPP Toolbox".into()
                    },
                    root.display(),
                    serde_json::to_string(&status)?
                );
                return Ok(());
            }
            anyhow::ensure!(
                production_writes_allowed(approve),
                "changing services needs XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1 with --approve"
            );
            xampp_toolbox::component_swap::confirm_typed_root(
                typed.as_deref().unwrap_or_default(),
                &root,
            )?;
            let report = if install {
                setup::install(&root, &work_root)?
            } else {
                setup::remove(&root, &work_root)?
            };
            println!("{}", report.message);
        }
        Commands::Php { command } => match command {
            PhpCommands::Versions { command } => {
                use xampp_toolbox::php_update::{kept, switch};
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                match command {
                    PhpVersionsCommands::List => println!(
                        "{}",
                        serde_json::to_string_pretty(&kept::list(&root, &work_root)?)?
                    ),
                    PhpVersionsCommands::Install {
                        version,
                        approve,
                        confirm_root,
                        confirm_end_of_life,
                        download_matching_xdebug,
                    } => {
                        anyhow::ensure!(approve, "installing kept PHP requires --approve");
                        xampp_toolbox::php_update::release::pin_kept_php_release(
                            &work_root,
                            &version,
                            confirm_end_of_life,
                        )?;
                        let prepared =
                            xampp_toolbox::php_update::prepare::run_php_prepare_with_xdebug(
                                xampp_toolbox::php_update::prepare::PrepareOptions {
                                    xampp_root: Some(&root),
                                    work_root: &work_root,
                                    version: &version,
                                    run_test_server: true,
                                },
                                download_matching_xdebug,
                            )?;
                        xampp_toolbox::php_update::prepare::write_php_prepare_report(
                            &prepared, &work_root,
                        )?;
                        anyhow::ensure!(
                            prepared.ready,
                            "PHP preparation failed; see reports/php-prepare.json"
                        );
                        println!(
                            "Installed {}",
                            kept::install(
                                &root,
                                &work_root,
                                &version,
                                &confirm_root,
                                production_writes_allowed(approve),
                                confirm_end_of_life
                            )?
                            .display()
                        );
                    }
                    PhpVersionsCommands::Switch {
                        version,
                        approve,
                        confirm_root,
                        no_auto_rollback,
                    } => {
                        anyhow::ensure!(approve, "switching kept PHP requires --approve");
                        if let Some(ended) =
                            xampp_toolbox::php_update::release::version_end_of_life_label(
                                &version,
                                &work_root,
                                chrono::Local::now().date_naive(),
                            )
                        {
                            eprintln!("Warning: PHP {version} gets no security fixes ({ended}).");
                        }
                        let report = switch::run_kept_php_switch(switch::SwitchOptions {
                            xampp_root: Some(&root),
                            work_root: &work_root,
                            version: &version,
                            auto_rollback: !no_auto_rollback,
                            typed_root: &confirm_root,
                            allow_production_writes: production_writes_allowed(approve),
                        })?;
                        println!("{}", serde_json::to_string_pretty(&report)?);
                        if !matches!(report.outcome, switch::SwitchOutcome::Switched) {
                            diagnostic_exit(2, "PHP switch did not complete; see php status");
                        }
                    }
                    PhpVersionsCommands::Remove {
                        version,
                        approve,
                        confirm_root,
                    } => {
                        anyhow::ensure!(approve, "removing kept PHP requires --approve");
                        kept::remove(
                            &root,
                            &work_root,
                            &version,
                            &confirm_root,
                            production_writes_allowed(approve),
                        )?;
                        println!("Removed kept PHP {version}");
                    }
                }
            }
            PhpCommands::Settings { command } => {
                use xampp_toolbox::php_update::{settings, settings_apply};
                match command {
                    PhpSettingsCommands::Show => {
                        let root =
                            xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                        println!("{}", serde_json::to_string_pretty(&settings::read(&root)?)?)
                    }
                    PhpSettingsCommands::Set {
                        values,
                        approve,
                        confirm_root,
                    } => {
                        if !approve {
                            anyhow::bail!("changing PHP settings requires --approve");
                        }
                        let root =
                            xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                        let view = settings::read(&root)?;
                        let mut changes = settings::SettingsChanges::default();
                        for value in values {
                            let (key, value) = value
                                .split_once('=')
                                .ok_or_else(|| anyhow::anyhow!("expected key=value"))?;
                            if changes
                                .settings
                                .insert(key.to_string(), value.to_string())
                                .is_some()
                            {
                                anyhow::bail!("duplicate setting {key}");
                            }
                        }
                        let report = settings_apply::apply(
                            &root,
                            &work_root,
                            &confirm_root,
                            &view.ini_hash,
                            &changes,
                            production_writes_allowed(approve),
                        )?;
                        println!("{}", serde_json::to_string_pretty(&report)?);
                        if report.outcome != "verified" {
                            diagnostic_exit(2, "PHP settings were not applied; inspect the report");
                        }
                    }
                    PhpSettingsCommands::Recover {
                        approve,
                        confirm_root,
                    } => {
                        if !approve {
                            anyhow::bail!("recovery requires --approve");
                        }
                        let journal = settings_apply::load_journal(&work_root)?
                            .ok_or_else(|| anyhow::anyhow!("no PHP settings recovery available"))?;
                        let report = settings_apply::recover(
                            &journal.xampp_root,
                            &work_root,
                            &confirm_root,
                            production_writes_allowed(approve),
                        )?;
                        println!("{}", serde_json::to_string_pretty(&report)?);
                    }
                }
            }
            PhpCommands::Extensions { command } => {
                use xampp_toolbox::php_update::{settings, settings_apply};
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                let view = settings::read(&root)?;
                let enabled = matches!(&command, PhpExtensionsCommands::Enable { .. });
                match command {
                    PhpExtensionsCommands::List => {
                        println!("{}", serde_json::to_string_pretty(&view.extensions)?)
                    }
                    PhpExtensionsCommands::Enable {
                        name,
                        approve,
                        confirm_root,
                    }
                    | PhpExtensionsCommands::Disable {
                        name,
                        approve,
                        confirm_root,
                    } => {
                        if !approve {
                            anyhow::bail!("changing PHP extensions requires --approve");
                        }
                        let mut changes = settings::SettingsChanges::default();
                        changes.extensions.insert(name, enabled);
                        let report = settings_apply::apply(
                            &root,
                            &work_root,
                            &confirm_root,
                            &view.ini_hash,
                            &changes,
                            production_writes_allowed(approve),
                        )?;
                        println!("{}", serde_json::to_string_pretty(&report)?);
                        if report.outcome != "verified" {
                            diagnostic_exit(
                                2,
                                "PHP extensions were not applied; inspect the report",
                            );
                        }
                    }
                }
            }
            PhpCommands::Xdebug { command } => {
                use xampp_toolbox::php_update::{settings, settings_apply, xdebug};
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                let install = matches!(&command, PhpXdebugCommands::Install { .. });
                match command {
                    PhpXdebugCommands::Status => println!(
                        "{}",
                        serde_json::to_string_pretty(&xdebug::status(&root, &work_root)?)?
                    ),
                    PhpXdebugCommands::Install {
                        approve,
                        confirm_root,
                    }
                    | PhpXdebugCommands::Remove {
                        approve,
                        confirm_root,
                    } => {
                        if !approve {
                            anyhow::bail!("changing Xdebug requires --approve");
                        }
                        let action = if install { "install" } else { "remove" };
                        if install {
                            eprintln!("Xdebug slows requests and can connect to a debugger on port 9003; use it only on a trusted local server.");
                        }
                        let view = settings::read(&root)?;
                        let changes = settings::SettingsChanges {
                            xdebug: Some(action.to_string()),
                            ..Default::default()
                        };
                        let report = settings_apply::apply(
                            &root,
                            &work_root,
                            &confirm_root,
                            &view.ini_hash,
                            &changes,
                            production_writes_allowed(approve),
                        )?;
                        println!("{}", serde_json::to_string_pretty(&report)?);
                        if report.outcome != "verified" {
                            diagnostic_exit(2, "Xdebug change was not applied; inspect the report");
                        }
                    }
                }
            }
            PhpCommands::Check => {
                let report = xampp_toolbox::php_update::inventory::run_php_check(
                    cli.xampp_root.as_deref(),
                    &work_root,
                )?;
                let path = xampp_toolbox::php_update::inventory::write_php_check_report(
                    &report, &work_root,
                )?;
                print_php_check(&report);
                println!("Report: {}", path.display());
                if !report.update_supported {
                    diagnostic_exit(2, "PHP check has blockers; inspect its report");
                }
            }
            PhpCommands::Release { command } => match command {
                PhpReleaseCommands::List { online } => {
                    use xampp_toolbox::php_update::release;
                    if online {
                        let today = chrono::Local::now().date_naive();
                        for b in release::fetch_available_builds()? {
                            let eol = release::end_of_life_label(&b, &work_root, today)
                                .map(|l| format!(" — {l}, can't be pinned"))
                                .unwrap_or_default();
                            println!(
                                "PHP {} ({}) {} {}{eol}",
                                b.version,
                                b.build,
                                b.zip_name,
                                b.size_label.as_deref().unwrap_or_default()
                            );
                        }
                    } else {
                        let pins = release::load_pinned(&work_root);
                        if pins.is_empty() {
                            println!("No PHP builds pinned. Pin one with `php release pin <line>`, e.g. `php release pin 8.3 --approve`.");
                        }
                        for p in pins {
                            println!(
                                "PHP {} ({}) sha256 {}",
                                p.version, p.build, p.expected_sha256
                            );
                        }
                    }
                }
                PhpReleaseCommands::Pin { version, approve } => {
                    let report = xampp_toolbox::php_update::release::pin_php_release(
                        &work_root, &version, approve,
                    )?;
                    println!("PHP {}: {}", report.version, report.zip_name);
                    println!(
                        "Download: {} ({} bytes)",
                        report.archive_path.display(),
                        report.archive_bytes
                    );
                    println!("SHA-256 {} matches both published hashes", report.sha256);
                    if report.pinned {
                        println!("Pinned in known-php-releases.json");
                    } else {
                        println!("Not pinned: re-run with --approve to trust this build");
                    }
                }
            },
            PhpCommands::Download { version } => {
                let release = xampp_toolbox::php_update::release::find_pinned(&work_root, &version)
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "no pinned PHP build matches {version}; pin one first with `php release pin {version} --approve`"
                        )
                    })?;
                let dir =
                    xampp_toolbox::php_update::release::download_and_extract(&work_root, &release)?;
                println!("PHP {} extracted to {}", release.version, dir.display());
            }
            PhpCommands::Prepare {
                version,
                no_test_server,
                download_matching_xdebug,
            } => {
                use xampp_toolbox::php_update::inventory::FindingLevel;
                use xampp_toolbox::php_update::prepare;
                let report = prepare::run_php_prepare_with_xdebug(
                    prepare::PrepareOptions {
                        xampp_root: cli.xampp_root.as_deref(),
                        work_root: &work_root,
                        version: &version,
                        run_test_server: !no_test_server,
                    },
                    download_matching_xdebug,
                )?;
                let path = prepare::write_php_prepare_report(&report, &work_root)?;
                println!(
                    "PHP {} -> {} prepared in {}",
                    report.current_version.as_deref().unwrap_or("?"),
                    report.target_version,
                    report.prepared_dir.display()
                );
                if let Some(t) = &report.test_server {
                    println!(
                        "Test web server: {}",
                        if t.ok {
                            format!(
                                "PHP {} as an Apache module",
                                t.php_version.as_deref().unwrap_or("?")
                            )
                        } else {
                            t.detail.clone().unwrap_or_default()
                        }
                    );
                }
                for f in &report.findings {
                    let label = match f.level {
                        FindingLevel::Blocker => "BLOCKER",
                        FindingLevel::Warning => "WARNING",
                        FindingLevel::Info => "INFO",
                    };
                    println!("[{label}] {}", f.message);
                }
                println!(
                    "Ready to switch: {}",
                    if report.ready { "yes" } else { "no" }
                );
                println!("Report: {}", path.display());
                if !report.ready {
                    diagnostic_exit(2, "PHP preparation is not ready; inspect its report");
                }
            }
            PhpCommands::Switch {
                version,
                approve,
                confirm_root,
                no_auto_rollback,
            } => {
                use xampp_toolbox::php_update::switch;
                if !approve {
                    anyhow::bail!("switching PHP changes the install; re-run with --approve");
                }
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                xampp_toolbox::component_swap::confirm_typed_root(&confirm_root, &root)?;
                let report = switch::run_php_switch(switch::SwitchOptions {
                    xampp_root: Some(&root),
                    work_root: &work_root,
                    version: &version,
                    auto_rollback: !no_auto_rollback,
                    typed_root: &confirm_root,
                    allow_production_writes: production_writes_allowed(approve),
                })?;
                println!(
                    "PHP {} -> {} ({})",
                    report.from_version, report.to_version, report.apache
                );
                println!(
                    "Website PHP before: {}, after: {}",
                    report
                        .website_php_before
                        .as_deref()
                        .unwrap_or("not reported"),
                    report
                        .website_php_after
                        .as_deref()
                        .unwrap_or("not reported")
                );
                match &report.outcome {
                    switch::SwitchOutcome::Switched => {
                        println!(
                            "Switched. The previous PHP is kept in {}.",
                            report.previous_dir.display()
                        );
                        println!("Run `php finalize --delete-old --confirm-root <folder>` once you're happy, or `php rollback --approve --confirm-root <folder>` to go back.");
                    }
                    switch::SwitchOutcome::RolledBack { reason } => {
                        println!("Failed and rolled back: {reason}");
                        diagnostic_exit(2, reason);
                    }
                    switch::SwitchOutcome::NeedsRollback { reason } => {
                        println!("Failed and NOT rolled back: {reason}");
                        println!("Run `php rollback --approve --confirm-root <folder>` to put the previous PHP back.");
                        diagnostic_exit(3, reason);
                    }
                }
            }
            PhpCommands::Rollback {
                approve,
                confirm_root,
            } => {
                if !approve {
                    anyhow::bail!("rolling back changes the install; re-run with --approve");
                }
                let root = xampp_toolbox::component_swap::recovery_root(
                    cli.xampp_root.as_deref(),
                    &work_root,
                    xampp_toolbox::component_swap::Component::Php,
                )?;
                xampp_toolbox::component_swap::confirm_typed_root(&confirm_root, &root)?;
                let journal = xampp_toolbox::php_update::switch::rollback(
                    Some(&root),
                    &work_root,
                    &confirm_root,
                    production_writes_allowed(approve),
                )?;
                println!(
                    "PHP {} is back; {} was moved aside.",
                    journal.from_version, journal.to_version
                );
                if let Some(failed) = &journal.failed_dir {
                    println!(
                        "The new PHP is in {} until `php finalize --delete-old`.",
                        failed.display()
                    );
                }
            }
            PhpCommands::Finalize {
                delete_old,
                keep_installed,
                confirm_root,
                approve,
            } => {
                let root = xampp_toolbox::mariadb_update::resolve_root(cli.xampp_root.as_deref())?;
                if delete_old || keep_installed {
                    let typed = confirm_root.as_deref().ok_or_else(|| anyhow::anyhow!(
                        "deleting the previous PHP ends the rollback window; pass --confirm-root <folder>"
                    ))?;
                    xampp_toolbox::component_swap::confirm_typed_root(typed, &root)?;
                }
                let report = xampp_toolbox::php_update::switch::finalize_with_keep(
                    cli.xampp_root.as_deref(),
                    &work_root,
                    confirm_root.as_deref(),
                    delete_old,
                    keep_installed,
                    production_writes_allowed(approve),
                )?;
                for d in &report.deleted {
                    println!("Deleted {}", d.display());
                }
                for k in &report.kept {
                    println!("Kept {}", k.display());
                }
                println!(
                    "Journal archived to {}",
                    report.journal_archived_to.display()
                );
            }
            PhpCommands::Status => {
                match xampp_toolbox::php_update::switch::load_journal(&work_root)? {
                    Some(j) => {
                        println!(
                            "PHP {} -> {} in {}: {:?}",
                            j.from_version,
                            j.to_version,
                            j.xampp_root.display(),
                            j.step
                        );
                        if let Some(m) = &j.message {
                            println!("Last error: {m}");
                        }
                    }
                    None => println!("No PHP update in progress."),
                }
            }
            PhpCommands::TestInstance { command } => {
                use xampp_toolbox::php_update::test_instance::{
                    self, ApacheControl, InstanceApache,
                };
                match command {
                    TestInstanceCommands::Create {
                        to,
                        port,
                        ssl_port,
                        db_port,
                    } => {
                        let source = match cli.xampp_root.clone() {
                            Some(p) => p,
                            None => xampp_toolbox::discover::auto_detect_root()?,
                        };
                        let instance = test_instance::create(&source, &to, port, ssl_port)?;
                        println!(
                            "Test instance of {} created in {} (port {}{}).",
                            instance.source.display(),
                            to.display(),
                            instance.port,
                            instance
                                .ssl_port
                                .map(|p| format!(", HTTPS {p}"))
                                .unwrap_or_default()
                        );
                        if let Some(db_port) = db_port {
                            xampp_toolbox::mariadb_update::control::add_to_test_instance(
                                &to, db_port,
                            )?;
                            println!("Test MariaDB on 127.0.0.1:{db_port}, data from XAMPP's empty template. Start it with `mariadb test-instance start`.");
                        }
                        println!("Use it with --xampp-root {}", to.display());
                    }
                    TestInstanceCommands::Start | TestInstanceCommands::Stop => {
                        let root = cli.xampp_root.clone().ok_or_else(|| {
                            anyhow::anyhow!("pass --xampp-root <test instance folder>")
                        })?;
                        xampp_toolbox::php_update::test_instance::require_genuine(&root)?;
                        let apache = InstanceApache::for_root(&root).ok_or_else(|| {
                            anyhow::anyhow!("{} isn't a test instance", root.display())
                        })?;
                        if matches!(command, TestInstanceCommands::Start) {
                            apache.start()?;
                            println!("Started: {}", apache.describe());
                        } else {
                            apache.stop()?;
                            println!("Stopped: {}", apache.describe());
                        }
                    }
                }
            }
        },
        Commands::Https { command } => run_https(command, cli.xampp_root.as_deref(), &work_root)?,
        Commands::Sites { command } => run_sites(command, cli.xampp_root.as_deref(), &work_root)?,
        Commands::Release { command } => match command {
            ReleaseCommands::List { online } => {
                if online {
                    let discovered = fetch_available_versions()?;
                    let pinned = load_known_releases(&work_root);
                    println!("{:<10} {:>10} {:<10} ZIP", "VERSION", "SIZE(MB)", "PINNED");
                    for r in &discovered {
                        let is_pinned = pinned.iter().any(|p| p.version == r.version);
                        let size_mb = r
                            .size_bytes
                            .map(|b| format!("{}", b / 1_000_000))
                            .unwrap_or_else(|| "?".into());
                        println!(
                            "{:<10} {:>10} {:<10} {}",
                            r.version,
                            size_mb,
                            if is_pinned { "yes" } else { "no" },
                            r.zip_name
                        );
                    }
                    println!("\nUnpinned versions are not trusted by `stage` yet — run `release pin <version> --approve` first.");
                } else {
                    let pinned = load_known_releases(&work_root);
                    println!("{:<10} ZIP", "VERSION");
                    for r in &pinned {
                        println!("{:<10} {}", r.version, r.zip_name);
                    }
                    println!("\n(`release list --online` shows the live SourceForge list, including versions not yet pinned.)");
                }
            }
            ReleaseCommands::Pin {
                version,
                approve,
                without_feed_md5,
                expected_sha256,
            } => {
                let report = pin_version_expecting(
                    &work_root,
                    &version,
                    approve,
                    without_feed_md5,
                    expected_sha256.as_deref(),
                )?;
                println!("Archive: {}", report.archive_path.display());
                println!("SHA256:  {}", report.sha256);
                println!("Trust:   {}", report.trust_note);
                println!(
                    "SourceForge MD5 cross-check: {}",
                    if report.sourceforge_md5_matched {
                        "matched"
                    } else {
                        "unavailable"
                    }
                );
                // SHA256 (computed locally from the actual download) is still
                // the real trust anchor either way — this is weaker than a
                // cross-checked pin, not unsafe, but easy to miss among the
                // other printed lines unless it's called out on its own.
                if !report.sourceforge_md5_matched {
                    eprintln!(
                        "WARNING: no MD5 published in the SourceForge feed for {} to cross-check \
                         against — {} on SHA256 alone. Worth double-checking this is really the \
                         official XAMPP build before relying on it in production runbooks.",
                        report.version,
                        if report.pinned { "pinned" } else { "would pin" }
                    );
                }
                println!(
                    "Note: the SHA256 comes from this download and only guards later re-downloads; \
                     SourceForge's MD5 is a cross-check from the same host."
                );
                if report.pinned {
                    println!("Pinned {} into known-releases.json — `stage --version {}` will now trust it.", report.version, report.version);
                } else {
                    println!("Not pinned (preview only) — rerun with --approve to trust this hash for `stage --version {}`.", report.version);
                }
            }
        },
        Commands::Rehearse {
            staged_version,
            rollback_root,
        } => {
            let production = cli
                .xampp_root
                .or_else(|| discover(None).ok().map(|i| i.root))
                .ok_or_else(|| anyhow::anyhow!("pass --xampp-root"))?;
            let report = run_rehearsal(RehearseOptions {
                work_root: work_root.clone(),
                production_root: production.clone(),
                staged_version,
                rollback_root: resolve_rollback_cli(&production, rollback_root)?,
            })?;
            println!("Decision: {}", report.decision);
            println!("Report: {}", report.report_path.display());
            for c in &report.checks {
                println!(
                    "[{}] {} — {}",
                    status_label_rehearse(&c.status),
                    c.name,
                    c.detail
                );
            }
            if report.decision == "NO_GO" {
                diagnostic_exit(2, "Cutover decision is NO_GO; inspect its report");
            }
        }
    }

    Ok(())
}

fn diagnostic_exit(code: i32, reason: &str) -> ! {
    xampp_toolbox::diagnostics::record("exit", "cli", &format!("exit code {code}: {reason}"));
    std::process::exit(code)
}

fn status_label_rehearse(s: &xampp_toolbox::rehearse::CheckStatus) -> &'static str {
    use xampp_toolbox::rehearse::CheckStatus;
    match s {
        CheckStatus::Pass => "PASS",
        CheckStatus::Review => "REVIEW",
        CheckStatus::Blocker => "BLOCK",
        CheckStatus::Info => "INFO",
    }
}

fn mailpit_common<'a>(
    root: &'a std::path::Path,
    work_root: &'a std::path::Path,
    approve: bool,
    typed: &'a str,
) -> anyhow::Result<xampp_toolbox::mailpit_update::Common<'a>> {
    if !approve {
        anyhow::bail!("this changes the install; re-run with --approve");
    }
    Ok(xampp_toolbox::mailpit_update::Common {
        xampp_root: Some(root),
        work_root,
        typed_root: typed,
        allow_production_writes: production_writes_allowed(approve),
    })
}

fn print_mailpit_check(c: &xampp_toolbox::mailpit_update::check::MailpitCheck) {
    println!("{}", c.status);
    if let Some(i) = &c.installed {
        println!("Folder: {}", i.dir.display());
        println!("Ports: mail {} and web page {}", i.ports.smtp, i.ports.http);
    }
    for r in &c.running {
        println!("Running: PID {} ({})", r.pid, r.exe.display());
    }
    for (what, p) in [("Mail", &c.smtp), ("Web page", &c.http)] {
        match &p.holder_words {
            Some(who) => println!("{what} port {}: held by {who}", p.port),
            None => println!("{what} port {}: free", p.port),
        }
    }
    if let Some(b) = &c.smtp.banner {
        println!("Port {} greets with: {b}", c.smtp.port);
    }
    match &c.task {
        Some(t) => println!(
            "Task {}: {}{}{}",
            t.name,
            if t.info.enabled {
                "enabled"
            } else {
                "disabled"
            },
            if t.ours { "" } else { ", runs another program" },
            t.info
                .last_result
                .as_ref()
                .map(|r| format!(", last result {r}"))
                .unwrap_or_default()
        ),
        None => println!("Start with Windows: not set up"),
    }
    match &c.mercury {
        Some(m) => {
            let state = match m.power_journal_state {
                Some(xampp_toolbox::component_power::PowerState::Off) => "turned off",
                Some(_) => "mid-change",
                None => "as it was installed",
            };
            println!("Mercury: {state}");
        }
        None => println!("Mercury: not installed"),
    }
    if c.php_routing.ini_found {
        println!(
            "PHP sends mail to {}:{}",
            c.php_routing
                .smtp_host
                .as_deref()
                .unwrap_or("localhost (default)"),
            c.php_routing.smtp_port.unwrap_or(25)
        );
    }
    if !c.pinned.is_empty() {
        println!("Pinned releases: {}", c.pinned.join(", "));
    }
    for w in &c.warnings {
        println!("Warning: {w}");
    }
}

fn print_filezilla_check(c: &xampp_toolbox::filezilla_update::FileZillaCheck) {
    println!("XAMPP folder: {}", c.xampp_root.display());
    if !c.installed {
        println!("FileZilla 0.9: no FileZillaFTP folder");
    } else {
        println!(
            "FileZilla 0.9: {}",
            c.version.as_deref().unwrap_or("version unknown")
        );
        if c.services.is_empty() {
            println!("  Windows service: none registered from FileZillaFTP");
        }
        for s in &c.services {
            println!(
                "  Windows service {}: start type {}, {}",
                s.name,
                s.start_type.map_or("unknown", |t| t.label()),
                match s.running {
                    Some(true) => "running",
                    Some(false) => "stopped",
                    None => "state unknown",
                }
            );
        }
        for p in &c.control_panel_processes {
            println!("  Running outside a service (Control Panel): {p}");
        }
        println!(
            "  Starts with the Control Panel: {}",
            match c.autostart.as_deref().map(str::trim) {
                Some("1") => "yes",
                Some(_) => "no",
                None => "not set",
            }
        );
        match (&c.settings, &c.settings_error) {
            (Some(s), _) => {
                let ports: Vec<String> = s.ftp_ports.iter().map(u16::to_string).collect();
                println!(
                    "  FTP ports: {}; admin port: {}",
                    ports.join(", "),
                    s.admin_port
                );
                if s.pasv.on {
                    println!(
                        "  Passive ports: {}-{}",
                        s.pasv.min.map_or("?".into(), |p| p.to_string()),
                        s.pasv.max.map_or("?".into(), |p| p.to_string())
                    );
                }
                println!("  TLS: {}", if s.ssl.enabled { "on" } else { "off" });
                println!("  Users: {}; groups: {}", s.users.len(), s.groups.len());
            }
            (None, Some(e)) => println!("  Settings: couldn't be read ({e})"),
            (None, None) => println!("  Settings: no settings file"),
        }
    }
    if c.v1_services.is_empty() {
        println!("FileZilla Server 1.x: no Windows service found");
    }
    for s in &c.v1_services {
        println!(
            "FileZilla Server 1.x service {}: start type {}, {}, version {}, {}",
            s.name,
            s.start_type.map_or("unknown", |t| t.label()),
            match s.running {
                Some(true) => "running",
                Some(false) => "stopped",
                None => "state unknown",
            },
            s.version.as_deref().unwrap_or("unknown"),
            s.image_path
        );
    }
    match &c.v1_settings_dir {
        Some(p) => println!("1.x settings folder: {}", p.display()),
        None => println!("1.x settings folder: not found"),
    }
    match &c.saved_copy {
        Some(p) => println!("Saved copy of the 0.9 settings: {}", p.display()),
        None => {
            println!("Saved copy of the 0.9 settings: none yet (run `filezilla save-settings`)")
        }
    }
    match &c.ftp_banner {
        Some(b) => println!("FTP port {} answers: {b}", c.ftp_port),
        None => println!("FTP port {}: nothing answers", c.ftp_port),
    }
    match &c.ftp_holder {
        xampp_toolbox::filezilla_update::verify::PortHolder::Programs(list) => {
            for p in list {
                println!(
                    "FTP port {} is held by PID {} ({})",
                    c.ftp_port,
                    p.pid,
                    p.exe.as_deref().unwrap_or("program not identified")
                );
            }
        }
        xampp_toolbox::filezilla_update::verify::PortHolder::Unknown => {
            println!(
                "FTP port {}: the listening program couldn't be read",
                c.ftp_port
            )
        }
        xampp_toolbox::filezilla_update::verify::PortHolder::Nobody => {}
    }
}

fn print_other_check(
    root: &std::path::Path,
    reports: &[xampp_toolbox::component_power::ComponentCheck],
) {
    println!("XAMPP folder: {}", root.display());
    if reports.is_empty() {
        println!("No FileZilla Server, Mercury or Tomcat folder found.");
    }
    for r in reports {
        let c = &r.component;
        println!();
        println!(
            "{}: {}",
            c.name,
            c.version.as_deref().unwrap_or("version unknown")
        );
        println!(
            "  Support: {}. {}",
            xampp_toolbox::tomcat_update::inventory::support_words(&c.status),
            c.note
        );
        if r.services.is_empty() {
            println!("  Windows service: none registered from {}", c.folder);
        }
        for s in &r.services {
            println!(
                "  Windows service {}: start type {}, {}",
                s.name,
                s.start_type.map_or("unknown", |t| t.label()),
                match s.running {
                    Some(true) => "running",
                    Some(false) => "stopped",
                    None => "state unknown",
                }
            );
        }
        for p in &r.control_panel_processes {
            println!("  Running outside a service (Control Panel): {p}");
        }
        println!(
            "  Starts with the Control Panel: {}",
            match r.autostart.as_deref() {
                Some("0") => "no",
                Some(_) => "yes",
                None => "not set",
            }
        );
        if let Some(state) = r.power_journal_state {
            println!("  Turn off record: {state:?}");
        }
        if let Some(w) = &r.support_warning {
            println!("  Warning: {w}");
        }
    }
}

fn print_tomcat_prepare(r: &xampp_toolbox::tomcat_update::prepare::TomcatPrepareReport) {
    use xampp_toolbox::tomcat_update::prepare::ServerXmlMode;
    println!(
        "Tomcat {} -> {} prepared in {}",
        r.from_version,
        r.target_version,
        r.prepared_dir.display()
    );
    println!(
        "Line change: {}. Web apps converted from javax to jakarta: {}.",
        if r.line_change { "yes" } else { "no" },
        if r.javax_conversion { "yes" } else { "no" }
    );
    if let Some(j) = &r.java {
        println!("Tested with: {j}");
    }
    println!(
        "server.xml: {}",
        match r.server_xml_mode {
            ServerXmlMode::Carried => "yours, as it was",
            ServerXmlMode::NewWithOldPorts =>
                "the new Tomcat's own, with your ports and AJP connector",
        }
    );
    for c in &r.carried {
        println!("[CARRIED] {c}");
    }
    for c in &r.replaced_conf {
        println!("[REPLACED] {c}");
    }
    for a in &r.own_apps {
        println!(
            "[OWN APP] {} -> {}\\{}{}",
            a.name,
            a.destination,
            a.entries.join(", "),
            a.note
                .as_ref()
                .map(|n| format!(" ({n})"))
                .unwrap_or_default()
        );
    }
    for x in &r.review {
        println!("[REVIEW] {x}");
    }
    if let Some(n) = &r.service_script_note {
        println!("[SERVICE SCRIPT] {n}");
    }
    if let Some(c) = &r.configtest {
        println!(
            "configtest: {}",
            if c.ok() {
                "no SEVERE lines".to_owned()
            } else if let Some(e) = &c.error {
                format!("did not run ({e})")
            } else {
                format!(
                    "{}, exit code {}",
                    xampp_toolbox::plural(c.severe.len(), "SEVERE line"),
                    c.exit_code.unwrap_or(-1)
                )
            }
        );
        for l in c.severe.iter().chain(c.warnings.iter()) {
            println!("  {l}");
        }
    }
    if let Some(t) = &r.test {
        println!(
            "Test copy: {}",
            match (t.started, t.root_status) {
                (true, Some(s)) => format!(
                    "started on 127.0.0.1:{}, GET / answered {s}",
                    t.http_port.unwrap_or(0)
                ),
                (true, None) => "started but GET / got no answer".to_owned(),
                (false, _) => "not started".to_owned(),
            }
        );
        for a in &t.apps {
            println!(
                "  {} {}: {}",
                a.name,
                a.context,
                a.status
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "no answer".into())
            );
        }
        for n in &t.notes {
            println!("  {n}");
        }
        if let Some(p) = &t.logs_saved_to {
            println!("  Logs: {}", p.display());
        }
    }
    for w in &r.warnings {
        println!("[WARNING] {w}");
    }
    for b in &r.blockers {
        println!("[BLOCKER] {b}");
    }
    println!("Ready to switch: {}", if r.ready { "yes" } else { "no" });
    if let Some(p) = &r.report_path {
        println!("Report: {}", p.display());
    }
}

fn print_tomcat_switch(r: &xampp_toolbox::tomcat_update::switch::SwitchReport) {
    use xampp_toolbox::tomcat_update::switch::{RunMode, SwitchOutcome};
    println!(
        "Tomcat {} -> {} ({})",
        r.from_version,
        r.to_version,
        match (&r.mode, &r.service) {
            (RunMode::Service, Some(name)) => format!("Windows service {name}"),
            _ => "started from the XAMPP Control Panel".to_owned(),
        }
    );
    for c in &r.root_file_changes {
        println!("  Changed {c}");
    }
    for c in &r.service_changes {
        println!("  Changed service {c}");
    }
    if !r.baseline.is_empty() || !r.after.is_empty() {
        println!(
            "  Pages answering before: {}, after: {}",
            xampp_toolbox::tomcat_update::watch::passing_count(&r.baseline),
            xampp_toolbox::tomcat_update::watch::passing_count(&r.after)
        );
    }
    if let Some(v) = &r.verification {
        println!(
            "  Test start of the new Tomcat on port {}: {}",
            v.http_port.map_or("?".into(), |p| p.to_string()),
            v.probes
                .iter()
                .map(|p| format!("{} -> {}", p.url, p.describe()))
                .collect::<Vec<_>>()
                .join("; ")
        );
        for s in &v.severe {
            println!("  SEVERE: {s}");
        }
    }
    for w in &r.warnings {
        println!("  Note: {w}");
    }
    for g in &r.regressions {
        println!("  Regression: {g}");
    }
    match &r.outcome {
        SwitchOutcome::Switched => {
            println!(
                "Switched. The previous Tomcat is kept in {}.",
                r.previous_dir.display()
            );
            println!("Run `tomcat finalize --delete-old --approve --confirm-root <folder>` once you're happy, or `tomcat rollback --approve --confirm-root <folder>` to go back.");
        }
        SwitchOutcome::RolledBack { reason } => println!("Failed and rolled back: {reason}"),
        SwitchOutcome::NeedsRollback { reason } => {
            println!("Failed and NOT rolled back: {reason}");
            println!("Run `tomcat rollback --approve --confirm-root <folder>` to put the previous Tomcat back.");
        }
    }
}

fn print_tomcat_check(r: &xampp_toolbox::tomcat_update::inventory::TomcatCheck) {
    use xampp_toolbox::tomcat_update::inventory::{support_words, AjpState, FindingLevel};
    use xampp_toolbox::tomcat_update::java::java_label;
    println!("XAMPP folder: {}", r.xampp_root.display());
    let Some(c) = &r.component else {
        println!("Tomcat isn't installed here (no tomcat folder).");
        return;
    };
    println!(
        "Tomcat: {}",
        c.version.as_deref().unwrap_or("version unknown")
    );
    println!("  Support: {}. {}", support_words(&c.status), c.note);
    println!("Java");
    let cp = &r.control_panel_java;
    match (&cp.key, &cp.java) {
        (Some(key), Some(j)) => println!(
            "  Control Panel start: {} (from HKLM\\{key}{})",
            j.describe(),
            if cp.environment_home.is_some() {
                format!(", overridden by {}", cp.variable)
            } else {
                String::new()
            }
        ),
        (Some(key), None) => println!("  Control Panel start: no JavaHome under HKLM\\{key}"),
        (None, _) => {
            println!("  Control Panel start: no Java found (none of the six registry keys exists)")
        }
    }
    if r.service_java.is_empty() {
        println!("  Service: none registered from the tomcat folder");
    }
    for s in &r.service_java {
        match (&s.jvm, s.auto) {
            (_, true) => println!(
                "  Service {}: Java set to auto (procrun looks one up itself)",
                s.service
            ),
            (Some(_), false) => println!("  Service {}: {}", s.service, java_label(&s.java)),
            (None, _) => println!(
                "  Service {}: Java settings not found in the registry",
                s.service
            ),
        }
    }
    for s in &r.services {
        println!(
            "  Windows service {}: start type {}, {}",
            s.name,
            s.start_type.map_or("unknown", |t| t.label()),
            match s.running {
                Some(true) => "running",
                Some(false) => "stopped",
                None => "state unknown",
            }
        );
    }
    for p in &r.control_panel_processes {
        println!("  Running outside a service (Control Panel): {p}");
    }
    match &r.ajp {
        AjpState::Absent => println!("AJP: no connector in server.xml"),
        AjpState::Commented => println!("AJP: off (the connector is commented out)"),
        AjpState::Enabled {
            port,
            address,
            has_secret,
            ..
        } => println!(
            "AJP: on{}{}, {}",
            port.map(|p| format!(", port {p}")).unwrap_or_default(),
            address
                .as_ref()
                .map(|a| format!(", address {a}"))
                .unwrap_or_default(),
            if *has_secret {
                "with a secret"
            } else {
                "no secret"
            }
        ),
    }
    if r.own_webapps.is_empty() {
        println!("Your own web apps: none");
    } else {
        println!("Your own web apps: {}", r.own_webapps.join(", "));
    }
    for f in &r.findings {
        println!(
            "{}: {}",
            if f.level == FindingLevel::Warning {
                "Warning"
            } else {
                "Note"
            },
            f.message
        );
    }
    println!(
        "{}",
        if r.targets.is_empty() {
            "Update targets: none"
        } else {
            "Update targets"
        }
    );
    for t in &r.targets {
        let kind = if t.kind == "same_line" {
            "newer patch"
        } else {
            "newer line"
        };
        match &t.refusal {
            None => println!(
                "  Tomcat {} ({kind}): can be chosen; needs Java {}{}",
                t.line,
                t.java_needed,
                t.latest_known
                    .as_ref()
                    .map(|v| format!(", {v} was newest when recorded"))
                    .unwrap_or_default()
            ),
            Some(why) => println!("  Tomcat {} ({kind}): can't be chosen. {why}", t.line),
        }
        if let Some(w) = &t.warning {
            println!("    {w}");
        }
    }
}

fn print_php_check(r: &xampp_toolbox::php_update::inventory::PhpCheckReport) {
    use xampp_toolbox::php_update::inventory::FindingLevel;
    println!("XAMPP folder: {}", r.xampp_root.display());
    match &r.cli {
        Some(c) => println!(
            "php.exe: PHP {} ({}, {}{})",
            c.version,
            if c.thread_safe {
                "thread safe"
            } else {
                "not thread safe"
            },
            if c.x64 { "64-bit" } else { "32-bit" },
            c.compiler
                .as_deref()
                .map(|v| format!(", {v}"))
                .unwrap_or_default()
        ),
        None => println!("php.exe: not readable"),
    }
    println!(
        "Website: {}",
        r.website_php
            .as_deref()
            .map(|v| format!("PHP {v}"))
            .unwrap_or_else(|| "PHP version not reported".into())
    );
    if let Some(name) = &r.apache_service {
        println!("Apache service: {name}");
    }
    for f in &r.findings {
        let label = match f.level {
            FindingLevel::Blocker => "BLOCKER",
            FindingLevel::Warning => "WARNING",
            FindingLevel::Info => "INFO",
        };
        println!("[{label}] {}", f.message);
    }
    println!(
        "PHP-only update: {}",
        if r.update_supported {
            "possible"
        } else {
            "not possible until the blockers are fixed"
        }
    );
}

fn severity_label(s: &xampp_toolbox::manifest::FindingSeverity) -> &'static str {
    use xampp_toolbox::manifest::FindingSeverity;
    match s {
        FindingSeverity::Info => "INFO",
        FindingSeverity::Warn => "WARN",
        FindingSeverity::Blocker => "BLOCK",
    }
}

/// Catches the most common footgun around this tool's hardcoded Windows
/// work-root on a different drive than XAMPP when paths were left implicit:
/// silently writing backups/rollback state to a different drive than the
/// one XAMPP is actually installed on. Cheap (only `Path::is_dir()` checks
/// against the same `COMMON_ROOTS` list `discover` already uses for its
/// fast path — no subprocess spawns) and advisory only: it never changes
/// `--work-root`/`--rollback-root`, just makes the mismatch visible instead
/// of a surprise days later when the backup folder isn't where expected.
fn resolve_rollback_cli(production: &Path, rollback: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    let configured = rollback.unwrap_or_default();
    xampp_toolbox::resolve_rollback_root(&configured, production)
        .map_err(|e| anyhow::anyhow!(e.to_string()))
}

fn warn_on_drive_mismatch(cli: &Cli, work_root: &Path) {
    let xampp_root = cli.xampp_root.clone().filter(|p| p.is_dir()).or_else(|| {
        COMMON_ROOTS
            .iter()
            .map(PathBuf::from)
            .find(|p| is_probable_xampp(p))
    });

    let (Some(xampp_root), Some(xampp_drive), Some(work_drive)) = (
        xampp_root.clone(),
        xampp_root.as_deref().and_then(drive_letter),
        drive_letter(work_root),
    ) else {
        return;
    };

    if !xampp_drive.eq_ignore_ascii_case(&work_drive) {
        eprintln!(
            "note: XAMPP found at {} (drive {xampp_drive}:) but --work-root ({}) is on {work_drive}: \
             — pass --work-root (and --rollback-root, for cutover commands) explicitly if that split isn't intended",
            xampp_root.display(),
            work_root.display()
        );
    }
}

fn drive_letter(p: &Path) -> Option<String> {
    p.components().find_map(|c| match c {
        std::path::Component::Prefix(prefix) => Some(
            prefix
                .as_os_str()
                .to_string_lossy()
                .trim_end_matches(':')
                .to_string(),
        ),
        _ => None,
    })
}

fn run_https(
    command: HttpsCommands,
    xampp_root: Option<&std::path::Path>,
    work_root: &std::path::Path,
) -> anyhow::Result<()> {
    use xampp_toolbox::local_https::{self, TrustScope};
    let scope = |all_users: bool| {
        if all_users {
            TrustScope::AllUsers
        } else {
            TrustScope::CurrentUser
        }
    };
    match command {
        HttpsCommands::Status => {
            let s = local_https::status(xampp_root, work_root);
            if let Some(e) = &s.error {
                anyhow::bail!("{e}");
            }
            println!(
                "XAMPP: {}{}",
                s.xampp_root
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                if s.test_instance {
                    " (test instance)"
                } else {
                    ""
                }
            );
            println!(
                "HTTPS port: {}",
                s.https_port
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "none".into())
            );
            for b in &s.blockers {
                println!("[BLOCKER] {b}");
            }
            for v in &s.vhosts {
                let names = v.vhost.names();
                println!(
                    "{}:{} <VirtualHost {}> {}",
                    v.vhost.file,
                    v.vhost.line,
                    v.vhost.address,
                    if names.is_empty() {
                        "(default)".to_string()
                    } else {
                        names.join(", ")
                    }
                );
                match (&v.certificate_info, &v.certificate_error) {
                    (Some(c), _) => println!(
                        "    certificate: {} [{}], issuer {}, until {}{}{}",
                        v.vhost.certificate.as_deref().unwrap_or("?"),
                        c.names.join(", "),
                        c.issuer,
                        c.not_after,
                        if c.expired { ", EXPIRED" } else { "" },
                        if c.ours { ", made by this tool" } else { "" }
                    ),
                    (None, Some(e)) => println!("    certificate: {e}"),
                    _ => println!("    certificate: none of its own"),
                }
            }
            println!("Names a certificate could cover:");
            for n in &s.names {
                println!(
                    "    {} {} ({})",
                    if n.local { "[local]" } else { "[NOT local]" },
                    n.name,
                    n.source
                );
            }
            match &s.state {
                Some(st) => println!(
                    "Set up by this tool on {}: {} until {}; trusted for {}: {}",
                    st.applied_at.format("%Y-%m-%d"),
                    st.names.join(", "),
                    st.not_after.format("%Y-%m-%d"),
                    st.scope.describe(),
                    match (&s.trust_check_error, s.trusted_now) {
                        (Some(e), _) => format!("unknown ({e})"),
                        (None, true) => "yes".into(),
                        (None, false) => "no".into(),
                    }
                ),
                None => println!("Not set up by this tool."),
            }
        }
        HttpsCommands::Apply {
            names,
            all_users,
            no_trust,
            approve,
            confirm_root,
        } => {
            if !approve {
                anyhow::bail!("this changes Apache's HTTPS settings; re-run with --approve");
            }
            let root = confirmed_root(xampp_root, &confirm_root)?;
            let xampp_root = Some(root.as_path());
            let names = if names.is_empty() {
                let s = local_https::status(xampp_root, work_root);
                s.names
                    .into_iter()
                    .filter(|n| n.local)
                    .map(|n| n.name)
                    .collect()
            } else {
                names
            };
            let r = local_https::apply(local_https::ApplyOptions {
                xampp_root,
                work_root,
                names,
                scope: scope(all_users),
                allow_production_writes: production_writes_allowed(approve),
                skip_trust: no_trust,
                verify_served: true,
            })?;
            println!(
                "Certificate for {} (until {}).",
                r.names.join(", "),
                r.not_after.format("%Y-%m-%d")
            );
            if !r.verified.is_empty() {
                println!("Checked: Apache serves it for {}.", r.verified.join(", "));
            }
            for c in &r.changed {
                println!("Now uses it: {c}");
            }
            for l in &r.left_alone {
                println!("Left alone: {l}");
            }
            match (&r.trusted, &r.trust_error) {
                (true, _) => println!(
                    "Trusted for {}. Open {} (restart your browser first).",
                    r.scope.describe(),
                    r.url
                ),
                (false, Some(e)) => println!(
                    "Apache uses it, but Windows doesn't trust it yet: {e}. Run `https trust`."
                ),
                (false, None) => println!(
                    "Apache uses it; Windows wasn't asked to trust it (`https trust` does)."
                ),
            }
            if let Some(old) = &r.old_authority_error {
                println!("Note: {old}");
            }
            println!(
                "The local authority's certificate (to trust on other devices): {}",
                r.authority_file.display()
            );
        }
        HttpsCommands::Trust { all_users } => {
            let (st, old) = local_https::trust_reporting_cleanup(work_root, scope(all_users))?;
            println!("Trusted for {}.", st.scope.describe());
            if let Some(old) = old {
                println!("Note: {old}");
            }
        }
        HttpsCommands::Remove {
            approve,
            confirm_root,
        } => {
            if !approve {
                anyhow::bail!("this changes Apache's HTTPS settings; re-run with --approve");
            }
            // Only trust cleanup left: no install file changes, and the
            // install may be gone.
            let r = if local_https::removal_pending(work_root)? {
                local_https::remove(None, work_root, false)?
            } else {
                let root = confirmed_root(xampp_root, &confirm_root)?;
                local_https::remove(
                    Some(root.as_path()),
                    work_root,
                    production_writes_allowed(approve),
                )?
            };
            println!(
                "Apache's previous HTTPS settings are restored ({} changed in this call).",
                xampp_toolbox::plural(r.restored_lines as usize, "line")
            );
            match &r.trust_error {
                None if r.was_trusted => println!("Windows no longer trusts the certificate."),
                None => println!("Certificate trust cleanup is complete."),
                Some(e) => println!("Windows still trusts it: {e}"),
            }
            if let Some(archive) = r.state_archived_to {
                println!("Record archived to {}", archive.display());
            } else {
                anyhow::bail!("Certificate cleanup remains pending; retry https remove --approve after resolving the store error. The active HTTPS state was retained.");
            }
        }
    }
    Ok(())
}

/// A live wizard step changes the session's install: with production writes
/// requested, that folder must be typed again, and a --xampp-root naming a
/// different install refuses rather than running against the session's.
fn wizard_live_root_confirmed(
    session_root: &std::path::Path,
    explicit_root: Option<&std::path::Path>,
    typed: Option<&str>,
    allow_production_cutover: bool,
) -> anyhow::Result<()> {
    if let Some(explicit) = explicit_root {
        if xampp_toolbox::component_swap::confirm_typed_root(
            &explicit.to_string_lossy(),
            session_root,
        )
        .is_err()
        {
            anyhow::bail!(
                "this wizard session is for {}, not {}; finish or roll back that session first",
                session_root.display(),
                explicit.display()
            );
        }
    }
    if allow_production_cutover {
        let typed = typed.ok_or_else(|| {
            anyhow::anyhow!(
                "--allow-production-cutover changes {}; type that folder again with --confirm-root",
                session_root.display()
            )
        })?;
        xampp_toolbox::component_swap::confirm_typed_root(typed, session_root)?;
    }
    Ok(())
}

/// Changes to an install need its folder typed again, as every other change
/// does, so an omitted --xampp-root can't land on another detected install.
fn confirmed_root(xampp_root: Option<&std::path::Path>, typed: &str) -> anyhow::Result<PathBuf> {
    let root = xampp_toolbox::mariadb_update::resolve_root(xampp_root)?;
    xampp_toolbox::component_swap::confirm_typed_root(typed, &root)?;
    Ok(root)
}

fn run_sites(
    command: SitesCommands,
    xampp_root: Option<&std::path::Path>,
    work_root: &std::path::Path,
) -> anyhow::Result<()> {
    use xampp_toolbox::local_https::TrustScope;
    use xampp_toolbox::local_sites::{self, Level};
    match command {
        SitesCommands::List => {
            let s = local_sites::status(xampp_root, work_root);
            if let Some(e) = &s.error {
                anyhow::bail!("{e}");
            }
            println!(
                "XAMPP: {}{}",
                s.xampp_root
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                if s.test_instance {
                    " (test instance)"
                } else {
                    ""
                }
            );
            if s.sites.is_empty() {
                println!("No local domains set up by this app.");
            }
            for site in &s.sites {
                println!(
                    "{} -> {}{}",
                    site.https_url.as_deref().unwrap_or(&site.http_url),
                    site.site.folder.display(),
                    if site.folder_exists {
                        ""
                    } else {
                        " (folder missing)"
                    }
                );
            }
        }
        SitesCommands::Check {
            domain,
            folder,
            https,
            hosts_file,
            allow_outside_htdocs,
        } => {
            let c = local_sites::check(
                xampp_root,
                work_root,
                &domain,
                &folder,
                https,
                hosts_file.as_deref(),
                allow_outside_htdocs,
            )?;
            println!(
                "{} -> {}",
                c.https_url.as_deref().unwrap_or(&c.http_url),
                c.folder.display()
            );
            for f in &c.findings {
                let label = match f.level {
                    Level::Blocker => "BLOCKER",
                    Level::Warning => "WARNING",
                    Level::Info => "INFO",
                };
                println!("[{label}] {}", f.message);
            }
            println!("Can be added: {}", if c.ok { "yes" } else { "no" });
        }
        SitesCommands::Add {
            domain,
            folder,
            https,
            local_only,
            allow_network,
            all_users,
            no_trust,
            hosts_file,
            approve,
            confirm_root,
            allow_outside_htdocs,
        } => {
            if !approve {
                anyhow::bail!(
                    "this changes Apache's settings and the hosts file; re-run with --approve"
                );
            }
            let root = confirmed_root(xampp_root, &confirm_root)?;
            let xampp_root = Some(root.as_path());
            let r = local_sites::add(local_sites::AddOptions {
                xampp_root,
                work_root,
                domain,
                folder,
                https,
                local_only: if local_only {
                    Some(true)
                } else if allow_network {
                    Some(false)
                } else {
                    None
                },
                scope: if all_users {
                    TrustScope::AllUsers
                } else {
                    TrustScope::CurrentUser
                },
                allow_production_writes: production_writes_allowed(approve),
                allow_outside_htdocs,
                hosts_file,
                skip_trust: no_trust,
            })?;
            println!("{} now serves {}.", r.url, r.site.folder.display());
            if let Some(c) = &r.certificate {
                println!(
                    "Certificate renewed for {}; Windows trusts it: {}",
                    c.names.join(", "),
                    if c.trusted {
                        "yes"
                    } else {
                        "no (run `https trust`)"
                    }
                );
                for note in [&c.trust_error, &c.old_authority_error]
                    .into_iter()
                    .flatten()
                {
                    println!("Note: {note}");
                }
            }
            for w in &r.warnings {
                println!("[WARNING] {w}");
            }
            println!("Hosts file: {}", r.hosts_file.display());
        }
        SitesCommands::Remove {
            domain,
            hosts_file,
            approve,
            confirm_root,
        } => {
            if !approve {
                anyhow::bail!(
                    "this changes Apache's settings and the hosts file; re-run with --approve"
                );
            }
            let root = confirmed_root(xampp_root, &confirm_root)?;
            let xampp_root = Some(root.as_path());
            let r = local_sites::remove(
                xampp_root,
                work_root,
                &domain,
                production_writes_allowed(approve),
                hosts_file.as_deref(),
            )?;
            println!(
                "{} removed; {} wasn't touched.",
                r.site.domain,
                r.site.folder.display()
            );
            if r.all_removed {
                println!("No local domains left: the sites file and its Include are gone too.");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod component_cli_tests {
    use super::*;

    #[test]
    fn storage_repair_requires_a_release_and_confirmation_and_defaults_to_online_only() {
        assert!(Cli::try_parse_from([
            "xampp-toolbox",
            "phpmyadmin",
            "storage-repair",
            "5.2.3",
            "--approve"
        ])
        .is_err());
        assert!(Cli::try_parse_from([
            "xampp-toolbox",
            "phpmyadmin",
            "storage-repair",
            "--confirm-root",
            r"D:\fixture"
        ])
        .is_err());
        assert!(matches!(
            Cli::try_parse_from([
                "xampp-toolbox",
                "phpmyadmin",
                "storage-repair",
                "5.2.3",
                "--confirm-root",
                r"D:\fixture"
            ])
            .unwrap()
            .command,
            Commands::PhpMyAdmin {
                command: PhpMyAdminCommands::StorageRepair {
                    approve: false,
                    allow_offline_repair: false,
                    ..
                }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from([
                "xampp-toolbox",
                "phpmyadmin",
                "storage-repair",
                "5.2.3",
                "--approve",
                "--allow-offline-repair",
                "--confirm-root",
                r"D:\fixture"
            ])
            .unwrap()
            .command,
            Commands::PhpMyAdmin {
                command: PhpMyAdminCommands::StorageRepair {
                    approve: true,
                    allow_offline_repair: true,
                    ..
                }
            }
        ));
        assert!(Cli::try_parse_from([
            "xampp-toolbox",
            "phpmyadmin",
            "storage-repair",
            "5.2.3",
            "--confirm-root",
            r"D:\fixture",
            "--password",
            "secret"
        ])
        .is_err());
    }

    #[test]
    fn phpmyadmin_preparation_only_accepts_implemented_explicit_fixes() {
        assert!(Cli::try_parse_from([
            "xampp-toolbox",
            "phpmyadmin",
            "switch",
            "5.2.3",
            "--approve"
        ])
        .is_err());
        assert!(
            Cli::try_parse_from(["xampp-toolbox", "phpmyadmin", "recover", "--approve"]).is_err()
        );
        assert!(matches!(
            Cli::try_parse_from(["xampp-toolbox", "phpmyadmin", "validate", "5.2.3"])
                .unwrap()
                .command,
            Commands::PhpMyAdmin {
                command: PhpMyAdminCommands::Validate {
                    allow_skipped_login: false,
                    acknowledge_schema_change: false,
                    port: 8189,
                    ..
                }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["xampp-toolbox", "phpmyadmin", "storage-check", "5.2.3"])
                .unwrap()
                .command,
            Commands::PhpMyAdmin {
                command: PhpMyAdminCommands::StorageCheck { .. }
            }
        ));
        assert!(Cli::try_parse_from([
            "xampp-toolbox",
            "phpmyadmin",
            "storage-check",
            "5.2.3",
            "--password",
            "secret"
        ])
        .is_err());
        assert!(matches!(
            Cli::try_parse_from(["xampp-toolbox", "phpmyadmin", "web-check", "5.2.3"])
                .unwrap()
                .command,
            Commands::PhpMyAdmin {
                command: PhpMyAdminCommands::WebCheck { port: 8189, .. }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from([
                "xampp-toolbox",
                "phpmyadmin",
                "web-check",
                "5.2.3",
                "--port",
                "8190"
            ])
            .unwrap()
            .command,
            Commands::PhpMyAdmin {
                command: PhpMyAdminCommands::WebCheck { port: 8190, .. }
            }
        ));
        let parsed = Cli::try_parse_from([
            "xampp-toolbox",
            "phpmyadmin",
            "prepare",
            "5.2.3",
            "--offline",
            "--fix",
            "cookie-secret",
        ])
        .unwrap();
        assert!(
            matches!(parsed.command, Commands::PhpMyAdmin { command: PhpMyAdminCommands::Prepare {
            version, offline: true, fix, allow_unsupported_php: false,
        }} if version == "5.2.3" && matches!(fix.as_slice(), [PhpMyAdminFix::CookieSecret]))
        );
        assert!(Cli::try_parse_from([
            "xampp-toolbox",
            "phpmyadmin",
            "prepare",
            "5.2.3",
            "--fix",
            "unknown-fix"
        ])
        .is_err());
        assert!(matches!(
            Cli::try_parse_from([
                "xampp-toolbox",
                "phpmyadmin",
                "baseline",
                "5.2.1",
                "--offline"
            ])
            .unwrap()
            .command,
            Commands::PhpMyAdmin {
                command: PhpMyAdminCommands::Baseline { offline: true, .. }
            }
        ));
    }

    #[test]
    fn phpmyadmin_pin_approval_is_explicit_and_download_uses_an_exact_version_argument() {
        for (arguments, approved) in [
            (
                vec!["xampp-toolbox", "phpmyadmin", "release", "pin", "5.2.3"],
                false,
            ),
            (
                vec![
                    "xampp-toolbox",
                    "phpmyadmin",
                    "release",
                    "pin",
                    "5.2.3",
                    "--approve",
                ],
                true,
            ),
        ] {
            let parsed = Cli::try_parse_from(arguments).unwrap();
            assert!(matches!(parsed.command, Commands::PhpMyAdmin {
                command: PhpMyAdminCommands::Release {
                    command: PhpMyAdminReleaseCommands::Pin { version, approve }
                }
            } if version == "5.2.3" && approve == approved));
        }
        let parsed =
            Cli::try_parse_from(["xampp-toolbox", "phpmyadmin", "download", "5.2.3"]).unwrap();
        assert!(matches!(parsed.command, Commands::PhpMyAdmin {
            command: PhpMyAdminCommands::Download { version }
        } if version == "5.2.3"));
        assert!(Cli::try_parse_from(["xampp-toolbox", "phpmyadmin", "download"]).is_err());
    }
}

#[cfg(test)]
mod drive_mismatch_tests {
    use super::drive_letter;
    use std::path::Path;

    #[test]
    fn extracts_drive_letter_from_windows_path() {
        assert_eq!(
            drive_letter(Path::new(r"D:\xampp-toolbox-work")),
            Some("D".to_string())
        );
        assert_eq!(drive_letter(Path::new(r"C:\xampp")), Some("C".to_string()));
    }

    #[test]
    fn none_for_a_relative_path() {
        assert_eq!(drive_letter(Path::new("relative/path")), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_wizard_steps_need_the_sessions_folder_typed_again() {
        let session = std::path::Path::new(r"E:\sites\xampp");
        wizard_live_root_confirmed(session, None, None, false)
            .expect("dry-run steps need nothing typed");
        let missing = wizard_live_root_confirmed(session, None, None, true)
            .unwrap_err()
            .to_string();
        assert!(missing.contains("--confirm-root"), "{missing}");
        assert!(
            wizard_live_root_confirmed(session, None, Some(r"D:\xampp"), true).is_err(),
            "another install"
        );
        wizard_live_root_confirmed(session, None, Some(r"e:/sites/xampp/"), true).unwrap();
        let other = wizard_live_root_confirmed(
            session,
            Some(std::path::Path::new(r"D:\xampp")),
            Some(r"E:\sites\xampp"),
            true,
        )
        .unwrap_err()
        .to_string();
        assert!(other.contains("this wizard session is for"), "{other}");
    }
}

#[cfg(test)]
mod php_settings_cli_tests {
    use super::*;

    #[test]
    fn routes_settings_extensions_xdebug_and_requires_typed_root() {
        for args in [
            vec!["tool", "php", "settings", "show"],
            vec![
                "tool",
                "php",
                "settings",
                "set",
                "memory_limit=1G",
                "--approve",
                "--confirm-root",
                "D:\\fixture",
            ],
            vec![
                "tool",
                "php",
                "extensions",
                "enable",
                "gd",
                "--approve",
                "--confirm-root",
                "D:\\fixture",
            ],
            vec![
                "tool",
                "php",
                "xdebug",
                "install",
                "--approve",
                "--confirm-root",
                "D:\\fixture",
            ],
            vec![
                "tool",
                "php",
                "settings",
                "recover",
                "--approve",
                "--confirm-root",
                "D:\\fixture",
            ],
        ] {
            assert!(Cli::try_parse_from(args).is_ok());
        }
        assert!(Cli::try_parse_from(["tool", "php", "xdebug", "remove", "--approve"]).is_err());
    }
}
