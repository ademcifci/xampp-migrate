//! Which Java Tomcat will actually run on (read-only).
//!
//! Two answers, because XAMPP starts Tomcat two ways:
//!
//! - **Control Panel start:** XAMPP's top-level `catalina_start.bat` walks six
//!   `HKLM` keys with `reg query` and uses the first that exists. Inside it,
//!   `for /f ... find "JavaHome"` keeps the LAST `JavaHome` line of
//!   `reg query /s`'s output, so the last one in enumeration order wins.
//!   [`control_panel_java`] reproduces that. The script only fills `JAVA_HOME`
//!   (or `JRE_HOME`) when it isn't already set, so an environment value wins;
//!   that is reported, not applied silently.
//! - **Service:** procrun keeps the `jvm.dll` it uses under
//!   `Procrun 2.0\<name>\Parameters\Java`, value `Jvm` (`auto` means its own
//!   lookup).
//!
//! The registry is read through [`Registry`], so tests feed a fake tree.
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Which registry view a read uses. The 64-bit one is the one a 64-bit
/// `reg.exe` sees; XAMPP's Control Panel is a 32-bit program, so the 32-bit
/// view (`WOW6432Node`) is also read, to tell when the two differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RegView {
    Native64,
    Wow32,
}

/// A read-only view of `HKEY_LOCAL_MACHINE`. Keys are given without the hive
/// (`SOFTWARE\JavaSoft\JDK`) and compared case-insensitively.
pub trait Registry {
    /// Subkey names in registry order; `None` when the key doesn't exist.
    fn subkeys(&self, view: RegView, key: &str) -> Option<Vec<String>>;
    /// String values (name, data) in registry order. Empty when missing.
    fn string_values(&self, view: RegView, key: &str) -> Vec<(String, String)>;
}

/// The keys `catalina_start.bat` tries, in its order, with the variable the
/// script then fills (`true` = `JAVA_HOME`, `false` = `JRE_HOME`). Note that
/// `AdoptOpenJDK\JRE` goes through the script's JDK branch.
pub const CONTROL_PANEL_KEYS: [(&str, bool); 6] = [
    (r"SOFTWARE\JavaSoft\Java Development Kit", true),
    (r"SOFTWARE\JavaSoft\JDK", true),
    (r"SOFTWARE\AdoptOpenJDK\JDK", true),
    (r"SOFTWARE\JavaSoft\Java Runtime Environment", false),
    (r"SOFTWARE\JavaSoft\JRE", false),
    (r"SOFTWARE\AdoptOpenJDK\JRE", true),
];

/// Where other vendors register Java, which the Control Panel doesn't read.
const OTHER_VENDOR_KEYS: [&str; 6] = [
    r"SOFTWARE\Eclipse Adoptium\JDK",
    r"SOFTWARE\Eclipse Adoptium\JRE",
    r"SOFTWARE\Microsoft\JDK",
    r"SOFTWARE\Azul Systems\Zulu",
    r"SOFTWARE\BellSoft\Liberica",
    r"SOFTWARE\Eclipse Foundation\JDK",
];

/// Value names that hold a Java home in the other vendors' keys.
const OTHER_VENDOR_VALUES: [&str; 5] = [
    "javahome",
    "path",
    "installationpath",
    "installpath",
    "installdir",
];

const PROCRUN_KEY: &str = r"SOFTWARE\Apache Software Foundation\Procrun 2.0";
const MAX_DEPTH: usize = 8;
const MAX_KEYS: usize = 2000;

/// A Java home and the version it reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JavaHome {
    pub path: PathBuf,
    /// As written, e.g. `1.8.0_511` or `17.0.9`.
    pub version: Option<String>,
    /// 8 for `1.8.0_511`, 17 for `17.0.9`.
    pub feature: Option<u32>,
    /// `release file`, `java -version` or `unreadable`.
    pub read_from: &'static str,
}

impl JavaHome {
    /// "Java 8 (1.8.0_511) at C:\...".
    pub fn describe(&self) -> String {
        match (self.feature, &self.version) {
            (Some(f), Some(v)) => format!("Java {f} ({v}) at {}", self.path.display()),
            _ => format!(
                "Java of unknown version at {} (its version couldn't be read)",
                self.path.display()
            ),
        }
    }
}

