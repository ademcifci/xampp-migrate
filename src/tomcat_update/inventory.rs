//! The read-only Tomcat check: what is installed, which Java it will run on,
//! how it is started, whether AJP is open, which web apps are the user's own,
//! and which versions an update could offer (and which it must refuse).
use chrono::NaiveDate;
use serde::Serialize;
use std::path::{Path, PathBuf};

use super::java::{self, ControlPanelJava, JavaHome, Registry, ServiceJava, UnseenJava};
use crate::component_power::{ComponentCheck, ServiceSummary};
use crate::extra_components::{self, ExtraComponent, ExtraStatus, LineSupport};

/// The Tomcat lines an update may move to. Other lines in the support data
/// (8.5, 10.0) have ended and are never offered.
pub const OFFERED_LINES: [&str; 3] = ["9.0", "10.1", "11.0"];

/// The web apps Tomcat ships; anything else in `webapps` is the user's.
const STOCK_WEBAPPS: [&str; 5] = ["root", "docs", "examples", "host-manager", "manager"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingLevel {
    Warning,
    Info,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub level: FindingLevel,
    pub message: String,
}

/// How `server.xml` treats the AJP connector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AjpState {
    /// `server.xml` has no AJP connector, or can't be read.
    Absent,
    /// There is one, inside a comment (how XAMPP ships it).
    Commented,
    Enabled {
        port: Option<u16>,
        address: Option<String>,
        has_secret: bool,
        secret_required_off: bool,
    },
}

/// The Java a target is judged against.
#[derive(Debug, Clone, Serialize)]
pub struct TargetJava {
    /// `service` or `control_panel`.
    pub source: &'static str,
    pub service: Option<String>,
    pub java: Option<JavaHome>,
    /// The service's Java is `auto`, so the Control Panel's was used instead.
    pub assumed: bool,
}

