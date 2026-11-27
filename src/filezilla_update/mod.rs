//! FileZilla Server: a guided move from XAMPP's 0.9 to the separate 1.x
//! (docs/EXTRA_COMPONENTS_UPDATE_PLAN.md §7, decision Q5). XAMPP Toolbox never
//! downloads, installs, uninstalls or configures FileZilla 1.x. It reads 0.9's
//! settings, keeps a private copy of them, writes a step-by-step guide that
//! names this install's ports and users, and checks the result afterwards.
//!
//! - [`settings09`]: read-only parse of `FileZilla Server.xml` (no hashes kept)
//! - [`check`]: 0.9 and 1.x as they are now
//! - [`save_settings_copy`]: the settings copy, in the work folder
//! - [`guide`]: the steps, as plain sentences
//! - [`verify`]: the banner probe and the after-check
pub mod guide;
pub mod settings09;
pub mod verify;

use serde::Serialize;
use std::path::{Path, PathBuf};

use crate::component_power::{self, Context, PowerState, ServiceSummary};
use crate::component_service::{StartType, WindowsServices};
use crate::discover::ServiceInfo;
use crate::error::{MigrateError, Result};

pub use settings09::Settings09;

/// Where the official FileZilla Server download page is.
pub const DOWNLOAD_URL: &str = "https://filezilla-project.org/download.php?type=server";

const SETTINGS_FILES: [&str; 2] = ["FileZilla Server.xml", "FileZillaServer.xml"];
const COPY_PARENT: &str = "filezilla-migration";
const COPY_PREFIX: &str = "settings-";

/// A FileZilla Server 1.x Windows service.
#[derive(Debug, Clone, Serialize)]
pub struct V1Service {
    pub name: String,
    pub start_type: Option<StartType>,
    pub running: Option<bool>,
    pub image_path: String,
    /// The program's file version, when it could be read.
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileZillaCheck {
    pub xampp_root: PathBuf,
    /// Whether the `FileZillaFTP` folder exists.
    pub installed: bool,
    pub version: Option<String>,
    /// 0.9's Windows services (found by their program's folder).
    pub services: Vec<ServiceSummary>,
    pub control_panel_processes: Vec<String>,
    pub autostart: Option<String>,
    pub power_state: Option<PowerState>,
    /// Why Turn off can't run right now, if it can't.
    pub turn_off_blocked: Option<String>,
    pub settings: Option<Settings09>,
    /// Set when `FileZilla Server.xml` is there but couldn't be read.
    pub settings_error: Option<String>,
    pub v1_services: Vec<V1Service>,
    /// `%ProgramData%\filezilla-server`, when it exists.
    pub v1_settings_dir: Option<PathBuf>,
    /// The newest saved copy of 0.9's settings, when there is one.
    pub saved_copy: Option<PathBuf>,
    /// The first FTP port of the 0.9 settings (21 when unknown).
    pub ftp_port: u16,
    /// What answered on that port, if anything.
    pub ftp_banner: Option<String>,
    /// Which program listens on that port.
    pub ftp_holder: verify::PortHolder,
}

impl FileZillaCheck {
    /// FTP ports, from the settings or the default.
    pub fn ftp_ports(&self) -> Vec<u16> {
        self.settings
            .as_ref()
            .map_or_else(|| vec![21], |s| s.ftp_ports.clone())
    }