/// What the XAMPP Control Panel's `catalina_start.bat` would pick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlPanelJava {
    /// The first key that exists (without the hive), or none of the six.
    pub key: Option<String>,
    /// `JAVA_HOME` or `JRE_HOME`: the variable the script fills from it.
    pub variable: &'static str,
    /// The last `JavaHome` value found under the key, as the script reads it.
    pub registry_home: Option<PathBuf>,
    /// Set when the variable already has a value in the environment: the
    /// script keeps that and never reads the registry's.
    pub environment_home: Option<PathBuf>,
    /// The Java the script ends up with: the environment's, else the registry's.
    pub java: Option<JavaHome>,
    /// The key and value the 32-bit registry view gives (the Control Panel is
    /// a 32-bit program), only when it differs from the 64-bit view.
    pub differs_in_32bit_view: Option<String>,
}

/// The Java Tomcat's service uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServiceJava {
    pub service: String,
    /// The `Jvm` value, as procrun stores it (`auto`, a `jvm.dll` path), or
    /// none when the service has no procrun parameters.
    pub jvm: Option<String>,
    /// `Jvm` is `auto`: procrun finds a Java by its own lookup.
    pub auto: bool,
    pub java: Option<JavaHome>,
    pub note: Option<String>,
}

/// A Java the Control Panel's lookup doesn't see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnseenJava {
    pub java: JavaHome,
    /// The Tomcat line it could run that the Control Panel's Java can't.
    pub tomcat_line: String,
    pub message: String,
}

fn norm_key(key: &str) -> String {
    key.to_ascii_lowercase()
}

/// A registered Java home without quotes or a trailing separator.
fn clean_home(raw: &str) -> PathBuf {
    let text = raw.trim().trim_matches('"');
    let trimmed = text.trim_end_matches(['\\', '/']);
    PathBuf::from(if trimmed.ends_with(':') {
        text
    } else {
        trimmed
    })
}

fn normalized_path(path: &str) -> String {
    path.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// Every `JavaHome` value under `key`, in the order `reg query <key> /s`
/// prints them: the key's own values, then each subkey (its values, then its
/// subkeys) in registry order.
pub fn java_homes_under(reg: &dyn Registry, view: RegView, key: &str) -> Vec<String> {
    fn walk(
        reg: &dyn Registry,
        view: RegView,
        key: &str,
        depth: usize,
        seen: &mut usize,
        out: &mut Vec<String>,
    ) {
        if depth > MAX_DEPTH || *seen > MAX_KEYS {
            return;
        }
        *seen += 1;
        for (name, data) in reg.string_values(view, key) {
            // `find "JavaHome"`: a case-sensitive match on the whole line.
            if name.contains("JavaHome") && !data.trim().is_empty() {
                out.push(data.trim().to_owned());
            }
        }
        for sub in reg.subkeys(view, key).unwrap_or_default() {
            walk(reg, view, &format!("{key}\\{sub}"), depth + 1, seen, out);
        }
    }
    let mut out = Vec::new();
    walk(reg, view, key, 0, &mut 0, &mut out);
    out
}

/// `catalina_start.bat`'s pick in one registry view: the first existing key
/// of [`CONTROL_PANEL_KEYS`], and the last `JavaHome` under it.
fn pick_in_view(reg: &dyn Registry, view: RegView) -> Option<(&'static str, bool, Option<String>)> {
    let (key, jdk) = CONTROL_PANEL_KEYS
        .iter()
        .find(|(key, _)| reg.subkeys(view, key).is_some())?;
    Some((key, *jdk, java_homes_under(reg, view, key).pop()))
}

/// Emulates `catalina_start.bat`. `env` reads an environment variable.
/// `version_of` reads a Java home's version.
pub fn control_panel_java(
    reg: &dyn Registry,
    env: &dyn Fn(&str) -> Option<String>,
    version_of: &dyn Fn(&Path) -> JavaHome,
) -> ControlPanelJava {
    let native = pick_in_view(reg, RegView::Native64);
    let (key, variable, registry_home) = match &native {
        Some((key, jdk, home)) => (
            Some((*key).to_owned()),
            if *jdk { "JAVA_HOME" } else { "JRE_HOME" },
            home.as_deref().map(clean_home),
        ),
        None => (None, "JAVA_HOME", None),
    };
    // `if NOT DEFINED JAVA_HOME` in the script: the environment wins, but
    // only once a key was found (no key means the script exits first).
    let environment_home = key
        .as_ref()
        .and_then(|_| env(variable))
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from);
    let chosen = environment_home.clone().or_else(|| registry_home.clone());
    let java = chosen.map(|home| version_of(&home));
    let wow = pick_in_view(reg, RegView::Wow32);
    let differs_in_32bit_view = match (&native, &wow) {
        (Some((k, _, h)), Some((k2, _, h2))) if k == k2 && h == h2 => None,
        (Some(_), Some((k2, _, h2))) => Some(format!(
            "In the 32-bit registry view, which the 32-bit XAMPP Control Panel may be given, the lookup ends at {}{}.",
            k2,
            h2.as_ref()
                .map(|h| format!(" with {h}"))
                .unwrap_or_default()
        )),
        (Some(_), None) => Some(
            "None of the six keys exists in the 32-bit registry view, which the 32-bit XAMPP Control Panel may be given; if Tomcat doesn't start from the Control Panel, that is why."
                .to_owned(),
        ),
        _ => None,
    };
    ControlPanelJava {
        key,
        variable,
        registry_home,
        environment_home,
        java,
        differs_in_32bit_view,
    }
}