/// One Tomcat line an update could move to.
#[derive(Debug, Clone, Serialize)]
pub struct Target {
    pub line: String,
    /// `same_line` (a newer patch) or `newer_line`.
    pub kind: &'static str,
    pub available: bool,
    /// Why it can't be chosen, in words.
    pub refusal: Option<String>,
    pub java_needed: u32,
    pub latest_known: Option<String>,
    /// Moving from `javax` to `jakarta`: own web apps are converted.
    pub javax_conversion: bool,
    /// The user's own web apps the conversion applies to.
    pub own_webapps: Vec<String>,
    /// The warning to show before choosing it, when there is one.
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TomcatCheck {
    pub xampp_root: PathBuf,
    pub installed: bool,
    pub component: Option<ExtraComponent>,
    /// `8.5`, `9.0`...
    pub line: Option<String>,
    pub services: Vec<ServiceSummary>,
    /// Running from the Control Panel (not as a service).
    pub control_panel_processes: Vec<String>,
    pub control_panel_java: ControlPanelJava,
    pub service_java: Vec<ServiceJava>,
    pub unseen_java: Vec<UnseenJava>,
    pub ajp: AjpState,
    pub own_webapps: Vec<String>,
    pub target_java: Option<TargetJava>,
    pub targets: Vec<Target>,
    pub findings: Vec<Finding>,
    pub support_warning: Option<String>,
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// The live check: reads the registry, the Windows services and the files
/// under `root\tomcat`. Nothing is written or changed.
pub fn check(root: &Path, work: &Path) -> TomcatCheck {
    let power = crate::component_power::check(root, work, "tomcat")
        .ok()
        .flatten();
    check_from(
        root,
        power,
        &java::WindowsRegistry,
        &env_var,
        &java::read_home_live,
        &extra_components::load_support(Some(work)),
        chrono::Local::now().date_naive(),
    )
}

/// [`check`] with every outside fact passed in.
pub fn check_from(
    root: &Path,
    power: Option<ComponentCheck>,
    reg: &dyn Registry,
    env: &dyn Fn(&str) -> Option<String>,
    version_of: &dyn Fn(&Path) -> JavaHome,
    table: &[LineSupport],
    today: NaiveDate,
) -> TomcatCheck {
    let cp = java::control_panel_java(reg, env, version_of);
    let Some(power) = power else {
        return TomcatCheck {
            xampp_root: root.to_path_buf(),
            installed: false,
            component: None,
            line: None,
            services: Vec::new(),
            control_panel_processes: Vec::new(),
            unseen_java: Vec::new(),
            control_panel_java: cp,
            service_java: Vec::new(),
            ajp: AjpState::Absent,
            own_webapps: Vec::new(),
            target_java: None,
            targets: Vec::new(),
            findings: Vec::new(),
            support_warning: None,
        };
    };
    let tomcat = root.join("tomcat");
    let service_java: Vec<ServiceJava> = power
        .services
        .iter()
        .map(|s| java::service_java(reg, &s.name, version_of))
        .collect();
    let unseen = java::unseen_java(reg, &cp, version_of);
    let ajp = std::fs::read_to_string(tomcat.join("conf").join("server.xml"))
        .map(|text| parse_ajp(&text))
        .unwrap_or(AjpState::Absent);
    let own = own_webapps(&tomcat);
    let line = power
        .component
        .version
        .as_deref()
        .and_then(crate::component_version::ComponentVersion::parse)
        .map(|v| format!("{}.{}", v.major, v.minor));
    let target_java = target_java(&service_java, &cp);
    let targets = line
        .as_deref()
        .map(|l| targets(l, table, today, &target_java, &unseen, &own))
        .unwrap_or_default();

    let mut findings = Vec::new();
    fn warn(findings: &mut Vec<Finding>, message: String) {
        findings.push(Finding {
            level: FindingLevel::Warning,
            message,
        });
    }
    if let AjpState::Enabled {
        has_secret: false,
        port,
        ..
    } = &ajp
    {
        warn(&mut findings, format!(
            "AJP is on without a secret{}. Any program that can reach it can send requests as Apache would. Add a secret on both sides, or turn the AJP connector off.",
            port.map(|p| format!(" (port {p})")).unwrap_or_default()
        ));
    }
    if cp.java.is_none() && power.services.is_empty() {
        warn(&mut findings, match &cp.key {
            Some(key) => format!(
                "The XAMPP Control Panel's Java lookup stops at HKLM\\{key}, which has no JavaHome value, so Tomcat can't start from the Control Panel."
            ),
            None => "The XAMPP Control Panel couldn't find a Java: none of the six registry keys its Tomcat start script reads exists, so Tomcat can't start from the Control Panel.".to_owned(),
        });
    }
    if let Some(env) = &cp.environment_home {
        warn(&mut findings, format!(
            "{} is set in the environment ({}). The Control Panel's start script uses it instead of the registry.",
            cp.variable,
            env.display()
        ));
    }
    if let Some(difference) = &cp.differs_in_32bit_view {
        warn(&mut findings, difference.clone());
    }
    for s in &service_java {
        if let Some(note) = &s.note {
            findings.push(Finding {
                level: FindingLevel::Info,
                message: note.clone(),
            });
        }
    }
    for u in &unseen {
        warn(&mut findings, u.message.clone());
    }
    if let Some(w) = &power.support_warning {
        warn(&mut findings, w.clone());
    }

    TomcatCheck {
        xampp_root: root.to_path_buf(),
        installed: true,
        line,
        services: power.services,
        control_panel_processes: power.control_panel_processes,
        control_panel_java: cp,
        service_java,
        unseen_java: unseen,
        ajp,
        own_webapps: own,
        target_java,
        targets,
        findings,
        support_warning: power.support_warning,
        component: Some(power.component),
    }
}

/// The Java the new Tomcat will run on: the service's when Tomcat is a
/// service, else the Control Panel's.
fn target_java(services: &[ServiceJava], cp: &ControlPanelJava) -> Option<TargetJava> {
    match services.first() {
        Some(s) if !s.auto => Some(TargetJava {
            source: "service",
            service: Some(s.service.clone()),
            java: s.java.clone(),
            assumed: false,
        }),
        Some(s) => Some(TargetJava {
            source: "service",
            service: Some(s.service.clone()),
            java: cp.java.clone(),
            assumed: true,
        }),
        None => Some(TargetJava {
            source: "control_panel",
            service: None,
            java: cp.java.clone(),
            assumed: false,
        }),
    }
}

fn line_numbers(line: &str) -> Option<(u32, u32)> {
    let (a, b) = line.split_once('.')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// Lines the support data still supports and this app can install.
fn supported_offered(table: &[LineSupport], today: NaiveDate) -> Vec<&LineSupport> {
    OFFERED_LINES
        .iter()
        .filter_map(|l| {
            table
                .iter()
                .find(|e| e.component == "tomcat" && e.line == *l)
        })
        .filter(|e| !e.ended && !e.end_of_life.is_some_and(|d| today > d))
        .collect()
}

fn targets(
    installed_line: &str,
    table: &[LineSupport],
    today: NaiveDate,
    target_java: &Option<TargetJava>,
    unseen: &[UnseenJava],
    own: &[String],
) -> Vec<Target> {
    let Some(installed) = line_numbers(installed_line) else {
        return Vec::new();
    };
    supported_offered(table, today)
        .into_iter()
        .filter(|e| line_numbers(&e.line).is_some_and(|l| l >= installed))
        .map(|e| {
            let same = e.line == installed_line;
            let needed = java::java_needed(&e.line).unwrap_or(8);
            let refusal = if same {
                // A patch update keeps the Java Tomcat already runs on.
                None
            } else {
                refusal_for(&e.line, needed, target_java, unseen)
            };
            // 8.5 and 9.0 use javax; 10.1 and 11.0 use jakarta.
            let javax = !same && installed.0 < 10 && line_numbers(&e.line).is_some_and(|l| l.0 >= 10);
            let warning = (javax && !own.is_empty()).then(|| {
                format!(
                    "Tomcat {} uses the jakarta namespace. Your own web apps ({}) use javax; Tomcat converts them when they're placed in webapps-javaee, which the update will do. Test each app after the update.",
                    e.line,
                    own.join(", ")
                )
            });
            Target {
                line: e.line.clone(),
                kind: if same { "same_line" } else { "newer_line" },
                available: refusal.is_none(),
                refusal,
                java_needed: needed,
                latest_known: e.latest_known.clone(),
                javax_conversion: javax,
                own_webapps: if javax { own.to_vec() } else { Vec::new() },
                warning,
            }
        })
        .collect()
}

fn refusal_for(
    line: &str,
    needed: u32,
    target_java: &Option<TargetJava>,
    unseen: &[UnseenJava],
) -> Option<String> {
    let whose = |t: &TargetJava| match (t.source, &t.service) {
        ("service", Some(name)) if t.assumed => {
            format!("the service {name} (set to find Java itself; the XAMPP Control Panel's Java is assumed)")
        }
        ("service", Some(name)) => format!("the service {name}"),
        _ => "the XAMPP Control Panel".to_owned(),
    };
    let Some(t) = target_java else {
        return Some(format!(
            "No Java was found, so it can't be shown that Tomcat {line} would start. It needs Java {needed} or newer."
        ));
    };
    let Some(j) = &t.java else {
        return Some(format!(
            "No Java was found for {}, so it can't be shown that Tomcat {line} would start. It needs Java {needed} or newer.",
            whose(t)
        ));
    };
    let Some(feature) = j.feature else {
        return Some(format!(
            "The version of the Java used by {} couldn't be read ({}), so it can't be shown that Tomcat {line} would start. It needs Java {needed} or newer.",
            whose(t),
            j.path.display()
        ));
    };
    if feature >= needed {
        return None;
    }
    let mut text = format!(
        "Tomcat {line} needs Java {needed} or newer, and Tomcat would run on Java {feature} (from {}, at {}).",
        whose(t),
        j.path.display()
    );
    if t.source == "control_panel" {
        if let Some(u) = unseen
            .iter()
            .find(|u| u.java.feature.unwrap_or(0) >= needed)
        {
            text.push_str(&format!(
                " Java {} is installed at {}, but the Control Panel won't find it.",
                u.java.feature.unwrap_or(0),
                u.java.path.display()
            ));
        }
    }
    Some(text)
}

/// Folders and `.war` files in `tomcat\webapps` that aren't Tomcat's own.
pub fn own_webapps(tomcat: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(tomcat.join("webapps"))
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let is_dir = e.file_type().ok()?.is_dir();
                    let app = if is_dir {
                        name
                    } else {
                        name.strip_suffix(".war")
                            .or_else(|| name.strip_suffix(".WAR"))?
                            .to_owned()
                    };
                    (!STOCK_WEBAPPS.contains(&app.to_ascii_lowercase().as_str())).then_some(app)
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort_by_key(|n| n.to_ascii_lowercase());
    names.dedup();
    names
}

/// Reads the AJP connector out of `server.xml`.
pub fn parse_ajp(text: &str) -> AjpState {
    let connector = regex::Regex::new(r"<Connector\b[^>]*>").unwrap();
    let ajp_tag = |t: &str| {
        let upper = t.to_ascii_uppercase();
        upper.contains("AJP/1.3") || upper.contains("COYOTE.AJP") || upper.contains("AJPNIO")
    };
    let live = extra_components::strip_xml_comments(text);
    let attr = |tag: &str, name: &str| {
        regex::Regex::new(&format!(r#"\s{name}\s*=\s*"([^"]*)""#))
            .unwrap()
            .captures(tag)
            .map(|c| c[1].to_owned())
    };
    if let Some(m) = connector.find_iter(&live).find(|m| ajp_tag(m.as_str())) {
        let tag = m.as_str();
        return AjpState::Enabled {
            port: attr(tag, "port").and_then(|p| p.parse().ok()),
            address: attr(tag, "address"),
            has_secret: attr(tag, "secret").is_some_and(|s| !s.trim().is_empty()),
            secret_required_off: attr(tag, "secretRequired")
                .is_some_and(|v| v.eq_ignore_ascii_case("false")),
        };
    }
    if connector.find_iter(text).any(|m| ajp_tag(m.as_str())) {
        AjpState::Commented
    } else {
        AjpState::Absent
    }
}

/// Human words for a support status, as the CLI and GUI print them.
pub fn support_words(status: &ExtraStatus) -> &'static str {
    match status {
        ExtraStatus::EndOfLife => "End of life",
        ExtraStatus::Outdated => "Out of date",
        ExtraStatus::Current => "Up to date",
        ExtraStatus::Unknown => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::super::java::fake::FakeRegistry;
    use super::super::java::RegView;
    use super::*;
    use crate::component_service::StartType;

    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 27).unwrap()
    }

    fn temp_root() -> PathBuf {
        let root = std::env::temp_dir().join(format!("tomcat-inv-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn java_home(version: &str) -> PathBuf {
        let dir = temp_root();
        std::fs::write(dir.join("release"), format!("JAVA_VERSION=\"{version}\"\n")).unwrap();
        dir
    }

    fn tomcat_root(version: &str, server_xml: &str) -> PathBuf {
        let root = temp_root();
        let t = root.join("tomcat");
        std::fs::create_dir_all(t.join("conf")).unwrap();
        std::fs::create_dir_all(t.join("webapps").join("ROOT")).unwrap();
        std::fs::create_dir_all(t.join("webapps").join("Docs")).unwrap();
        std::fs::create_dir_all(t.join("webapps").join("shop")).unwrap();
        std::fs::write(t.join("webapps").join("shop.war"), b"x").unwrap();
        std::fs::write(t.join("webapps").join("blog.war"), b"x").unwrap();
        std::fs::write(t.join("webapps").join("notes.txt"), b"x").unwrap();
        std::fs::write(t.join("conf").join("server.xml"), server_xml).unwrap();
        std::fs::write(
            t.join("RELEASE-NOTES"),
            format!("Apache Tomcat Version {version}\n"),
        )
        .unwrap();
        root
    }

    const STOCK: &str = r#"<Server port="8005"><Service>
        <Connector port="8080" protocol="HTTP/1.1"/>
        <!-- <Connector protocol="AJP/1.3" address="::1" port="8009" redirectPort="8443" /> -->
        </Service></Server>"#;

    fn power(root: &Path, services: Vec<ServiceSummary>) -> ComponentCheck {
        let component = extra_components::detect_with(root, None)
            .into_iter()
            .find(|c| c.id == "tomcat")
            .unwrap();
        ComponentCheck {
            component,
            services,
            control_panel_processes: Vec::new(),
            autostart: None,
            power_journal_state: None,
            support_warning: None,
            turn_off_blocked: None,
            turn_on_blocked: None,
        }
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn read(home: &Path) -> JavaHome {
        java::read_home(home, &|_| None)
    }

    fn run(root: &Path, p: ComponentCheck, reg: &FakeRegistry) -> TomcatCheck {
        check_from(
            root,
            Some(p),
            reg,
            &no_env,
            &read,
            &extra_components::builtin_support(),
            day(),
        )
    }

    fn cp_registry(java: &Path) -> FakeRegistry {
        let mut reg = FakeRegistry::default();
        reg.add(
            RegView::Native64,
            r"SOFTWARE\JavaSoft\Java Runtime Environment\1.8.0_511",
            &[("JavaHome", &java.to_string_lossy())],
        );
        reg.add(
            RegView::Wow32,
            r"SOFTWARE\JavaSoft\Java Runtime Environment\1.8.0_511",
            &[("JavaHome", &java.to_string_lossy())],
        );
        reg
    }

    #[test]
    fn stock_xampp_8_5_on_java_8_offers_9_0_and_refuses_10_1_and_11_0() {
        let j8 = java_home("1.8.0_511");
        let root = tomcat_root("8.5.96", STOCK);
        let c = run(&root, power(&root, Vec::new()), &cp_registry(&j8));
        assert!(c.installed);
        assert_eq!(c.line.as_deref(), Some("8.5"));
        assert_eq!(c.control_panel_java.java.as_ref().unwrap().feature, Some(8));
        assert_eq!(c.ajp, AjpState::Commented);
        assert_eq!(c.own_webapps, ["blog", "shop"]);
        let lines: Vec<_> = c
            .targets
            .iter()
            .map(|t| (t.line.as_str(), t.available))
            .collect();
        assert_eq!(lines, [("9.0", true), ("10.1", false), ("11.0", false)]);
        let t101 = &c.targets[1];
        assert!(t101
            .refusal
            .as_deref()
            .unwrap()
            .contains("needs Java 11 or newer"));
        assert!(t101.refusal.as_deref().unwrap().contains("Java 8"));
        assert!(t101.javax_conversion);
        assert_eq!(t101.own_webapps, ["blog", "shop"]);
        assert_eq!(
            t101.warning.as_deref().unwrap(),
            "Tomcat 10.1 uses the jakarta namespace. Your own web apps (blog, shop) use javax; Tomcat converts them when they're placed in webapps-javaee, which the update will do. Test each app after the update."
        );
        assert!(!c.targets[0].javax_conversion && c.targets[0].warning.is_none());
        assert!(c.findings.is_empty(), "{:?}", c.findings);
        for d in [j8, root] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn a_service_decides_which_java_the_targets_are_judged_on() {
        let cp8 = java_home("1.8.0_511");
        let svc17 = java_home("17.0.9");
        std::fs::create_dir_all(svc17.join("bin").join("server")).unwrap();
        let root = tomcat_root("9.0.100", STOCK);
        let mut reg = cp_registry(&cp8);
        reg.add(
            RegView::Native64,
            r"SOFTWARE\Apache Software Foundation\Procrun 2.0\Tomcat9\Parameters\Java",
            &[(
                "Jvm",
                &svc17
                    .join("bin")
                    .join("server")
                    .join("jvm.dll")
                    .to_string_lossy(),
            )],
        );
        let services = vec![ServiceSummary {
            name: "Tomcat9".into(),
            start_type: Some(StartType::Automatic),
            running: Some(false),
        }];
        let c = run(&root, power(&root, services), &reg);
        assert_eq!(c.target_java.as_ref().unwrap().source, "service");
        assert_eq!(c.service_java[0].java.as_ref().unwrap().feature, Some(17));
        let lines: Vec<_> = c
            .targets
            .iter()
            .map(|t| (t.line.as_str(), t.kind, t.available))
            .collect();
        assert_eq!(
            lines,
            [
                ("9.0", "same_line", true),
                ("10.1", "newer_line", true),
                ("11.0", "newer_line", true)
            ]
        );
        for d in [cp8, svc17, root] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn an_auto_service_is_judged_on_the_control_panels_java_and_says_so() {
        let cp8 = java_home("1.8.0_511");
        let root = tomcat_root("9.0.100", STOCK);
        let mut reg = cp_registry(&cp8);
        reg.add(
            RegView::Native64,
            r"SOFTWARE\Apache Software Foundation\Procrun 2.0\Tomcat9\Parameters\Java",
            &[("Jvm", "auto")],
        );
        let services = vec![ServiceSummary {
            name: "Tomcat9".into(),
            start_type: None,
            running: None,
        }];
        let c = run(&root, power(&root, services), &reg);
        assert!(c.target_java.as_ref().unwrap().assumed);
        assert!(c.targets[1].refusal.as_deref().unwrap().contains("assumed"));
        for d in [cp8, root] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn newer_lines_only_and_never_ended_lines() {
        let j17 = java_home("17.0.9");
        let root = tomcat_root("10.1.40", STOCK);
        let c = run(&root, power(&root, Vec::new()), &cp_registry(&j17));
        let lines: Vec<_> = c.targets.iter().map(|t| t.line.as_str()).collect();
        assert_eq!(
            lines,
            ["10.1", "11.0"],
            "9.0 is lower; 8.5 and 10.0 have ended"
        );
        // 10.1 to 11.0 stays on jakarta: no conversion.
        assert!(c.targets.iter().all(|t| !t.javax_conversion));

        // After 9.0's end date it is no longer offered at all.
        let later = NaiveDate::from_ymd_opt(2027, 4, 1).unwrap();
        let root9 = tomcat_root("9.0.100", STOCK);
        let c = check_from(
            &root9,
            Some(power(&root9, Vec::new())),
            &cp_registry(&j17),
            &no_env,
            &read,
            &extra_components::builtin_support(),
            later,
        );
        let lines: Vec<_> = c.targets.iter().map(|t| t.line.as_str()).collect();
        assert_eq!(lines, ["10.1", "11.0"]);
        for d in [j17, root, root9] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn no_java_for_the_control_panel_refuses_newer_lines_and_warns() {
        let root = tomcat_root("8.5.96", STOCK);
        let c = run(&root, power(&root, Vec::new()), &FakeRegistry::default());
        assert!(c.targets.iter().all(|t| !t.available));
        assert!(c.targets[0]
            .refusal
            .as_deref()
            .unwrap()
            .contains("No Java was found"));
        assert!(c
            .findings
            .iter()
            .any(|f| f.message.contains("couldn't find a Java")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_missing_tomcat_folder_is_not_installed() {
        let root = temp_root();
        let c = check_from(
            &root,
            None,
            &FakeRegistry::default(),
            &no_env,
            &read,
            &extra_components::builtin_support(),
            day(),
        );
        assert!(!c.installed && c.targets.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ajp_states() {
        assert_eq!(parse_ajp(STOCK), AjpState::Commented);
        assert_eq!(
            parse_ajp("<Server><Connector port=\"8080\"/></Server>"),
            AjpState::Absent
        );
        let open = r#"<Connector protocol="AJP/1.3" address="::1" port="8009" />"#;
        assert_eq!(
            parse_ajp(open),
            AjpState::Enabled {
                port: Some(8009),
                address: Some("::1".into()),
                has_secret: false,
                secret_required_off: false
            }
        );
        let secret = r#"<Connector protocol="AJP/1.3" port="8009" secret="s3cret"/>"#;
        assert!(matches!(
            parse_ajp(secret),
            AjpState::Enabled {
                has_secret: true,
                ..
            }
        ));
        let off = r#"<Connector protocol="AJP/1.3" port="8009" secretRequired="false"/>"#;
        assert!(matches!(
            parse_ajp(off),
            AjpState::Enabled {
                has_secret: false,
                secret_required_off: true,
                ..
            }
        ));
    }

    #[test]
    fn ajp_without_a_secret_is_a_warning() {
        let j17 = java_home("17.0.9");
        let xml = r#"<Server port="8005"><Connector protocol="AJP/1.3" port="8009"/></Server>"#;
        let root = tomcat_root("9.0.100", xml);
        let c = run(&root, power(&root, Vec::new()), &cp_registry(&j17));
        let w = c
            .findings
            .iter()
            .find(|f| f.message.starts_with("AJP is on without a secret"))
            .unwrap();
        assert_eq!(w.level, FindingLevel::Warning);
        assert!(w.message.contains("port 8009"));
        for d in [j17, root] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn unseen_newer_java_becomes_a_warning_and_a_hint_on_the_refusal() {
        let cp8 = java_home("1.8.0_511");
        let temurin = java_home("17.0.9");
        let root = tomcat_root("8.5.96", STOCK);
        let mut reg = cp_registry(&cp8);
        reg.add(
            RegView::Native64,
            r"SOFTWARE\Eclipse Adoptium\JDK\17.0.9.9-hotspot\hotspot\MSI",
            &[("Path", &temurin.to_string_lossy())],
        );
        let c = run(&root, power(&root, Vec::new()), &reg);
        assert_eq!(c.unseen_java.len(), 1);
        assert!(c
            .findings
            .iter()
            .any(|f| f.message.contains("won't find it")));
        assert!(c.targets[2]
            .refusal
            .as_deref()
            .unwrap()
            .contains("the Control Panel won't find it"));
        for d in [cp8, temurin, root] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn support_words_are_human() {
        assert_eq!(support_words(&ExtraStatus::EndOfLife), "End of life");
        assert_eq!(support_words(&ExtraStatus::Outdated), "Out of date");
        assert_eq!(support_words(&ExtraStatus::Current), "Up to date");
        assert_eq!(support_words(&ExtraStatus::Unknown), "Unknown");
    }
}