    /// Whether this install seems to use FileZilla at all: it has users, is
    /// running, has a service, or starts with the Control Panel.
    pub fn in_use(&self) -> bool {
        self.settings.as_ref().is_some_and(|s| !s.users.is_empty())
            || !self.services.is_empty()
            || !self.control_panel_processes.is_empty()
            || self.autostart.as_deref().map(str::trim) == Some("1")
    }
}

/// Why FileZilla 0.9 isn't turned off, in words; `None` when it is (no
/// service that is running or could start, no program from the Control
/// Panel, Autostart off).
pub fn zero_nine_off_problem(check: &FileZillaCheck) -> Option<String> {
    let mut reasons = Vec::new();
    for s in &check.services {
        let start = s.start_type;
        if s.running == Some(true) {
            reasons.push(format!("its service {} is running", s.name));
        } else if start != Some(StartType::Disabled) {
            reasons.push(format!(
                "its service {} is set to {}",
                s.name,
                start.map_or("an unknown start type", |t| t.label())
            ));
        }
    }
    if !check.control_panel_processes.is_empty() {
        reasons.push(format!(
            "it is running from the XAMPP Control Panel ({})",
            check.control_panel_processes.join(", ")
        ));
    }
    if check.autostart.as_deref().map(str::trim) == Some("1") {
        reasons.push("the XAMPP Control Panel is set to start it".into());
    }
    if reasons.is_empty() {
        None
    } else {
        let mut text = reasons.join("; ");
        if let Some(first) = text.get(..1) {
            text = format!("{}{}", first.to_uppercase(), &text[1..]);
        }
        Some(format!("{text}."))
    }
}

/// What the check reads from the machine, injectable for tests.
pub struct Env<'a> {
    /// 0.9's services and processes (see [`component_power::Context`]).
    pub ctx: &'a Context<'a>,
    /// Every Windows service, to find 1.x by its program.
    pub all_services: Vec<ServiceInfo>,
    pub program_data: Option<PathBuf>,
    pub banner: &'a dyn verify::BannerProbe,
    pub exe_version: &'a dyn Fn(&Path) -> Option<String>,
}

fn is_v1_image(image_path: &str) -> bool {
    crate::services::service_executable_lenient(image_path)
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .is_some_and(|n| n == "filezilla-server.exe")
}

fn exe_file_version(path: &Path) -> Option<String> {
    let (a, b, c, _) = crate::php_update::prepare::file_version(path)?;
    ((a, b, c) != (0, 0, 0)).then(|| format!("{a}.{b}.{c}"))
}

/// The newest saved settings copy in the work folder: a `settings-*` folder
/// under `filezilla-migration` that holds `FileZilla Server.xml`.
pub fn find_saved_copy(work: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(work.join(COPY_PARENT))
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with(COPY_PREFIX))
        .map(|e| e.path())
        .filter(|p| p.join(SETTINGS_FILES[0]).is_file())
        .collect();
    found.sort();
    found.pop()
}

/// Reads FileZilla 0.9 and 1.x from the machine. Changes nothing.
pub fn check(root: &Path, work: &Path) -> Result<FileZillaCheck> {
    let services = WindowsServices;
    let folder = root.join("FileZillaFTP");
    let ctx = if folder.is_dir() {
        component_power::live_context("filezilla", root, &folder, &services)
    } else {
        Err(MigrateError::GateBlocked(String::new()))
    }
    .unwrap_or(Context {
        services: &services,
        registered: Vec::new(),
        processes: Vec::new(),
        tomcat_port: None,
        ini_path: root.join("xampp-control.ini"),
    });
    let env = Env {
        ctx: &ctx,
        all_services: crate::discover::list_services_via_sc().unwrap_or_default(),
        program_data: std::env::var_os("ProgramData").map(PathBuf::from),
        banner: &verify::TcpBanner,
        exe_version: &exe_file_version,
    };
    check_with(root, work, &env)
}

pub fn check_with(root: &Path, work: &Path, env: &Env) -> Result<FileZillaCheck> {
    let folder = root.join("FileZillaFTP");
    let base = component_power::check_with(root, work, "filezilla", env.ctx)?;
    let (settings, settings_error) = match SETTINGS_FILES
        .iter()
        .map(|n| folder.join(n))
        .find(|p| p.is_file())
    {
        None => (None, None),
        Some(path) => match settings09::read(&path) {
            Ok(s) => (Some(s), None),
            Err(e) => (None, Some(e)),
        },
    };
    let ftp_port = settings
        .as_ref()
        .and_then(|s| s.ftp_ports.first().copied())
        .unwrap_or(21);
    let v1_services = env
        .all_services
        .iter()
        .filter(|s| is_v1_image(&s.image_path))
        .map(|s| {
            let state = env.ctx.services.query(&s.name).ok();
            V1Service {
                name: s.name.clone(),
                start_type: state.as_ref().map(|st| st.start_type),
                running: state.map(|st| st.running),
                version: crate::services::service_executable_lenient(&s.image_path)
                    .and_then(|p| (env.exe_version)(&p)),
                image_path: s.image_path.clone(),
            }
        })
        .collect();
    let v1_settings_dir = env
        .program_data
        .as_ref()
        .map(|p| p.join("filezilla-server"))
        .filter(|p| p.is_dir());
    Ok(FileZillaCheck {
        xampp_root: root.to_path_buf(),
        installed: base.is_some(),
        version: base.as_ref().and_then(|b| b.component.version.clone()),
        services: base
            .as_ref()
            .map(|b| b.services.clone())
            .unwrap_or_default(),
        control_panel_processes: base
            .as_ref()
            .map(|b| b.control_panel_processes.clone())
            .unwrap_or_default(),
        autostart: base.as_ref().and_then(|b| b.autostart.clone()),
        power_state: base.as_ref().and_then(|b| b.power_journal_state),
        turn_off_blocked: base.as_ref().and_then(|b| b.turn_off_blocked.clone()),
        settings,
        settings_error,
        v1_services,
        v1_settings_dir,
        saved_copy: find_saved_copy(work),
        ftp_port,
        ftp_banner: env.banner.banner(ftp_port),
        ftp_holder: env.banner.holder(ftp_port),
    })
}