/// `1.8.0_511` -> 8, `17.0.9` -> 17, `11` -> 11, `21-ea` -> 21.
pub fn feature_version(version: &str) -> Option<u32> {
    let v = version.trim().trim_matches('"');
    let mut parts = v.split(['.', '_', '-', '+']);
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 {
        parts.next()?.parse().ok()
    } else if first == 0 {
        None
    } else {
        Some(first)
    }
}

/// `JAVA_VERSION="1.8.0_511"` from a `release` file.
pub fn parse_release_file(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (name, value) = line.trim().split_once('=')?;
        (name.trim() == "JAVA_VERSION").then(|| value.trim().trim_matches('"').to_owned())
    })
}

/// The version out of `java -version` (stderr), e.g. `openjdk version "17.0.9"`
/// or `java version "1.8.0_511"`.
pub fn parse_java_dash_version(text: &str) -> Option<String> {
    let re = regex::Regex::new(r#"version\s+"([^"]+)""#).unwrap();
    re.captures(text).map(|c| c[1].to_owned())
}

/// Reads a Java home's version: the `release` file, then (only if that is
/// missing) `bin\java.exe -version` through `run`, which returns its stderr.
pub fn read_home(home: &Path, run: &dyn Fn(&Path) -> Option<String>) -> JavaHome {
    let from_file = std::fs::read_to_string(home.join("release"))
        .ok()
        .and_then(|t| parse_release_file(&t));
    let (version, read_from) = match from_file {
        Some(v) => (Some(v), "release file"),
        None => match run(&home.join("bin").join("java.exe"))
            .as_deref()
            .and_then(parse_java_dash_version)
        {
            Some(v) => (Some(v), "java -version"),
            None => (None, "unreadable"),
        },
    };
    JavaHome {
        path: home.to_path_buf(),
        feature: version.as_deref().and_then(feature_version),
        version,
        read_from,
    }
}

/// [`read_home`] that runs `java.exe -version` for real (30 s limit).
pub fn read_home_live(home: &Path) -> JavaHome {
    read_home(home, &|exe| {
        if !exe.is_file() {
            return None;
        }
        let mut cmd = crate::platform::command(exe);
        cmd.arg("-version");
        let out =
            crate::platform::output_with_timeout(&mut cmd, std::time::Duration::from_secs(30))
                .ok()?;
        Some(String::from_utf8_lossy(&out.stderr).into_owned())
    })
}

/// The Java home a `jvm.dll` belongs to: the nearest ancestor (up to four
/// levels) with a `release` file, else with `bin\java.exe`, else the
/// conventional `...\bin\server\jvm.dll` grandparent.
pub fn home_from_jvm_dll(jvm: &Path) -> Option<PathBuf> {
    let ancestors: Vec<&Path> = jvm.ancestors().skip(1).take(5).collect();
    ancestors
        .iter()
        .find(|p| p.join("release").is_file())
        .or_else(|| {
            ancestors
                .iter()
                .find(|p| p.join("bin").join("java.exe").is_file())
        })
        .map(|p| p.to_path_buf())
        .or_else(|| {
            // ...\bin\server\jvm.dll or ...\bin\client\jvm.dll
            jvm.parent()?.parent()?.parent().map(Path::to_path_buf)
        })
}

/// A service's procrun `Jvm` value. Tried in the 64-bit view, then 32-bit.
pub fn service_java(
    reg: &dyn Registry,
    service: &str,
    version_of: &dyn Fn(&Path) -> JavaHome,
) -> ServiceJava {
    let key = format!("{PROCRUN_KEY}\\{service}\\Parameters\\Java");
    let jvm = [RegView::Native64, RegView::Wow32].iter().find_map(|view| {
        reg.string_values(*view, &key)
            .into_iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("Jvm"))
            .map(|(_, data)| data.trim().to_owned())
    });
    let Some(jvm) = jvm else {
        return ServiceJava {
            service: service.to_owned(),
            jvm: None,
            auto: false,
            java: None,
            note: Some(format!(
                "{service} has no procrun Java settings in the registry, so which Java it uses isn't known."
            )),
        };
    };
    if jvm.is_empty() || jvm.eq_ignore_ascii_case("auto") {
        return ServiceJava {
            service: service.to_owned(),
            jvm: Some(jvm),
            auto: true,
            java: None,
            note: Some(
                "The service's Java is set to auto, so Windows' service runner (procrun) looks one up itself."
                    .to_owned(),
            ),
        };
    }
    let java = home_from_jvm_dll(Path::new(&jvm)).map(|home| version_of(&home));
    ServiceJava {
        service: service.to_owned(),
        jvm: Some(jvm),
        auto: false,
        java,
        note: None,
    }
}

/// The highest supported Tomcat line a Java with this feature version can run.
pub fn highest_line_for(feature: u32) -> &'static str {
    if feature >= 17 {
        "11.0"
    } else if feature >= 11 {
        "10.1"
    } else {
        "9.0"
    }
}

/// The Java version a Tomcat line needs at least.
pub fn java_needed(line: &str) -> Option<u32> {
    match line {
        "9.0" => Some(8),
        "10.1" => Some(11),
        "11.0" => Some(17),
        _ => None,
    }
}

/// Java installs registered only where the Control Panel doesn't look, whose
/// feature version is higher than what the Control Panel finds.
pub fn unseen_java(
    reg: &dyn Registry,
    cp: &ControlPanelJava,
    version_of: &dyn Fn(&Path) -> JavaHome,
) -> Vec<UnseenJava> {
    let mut known: Vec<String> = cp
        .java
        .iter()
        .map(|j| normalized_path(&j.path.to_string_lossy()))
        .collect();
    for (key, _) in CONTROL_PANEL_KEYS {
        for home in java_homes_under(reg, RegView::Native64, key) {
            known.push(normalized_path(&home));
        }
    }
    let seen_feature = cp.java.as_ref().and_then(|j| j.feature).unwrap_or(0);
    let mut found: Vec<JavaHome> = Vec::new();
    for key in OTHER_VENDOR_KEYS {
        for view in [RegView::Native64, RegView::Wow32] {
            let mut keys = vec![key.to_owned()];
            let mut index = 0;
            while index < keys.len() && keys.len() < MAX_KEYS {
                let current = keys[index].clone();
                index += 1;
                for (name, data) in reg.string_values(view, &current) {
                    if !OTHER_VENDOR_VALUES.contains(&norm_key(&name).as_str()) {
                        continue;
                    }
                    let path = clean_home(&data);
                    let id = normalized_path(&path.to_string_lossy());
                    if id.is_empty()
                        || known.contains(&id)
                        || !path.is_dir()
                        || found
                            .iter()
                            .any(|j| normalized_path(&j.path.to_string_lossy()) == id)
                    {
                        continue;
                    }
                    let java = version_of(&path);
                    if java.feature.is_some() {
                        found.push(java);
                    }
                }
                if keys.len() < MAX_KEYS && current.matches('\\').count() < MAX_DEPTH {
                    for sub in reg.subkeys(view, &current).unwrap_or_default() {
                        keys.push(format!("{current}\\{sub}"));
                    }
                }
            }
        }
    }
    found.sort_by_key(|j| std::cmp::Reverse(j.feature));
    found
        .into_iter()
        .filter(|j| j.feature.unwrap_or(0) > seen_feature)
        .map(|java| {
            let feature = java.feature.unwrap_or(0);
            let line = highest_line_for(feature).to_owned();
            let message = format!(
                "Java {feature} is installed at {}, but the XAMPP Control Panel won't find it: it only looks under the JavaSoft and AdoptOpenJDK registry keys. To run Tomcat {line} from the Control Panel, install a Java that registers under the JavaSoft keys (Oracle's installer does; Eclipse Temurin's has an option for it), or run Tomcat as a service.",
                java.path.display()
            );
            UnseenJava {
                java,
                tomcat_line: line,
                message,
            }
        })
        .collect()
}

/// The text a person sees for a Java.
pub fn java_label(java: &Option<JavaHome>) -> String {
    java.as_ref()
        .map_or_else(|| "not found".to_owned(), JavaHome::describe)
}