/// Copies 0.9's settings file(s) into
/// `<work>\filezilla-migration\settings-<timestamp>\`, a private folder (the
/// file holds password hashes). Reads the install; never overwrites a copy.
pub fn save_settings_copy(root: &Path, work: &Path) -> Result<PathBuf> {
    crate::safety_io::separate(root, work)?;
    crate::safety_io::require_supported_paths(root, work)?;
    let _work_lock = crate::work_root_guard::assert_independent_work_root_access(
        work,
        "save a copy of the FileZilla settings",
    )?;
    let folder = root.join("FileZillaFTP");
    let sources: Vec<PathBuf> = SETTINGS_FILES
        .iter()
        .map(|n| folder.join(n))
        .filter(|p| p.is_file())
        .collect();
    if !sources.iter().any(|p| p.ends_with(SETTINGS_FILES[0])) {
        return Err(MigrateError::GateBlocked(format!(
            "there is no {} in {}, so there's nothing to save",
            SETTINGS_FILES[0],
            folder.display()
        )));
    }
    let mut contents = Vec::new();
    for p in &sources {
        let len = std::fs::metadata(p)?.len();
        if len > settings09::MAX_BYTES {
            return Err(MigrateError::GateBlocked(format!(
                "{} is larger than {} MB, so it wasn't copied",
                p.display(),
                settings09::MAX_BYTES / (1024 * 1024)
            )));
        }
        contents.push((p.file_name().unwrap().to_owned(), std::fs::read(p)?));
    }
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let parent = work.join(COPY_PARENT);
    let mut dir = parent.join(format!("{COPY_PREFIX}{stamp}"));
    let mut n = 1;
    while dir.exists() {
        n += 1;
        dir = parent.join(format!("{COPY_PREFIX}{stamp}-{n}"));
    }
    crate::safety_io::create_private_dir(&dir, "the FileZilla settings copy")?;
    for (name, bytes) in contents {
        crate::safety_io::atomic_write_private(&dir.join(name), &bytes)?;
    }
    Ok(dir)
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    pub fn temp(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fz-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub struct FixedBanner(pub Option<String>);
    impl verify::BannerProbe for FixedBanner {
        fn banner(&self, _: u16) -> Option<String> {
            self.0.clone()
        }
        fn holder(&self, _: u16) -> verify::PortHolder {
            verify::PortHolder::Unknown
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::component_service::fake::FakeServices;

    const STOCK: &str = r#"<FileZillaServer><Settings><Item name="Admin port" type="numeric">14147</Item></Settings></FileZillaServer>"#;

    fn install(root: &Path, xml: &str) {
        let dir = root.join("FileZillaFTP");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("FileZilla Server.xml"), xml).unwrap();
    }

    fn svc(name: &str, image: &str) -> ServiceInfo {
        ServiceInfo {
            name: name.into(),
            state: "Running".into(),
            image_path: image.into(),
        }
    }

    #[test]
    fn check_reports_09_and_1x_from_fakes() {
        let root = temp("root");
        let work = temp("work");
        install(&root, STOCK);
        let pd = temp("pd");
        std::fs::create_dir_all(pd.join("filezilla-server")).unwrap();
        let fake = FakeServices::default();
        let zero = format!(
            r#""{}\FileZilla server.exe""#,
            root.join("FileZillaFTP").display()
        );
        let one = r#""C:\Program Files\FileZilla Server\filezilla-server.exe" --service"#;
        fake.add("FileZillaServer", StartType::Disabled, false, &zero);
        fake.add("filezilla-server", StartType::Automatic, true, one);
        let ctx = Context {
            services: &fake,
            registered: vec![svc("FileZillaServer", &zero)],
            processes: vec![],
            tomcat_port: None,
            ini_path: root.join("xampp-control.ini"),
        };
        let banner = FixedBanner(Some("220 hello".into()));
        let version = |_: &Path| Some("1.12.6".to_string());
        let env = Env {
            ctx: &ctx,
            all_services: vec![svc("FileZillaServer", &zero), svc("filezilla-server", one)],
            program_data: Some(pd.clone()),
            banner: &banner,
            exe_version: &version,
        };
        let c = check_with(&root, &work, &env).unwrap();
        assert!(c.installed);
        assert_eq!(c.services.len(), 1);
        assert_eq!(c.v1_services.len(), 1);
        assert_eq!(c.v1_services[0].name, "filezilla-server");
        assert_eq!(c.v1_services[0].running, Some(true));
        assert_eq!(c.v1_services[0].version.as_deref(), Some("1.12.6"));
        assert!(c.v1_settings_dir.is_some());
        assert_eq!(c.ftp_port, 21);
        assert_eq!(c.ftp_banner.as_deref(), Some("220 hello"));
        assert_eq!(c.settings.as_ref().unwrap().admin_port, 14147);
        assert!(c.saved_copy.is_none());
        assert!(zero_nine_off_problem(&c).is_none());
        assert!(!c.in_use() || !c.services.is_empty());
        for d in [root, work, pd] {
            std::fs::remove_dir_all(d).ok();
        }
    }

    #[test]
    fn an_unreadable_settings_file_is_reported_not_fatal() {
        let root = temp("root");
        let work = temp("work");
        install(&root, "<FileZillaServer>");
        let fake = FakeServices::default();
        let ctx = Context {
            services: &fake,
            registered: vec![],
            processes: vec![],
            tomcat_port: None,
            ini_path: root.join("xampp-control.ini"),
        };
        let banner = FixedBanner(None);
        let version = |_: &Path| None;
        let env = Env {
            ctx: &ctx,
            all_services: vec![],
            program_data: None,
            banner: &banner,
            exe_version: &version,
        };
        let c = check_with(&root, &work, &env).unwrap();
        assert!(c.settings.is_none());
        assert!(c.settings_error.unwrap().contains("isn't valid XML"));
        assert_eq!(c.ftp_port, 21);
        for d in [root, work] {
            std::fs::remove_dir_all(d).ok();
        }
    }

    #[test]
    fn save_copies_the_settings_privately_and_never_overwrites() {
        let root = temp("root");
        let work = temp("work");
        install(&root, STOCK);
        let before = std::fs::read(root.join("FileZillaFTP").join("FileZilla Server.xml")).unwrap();
        let a = save_settings_copy(&root, &work).unwrap();
        let b = save_settings_copy(&root, &work).unwrap();
        assert_ne!(a, b);
        assert_eq!(
            std::fs::read(a.join("FileZilla Server.xml")).unwrap(),
            before
        );
        assert!(b.join("FileZilla Server.xml").is_file());
        assert!(a.starts_with(work.join("filezilla-migration")));
        assert_eq!(find_saved_copy(&work), Some(b.max(a)));
        assert_eq!(
            std::fs::read(root.join("FileZillaFTP").join("FileZilla Server.xml")).unwrap(),
            before
        );
        for d in [root, work] {
            std::fs::remove_dir_all(d).ok();
        }
    }

    #[test]
    fn save_refuses_when_there_is_no_settings_file() {
        let root = temp("root");
        let work = temp("work");
        std::fs::create_dir_all(root.join("FileZillaFTP")).unwrap();
        let e = save_settings_copy(&root, &work).unwrap_err().to_string();
        assert!(e.contains("nothing to save"), "{e}");
        assert!(!work.join("filezilla-migration").exists());
        for d in [root, work] {
            std::fs::remove_dir_all(d).ok();
        }
    }
}