/// The real registry.
#[cfg(windows)]
pub struct WindowsRegistry;

#[cfg(windows)]
impl WindowsRegistry {
    fn open(view: RegView, key: &str) -> Option<windows_sys::Win32::System::Registry::HKEY> {
        use windows_sys::Win32::System::Registry::{
            RegOpenKeyExW, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
        };
        let wide: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
        let sam = KEY_READ
            | match view {
                RegView::Native64 => KEY_WOW64_64KEY,
                RegView::Wow32 => KEY_WOW64_32KEY,
            };
        let mut handle = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated and outlives the call; `handle` is
        // a valid out pointer.
        let status =
            unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide.as_ptr(), 0, sam, &mut handle) };
        (status == 0).then_some(handle)
    }
}

#[cfg(windows)]
impl Registry for WindowsRegistry {
    fn subkeys(&self, view: RegView, key: &str) -> Option<Vec<String>> {
        use windows_sys::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW};
        let handle = Self::open(view, key)?;
        let mut out = Vec::new();
        for index in 0..u32::MAX {
            let mut name = vec![0u16; 256];
            let mut len = name.len() as u32;
            // SAFETY: `name` holds `len` UTF-16 units; the other pointers are
            // null, which the API allows.
            let status = unsafe {
                RegEnumKeyExW(
                    handle,
                    index,
                    name.as_mut_ptr(),
                    &mut len,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if status != 0 {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        // SAFETY: `handle` was opened above and isn't used again.
        unsafe { RegCloseKey(handle) };
        Some(out)
    }

    fn string_values(&self, view: RegView, key: &str) -> Vec<(String, String)> {
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegEnumValueW, REG_EXPAND_SZ, REG_SZ,
        };
        let Some(handle) = Self::open(view, key) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for index in 0..u32::MAX {
            let mut name = vec![0u16; 16384];
            let mut name_len = name.len() as u32;
            let mut kind = 0u32;
            let mut data = vec![0u8; 8192];
            let mut data_len = data.len() as u32;
            // SAFETY: both buffers are as long as the lengths passed with them.
            let status = unsafe {
                RegEnumValueW(
                    handle,
                    index,
                    name.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null(),
                    &mut kind,
                    data.as_mut_ptr(),
                    &mut data_len,
                )
            };
            // ERROR_MORE_DATA (234): a value longer than any path; skip it.
            if status == 234 {
                continue;
            }
            if status != 0 {
                break;
            }
            if kind != REG_SZ && kind != REG_EXPAND_SZ {
                continue;
            }
            let units: Vec<u16> = data[..data_len as usize]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .take_while(|u| *u != 0)
                .collect();
            out.push((
                String::from_utf16_lossy(&name[..name_len as usize]),
                String::from_utf16_lossy(&units),
            ));
        }
        // SAFETY: `handle` was opened above and isn't used again.
        unsafe { RegCloseKey(handle) };
        out
    }
}

/// On other platforms there is no registry; every key is missing.
#[cfg(not(windows))]
pub struct WindowsRegistry;

#[cfg(not(windows))]
impl Registry for WindowsRegistry {
    fn subkeys(&self, _: RegView, _: &str) -> Option<Vec<String>> {
        None
    }
    fn string_values(&self, _: RegView, _: &str) -> Vec<(String, String)> {
        Vec::new()
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::collections::BTreeMap;

    /// One key: its values, then its subkeys.
    type FakeKey = (Vec<(String, String)>, Vec<String>);

    /// A registry tree in memory. Subkeys and values keep insertion order.
    #[derive(Default)]
    pub struct FakeRegistry {
        keys: BTreeMap<(u8, String), FakeKey>,
    }

    fn view_id(view: RegView) -> u8 {
        match view {
            RegView::Native64 => 0,
            RegView::Wow32 => 1,
        }
    }

    impl FakeRegistry {
        /// Adds a key (and its parents, so they enumerate) with values.
        pub fn add(&mut self, view: RegView, key: &str, values: &[(&str, &str)]) {
            let parts: Vec<&str> = key.split('\\').collect();
            for depth in 1..=parts.len() {
                let path = parts[..depth].join("\\");
                self.keys
                    .entry((view_id(view), norm_key(&path)))
                    .or_default();
                if depth > 1 {
                    let parent = parts[..depth - 1].join("\\");
                    let child = parts[depth - 1].to_owned();
                    let subs = &mut self
                        .keys
                        .get_mut(&(view_id(view), norm_key(&parent)))
                        .unwrap()
                        .1;
                    if !subs.contains(&child) {
                        subs.push(child);
                    }
                }
            }
            let entry = self.keys.get_mut(&(view_id(view), norm_key(key))).unwrap();
            for (n, v) in values {
                entry.0.push(((*n).to_owned(), (*v).to_owned()));
            }
        }
    }

    impl Registry for FakeRegistry {
        fn subkeys(&self, view: RegView, key: &str) -> Option<Vec<String>> {
            self.keys
                .get(&(view_id(view), norm_key(key)))
                .map(|k| k.1.clone())
        }
        fn string_values(&self, view: RegView, key: &str) -> Vec<(String, String)> {
            self.keys
                .get(&(view_id(view), norm_key(key)))
                .map(|k| k.0.clone())
                .unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeRegistry;
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tomcat-java-{tag}-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn java_with_release(tag: &str, release: &str) -> PathBuf {
        let dir = temp_dir(tag);
        std::fs::write(dir.join("release"), release).unwrap();
        dir
    }

    fn no_run(_: &Path) -> Option<String> {
        None
    }

    fn read(home: &Path) -> JavaHome {
        read_home(home, &no_run)
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    const N: RegView = RegView::Native64;

    #[test]
    fn release_file_formats_map_to_feature_versions() {
        let j8 = java_with_release("r8", "JAVA_VERSION=\"1.8.0_511\"\nOS_NAME=\"Windows\"\n");
        let j17 = java_with_release(
            "r17",
            "IMPLEMENTOR=\"Eclipse Adoptium\"\nJAVA_VERSION=\"17.0.9\"\n",
        );
        let a = read(&j8);
        assert_eq!(a.version.as_deref(), Some("1.8.0_511"));
        assert_eq!(a.feature, Some(8));
        assert_eq!(a.read_from, "release file");
        let b = read(&j17);
        assert_eq!(
            (b.version.as_deref(), b.feature),
            (Some("17.0.9"), Some(17))
        );
        assert_eq!(feature_version("21-ea"), Some(21));
        assert_eq!(feature_version("11"), Some(11));
        assert_eq!(feature_version("1.7.0_80"), Some(7));
        assert_eq!(feature_version("junk"), None);
        for d in [j8, j17] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn missing_release_file_falls_back_to_java_dash_version_only_then() {
        let dir = temp_dir("fallback");
        let ran = std::cell::Cell::new(0);
        let run = |exe: &Path| {
            ran.set(ran.get() + 1);
            assert!(exe.ends_with("bin\\java.exe") || exe.ends_with("bin/java.exe"));
            Some("openjdk version \"17.0.9\" 2023-10-17\nOpenJDK Runtime Environment".to_owned())
        };
        let j = read_home(&dir, &run);
        assert_eq!((j.feature, j.read_from), (Some(17), "java -version"));
        assert_eq!(ran.get(), 1);
        std::fs::write(dir.join("release"), "JAVA_VERSION=\"11.0.2\"\n").unwrap();
        let j = read_home(&dir, &run);
        assert_eq!((j.feature, j.read_from), (Some(11), "release file"));
        assert_eq!(ran.get(), 1, "the file is enough; java.exe isn't run");
        let unreadable = read_home(&dir.join("nothing"), &no_run);
        assert_eq!(
            (unreadable.feature, unreadable.read_from),
            (None, "unreadable")
        );
        assert_eq!(
            parse_java_dash_version("java version \"1.8.0_511\"\nJava(TM) SE"),
            Some("1.8.0_511".into())
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_first_existing_key_wins_even_when_a_later_one_has_java() {
        let mut reg = FakeRegistry::default();
        // JDK key exists but is empty of JavaHome; a JRE key has one.
        reg.add(
            N,
            r"SOFTWARE\JavaSoft\Java Development Kit",
            &[("Note", "x")],
        );
        reg.add(
            N,
            r"SOFTWARE\JavaSoft\Java Runtime Environment\1.8",
            &[("JavaHome", r"C:\Java\jre8")],
        );
        let cp = control_panel_java(&reg, &no_env, &read);
        assert_eq!(
            cp.key.as_deref(),
            Some(r"SOFTWARE\JavaSoft\Java Development Kit")
        );
        assert_eq!(cp.variable, "JAVA_HOME");
        assert_eq!(cp.registry_home, None);
        assert!(cp.java.is_none());
    }

    #[test]
    fn the_last_java_home_in_enumeration_order_wins() {
        let jre8 = java_with_release("last8", "JAVA_VERSION=\"1.8.0_511\"\n");
        let mut reg = FakeRegistry::default();
        let base = r"SOFTWARE\JavaSoft\Java Runtime Environment";
        reg.add(N, base, &[("CurrentVersion", "1.8")]);
        reg.add(
            N,
            &format!("{base}\\1.8"),
            &[("JavaHome", r"C:\Java\older")],
        );
        reg.add(
            N,
            &format!("{base}\\1.8.0_511"),
            &[("JavaHome", &jre8.to_string_lossy())],
        );
        let cp = control_panel_java(&reg, &no_env, &read);
        assert_eq!(cp.key.as_deref(), Some(base));
        assert_eq!(cp.variable, "JRE_HOME");
        assert_eq!(cp.registry_home.as_deref(), Some(jre8.as_path()));
        assert_eq!(cp.java.as_ref().and_then(|j| j.feature), Some(8));
        // Not found in the 32-bit view: said so.
        assert!(cp
            .differs_in_32bit_view
            .as_deref()
            .unwrap()
            .contains("32-bit"));
        std::fs::remove_dir_all(jre8).unwrap();
    }

    #[test]
    fn jdk_keys_come_before_jre_keys_and_adoptopenjdk_jre_uses_java_home() {
        let mut reg = FakeRegistry::default();
        reg.add(N, r"SOFTWARE\JavaSoft\JRE\1.8", &[("JavaHome", r"C:\jre")]);
        reg.add(
            N,
            r"SOFTWARE\AdoptOpenJDK\JDK\17",
            &[("JavaHome", r"C:\jdk17")],
        );
        let cp = control_panel_java(&reg, &no_env, &read);
        assert_eq!(cp.key.as_deref(), Some(r"SOFTWARE\AdoptOpenJDK\JDK"));
        assert_eq!(cp.registry_home.as_deref(), Some(Path::new(r"C:\jdk17")));

        let mut only_adopt_jre = FakeRegistry::default();
        only_adopt_jre.add(
            N,
            r"SOFTWARE\AdoptOpenJDK\JRE\11",
            &[("JavaHome", r"C:\jre11")],
        );
        let cp = control_panel_java(&only_adopt_jre, &no_env, &read);
        assert_eq!(cp.variable, "JAVA_HOME");
    }

    #[test]
    fn no_key_at_all_means_no_java_for_the_control_panel() {
        let reg = FakeRegistry::default();
        let cp = control_panel_java(&reg, &no_env, &read);
        assert_eq!((cp.key, cp.registry_home, cp.java), (None, None, None));
    }

    #[test]
    fn an_environment_value_beats_the_registry_as_the_script_does() {
        let mut reg = FakeRegistry::default();
        reg.add(
            N,
            r"SOFTWARE\JavaSoft\JDK\17",
            &[("JavaHome", r"C:\reg-home")],
        );
        let env = |name: &str| (name == "JAVA_HOME").then(|| r"C:\env-home".to_owned());
        let cp = control_panel_java(&reg, &env, &read);
        assert_eq!(
            cp.environment_home.as_deref(),
            Some(Path::new(r"C:\env-home"))
        );
        assert_eq!(cp.java.unwrap().path, PathBuf::from(r"C:\env-home"));
        // The wrong variable for the key's branch doesn't count.
        let env = |name: &str| (name == "JRE_HOME").then(|| r"C:\env-home".to_owned());
        let cp = control_panel_java(&reg, &env, &read);
        assert_eq!(cp.environment_home, None);
        assert_eq!(cp.java.unwrap().path, PathBuf::from(r"C:\reg-home"));
    }

    #[test]
    fn the_32_bit_view_is_compared() {
        let mut reg = FakeRegistry::default();
        reg.add(N, r"SOFTWARE\JavaSoft\JRE\1.8", &[("JavaHome", r"C:\j")]);
        reg.add(
            RegView::Wow32,
            r"SOFTWARE\JavaSoft\JRE\1.8",
            &[("JavaHome", r"C:\j")],
        );
        assert!(control_panel_java(&reg, &no_env, &read)
            .differs_in_32bit_view
            .is_none());
        let mut reg = FakeRegistry::default();
        reg.add(N, r"SOFTWARE\JavaSoft\JRE\1.8", &[("JavaHome", r"C:\j")]);
        reg.add(
            RegView::Wow32,
            r"SOFTWARE\JavaSoft\JRE\1.8",
            &[("JavaHome", r"C:\other")],
        );
        assert!(control_panel_java(&reg, &no_env, &read)
            .differs_in_32bit_view
            .unwrap()
            .contains(r"C:\other"));
    }

    #[test]
    fn service_jvm_is_read_and_auto_is_reported() {
        let home = java_with_release("svc", "JAVA_VERSION=\"17.0.9\"\n");
        std::fs::create_dir_all(home.join("bin").join("server")).unwrap();
        let dll = home.join("bin").join("server").join("jvm.dll");
        let mut reg = FakeRegistry::default();
        let key = |n: &str| {
            format!(r"SOFTWARE\Apache Software Foundation\Procrun 2.0\{n}\Parameters\Java")
        };
        reg.add(N, &key("Tomcat9"), &[("Jvm", &dll.to_string_lossy())]);
        reg.add(N, &key("Tomcat8"), &[("Jvm", "auto")]);
        let s = service_java(&reg, "Tomcat9", &read);
        assert!(!s.auto);
        assert_eq!(s.java.as_ref().and_then(|j| j.feature), Some(17));
        assert_eq!(s.java.unwrap().path, home);
        let a = service_java(&reg, "Tomcat8", &read);
        assert!(a.auto && a.java.is_none());
        assert!(a.note.unwrap().contains("auto"));
        let none = service_java(&reg, "Missing", &read);
        assert!(none.jvm.is_none() && none.note.is_some());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn newer_java_registered_elsewhere_is_reported_with_the_sentence() {
        let jre8 = java_with_release("u8", "JAVA_VERSION=\"1.8.0_511\"\n");
        let temurin = java_with_release("u17", "JAVA_VERSION=\"17.0.9\"\n");
        let ms11 = java_with_release("u11", "JAVA_VERSION=\"11.0.21\"\n");
        let old = java_with_release("u7", "JAVA_VERSION=\"1.7.0_80\"\n");
        let mut reg = FakeRegistry::default();
        reg.add(
            N,
            r"SOFTWARE\JavaSoft\Java Runtime Environment\1.8.0_511",
            &[("JavaHome", &jre8.to_string_lossy())],
        );
        reg.add(
            N,
            r"SOFTWARE\Eclipse Adoptium\JDK\17.0.9.9-hotspot\hotspot\MSI",
            &[("Path", &format!("{}\\", temurin.display()))],
        );
        reg.add(
            N,
            r"SOFTWARE\Microsoft\JDK\11.0.21.9-hotspot\hotspot\MSI",
            &[("Path", &ms11.to_string_lossy())],
        );
        reg.add(
            N,
            r"SOFTWARE\Azul Systems\Zulu\zulu-7",
            &[("InstallationPath", &old.to_string_lossy())],
        );
        let cp = control_panel_java(&reg, &no_env, &read);
        let unseen = unseen_java(&reg, &cp, &read);
        let features: Vec<_> = unseen.iter().map(|u| u.java.feature.unwrap()).collect();
        assert_eq!(
            features,
            [17, 11],
            "newer only, newest first; Java 7 isn't newer"
        );
        assert_eq!(unseen[0].tomcat_line, "11.0");
        assert_eq!(unseen[1].tomcat_line, "10.1");
        assert_eq!(
            unseen[0].message,
            format!(
                "Java 17 is installed at {}, but the XAMPP Control Panel won't find it: it only looks under the JavaSoft and AdoptOpenJDK registry keys. To run Tomcat 11.0 from the Control Panel, install a Java that registers under the JavaSoft keys (Oracle's installer does; Eclipse Temurin's has an option for it), or run Tomcat as a service.",
                temurin.display()
            )
        );
        // A Java the Control Panel can see isn't "unseen".
        reg.add(
            N,
            r"SOFTWARE\JavaSoft\JDK\17",
            &[("JavaHome", &temurin.to_string_lossy())],
        );
        let cp = control_panel_java(&reg, &no_env, &read);
        let features: Vec<_> = unseen_java(&reg, &cp, &read)
            .iter()
            .map(|u| u.java.feature.unwrap())
            .collect();
        assert!(
            features.is_empty(),
            "the JDK key now wins and covers 17 and 8's JRE key is skipped: {features:?}"
        );
        for d in [jre8, temurin, ms11, old] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn highest_line_and_needs() {
        assert_eq!(highest_line_for(8), "9.0");
        assert_eq!(highest_line_for(11), "10.1");
        assert_eq!(highest_line_for(21), "11.0");
        assert_eq!(java_needed("10.1"), Some(11));
        assert_eq!(java_needed("8.5"), None);
    }
}
