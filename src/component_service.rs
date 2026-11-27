//! A Windows service's start type, read and changed through the service
//! control manager, behind a trait so everything built on it (Turn off /
//! Turn back on) is tested against a fake and never touches a real service.
use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::error::{MigrateError, Result};

/// How long a stop or start request is waited for.
const WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartType {
    Automatic,
    AutomaticDelayed,
    Manual,
    Disabled,
}

impl StartType {
    /// For messages and the GUI.
    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::AutomaticDelayed => "Automatic (delayed start)",
            Self::Manual => "Manual",
            Self::Disabled => "Disabled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceState {
    pub start_type: StartType,
    /// Running or on its way up; false only when stopped.
    pub running: bool,
    pub image_path: String,
}

/// A service's definition as far as an update to its program needs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceConfig {
    /// The service's command line (`lpBinaryPathName`), exactly as stored.
    pub image_path: String,
    pub display_name: String,
    pub description: Option<String>,
    /// The account it runs as (`lpServiceStartName`); empty when none is set.
    pub account: String,
}

impl ServiceConfig {
    /// Local System, Local Service and Network Service need no password, so
    /// a service on one of them can be repointed without asking for one.
    pub fn runs_without_password(&self) -> bool {
        let a = self.account.trim().to_ascii_lowercase();
        a.is_empty()
            || a == "localsystem"
            || a == r"nt authority\localsystem"
            || a == r"nt authority\localservice"
            || a == r"nt authority\networkservice"
    }
}

pub trait ServiceManager {
    fn query(&self, name: &str) -> Result<ServiceState>;
    /// The full definition: command line, display name, description, account.
    fn config(&self, name: &str) -> Result<ServiceConfig>;
    /// Changes only the command line and the display name; the account,
    /// start type and everything else stay as they are.
    fn set_image_and_display(&self, name: &str, image_path: &str, display_name: &str)
        -> Result<()>;
    fn set_start_type(&self, name: &str, start: StartType) -> Result<()>;
    fn start(&self, name: &str) -> Result<()>;
    /// Waits until the service is stopped, bounded.
    fn stop(&self, name: &str) -> Result<()>;
}

/// The real service control manager.
pub struct WindowsServices;

impl ServiceManager for WindowsServices {
    fn query(&self, name: &str) -> Result<ServiceState> {
        let (start_type, image_path) = win::read_config(name).map_err(|e| io_error(name, &e))?;
        let state = crate::discover::service_current_state(name).map_err(|e| io_error(name, &e))?;
        Ok(ServiceState {
            start_type,
            running: state != 1,
            image_path,
        })
    }

    fn config(&self, name: &str) -> Result<ServiceConfig> {
        win::read_full(name).map_err(|e| io_error(name, &e))
    }

    fn set_image_and_display(
        &self,
        name: &str,
        image_path: &str,
        display_name: &str,
    ) -> Result<()> {
        win::write_image_and_display(name, image_path, display_name).map_err(|e| io_error(name, &e))
    }

    fn set_start_type(&self, name: &str, start: StartType) -> Result<()> {
        win::write_start_type(name, start).map_err(|e| io_error(name, &e))
    }

    fn start(&self, name: &str) -> Result<()> {
        crate::services::request_service_state(name, true)?;
        crate::services::wait_for_service_state(name, true, WAIT)
    }

    fn stop(&self, name: &str) -> Result<()> {
        crate::services::request_service_state(name, false)?;
        crate::services::wait_for_service_state(name, false, WAIT)
    }
}

fn io_error(name: &str, e: &std::io::Error) -> MigrateError {
    MigrateError::GateBlocked(format!(
        "couldn't read or change the {name} service ({e}); this needs administrator rights"
    ))
}

#[cfg(windows)]
mod win {
    use super::{ServiceConfig, StartType};
    use windows_sys::Win32::System::Services::{
        ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, OpenSCManagerW,
        OpenServiceW, QueryServiceConfig2W, QueryServiceConfigW, QUERY_SERVICE_CONFIGW,
        SC_MANAGER_CONNECT, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG,
        SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_CONFIG_DESCRIPTION,
        SERVICE_DELAYED_AUTO_START_INFO, SERVICE_DEMAND_START, SERVICE_DESCRIPTIONW,
        SERVICE_DISABLED, SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG,
    };

    type Handle = windows_sys::Win32::System::Services::SC_HANDLE;

    /// Closes a service handle and the manager's on every path.
    struct Open {
        scm: Handle,
        service: Handle,
    }

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: both handles were returned by the Open* calls below and
            // are closed exactly once, here.
            unsafe {
                CloseServiceHandle(self.service);
                CloseServiceHandle(self.scm);
            }
        }
    }

    fn open(name: &str, access: u32) -> std::io::Result<Open> {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: null machine and database names mean the local active database.
        let scm = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
        if scm.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `scm` is open and `wide` is NUL-terminated.
        let service = unsafe { OpenServiceW(scm, wide.as_ptr(), access) };
        if service.is_null() {
            let e = std::io::Error::last_os_error();
            // SAFETY: `scm` is open and not used again.
            unsafe { CloseServiceHandle(scm) };
            return Err(e);
        }
        Ok(Open { scm, service })
    }

    pub fn read_config(name: &str) -> std::io::Result<(StartType, String)> {
        let handle = open(name, SERVICE_QUERY_CONFIG)?;
        // 8-byte aligned buffer: QUERY_SERVICE_CONFIGW holds pointers.
        let mut needed = 0u32;
        // SAFETY: a null buffer of size 0 asks only for the size needed.
        unsafe { QueryServiceConfigW(handle.service, std::ptr::null_mut(), 0, &mut needed) };
        if needed == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        // SAFETY: the buffer holds at least `needed` bytes and is aligned for
        // QUERY_SERVICE_CONFIGW.
        let ok = unsafe {
            QueryServiceConfigW(
                handle.service,
                buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>(),
                (buffer.len() * 8) as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: on success the buffer starts with an initialised
        // QUERY_SERVICE_CONFIGW whose strings point into the same buffer.
        let config = unsafe { &*buffer.as_ptr().cast::<QUERY_SERVICE_CONFIGW>() };
        let image = if config.lpBinaryPathName.is_null() {
            String::new()
        } else {
            // SAFETY: NUL-terminated UTF-16 inside the buffer.
            unsafe {
                let p = config.lpBinaryPathName;
                let len = (0..).take_while(|&i| *p.add(i) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
            }
        };
        let start = match config.dwStartType {
            SERVICE_AUTO_START => {
                if delayed(&handle)? {
                    StartType::AutomaticDelayed
                } else {
                    StartType::Automatic
                }
            }
            SERVICE_DISABLED => StartType::Disabled,
            SERVICE_DEMAND_START => StartType::Manual,
            // Boot and system start only exist for drivers.
            _ => StartType::Manual,
        };
        Ok((start, image))
    }

    fn delayed(handle: &Open) -> std::io::Result<bool> {
        let mut info = SERVICE_DELAYED_AUTO_START_INFO {
            fDelayedAutostart: 0,
        };
        let mut needed = 0u32;
        // SAFETY: the buffer is one SERVICE_DELAYED_AUTO_START_INFO and its
        // size is passed.
        let ok = unsafe {
            QueryServiceConfig2W(
                handle.service,
                SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                (&mut info as *mut SERVICE_DELAYED_AUTO_START_INFO).cast(),
                std::mem::size_of::<SERVICE_DELAYED_AUTO_START_INFO>() as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(info.fDelayedAutostart != 0)
    }

    fn set_delayed(handle: &Open, on: bool) -> std::io::Result<()> {
        let info = SERVICE_DELAYED_AUTO_START_INFO {
            fDelayedAutostart: i32::from(on),
        };
        // SAFETY: `info` is a valid SERVICE_DELAYED_AUTO_START_INFO for the
        // info level passed.
        let ok = unsafe {
            ChangeServiceConfig2W(
                handle.service,
                SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                (&info as *const SERVICE_DELAYED_AUTO_START_INFO).cast(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    fn wide_string(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        // SAFETY: a NUL-terminated UTF-16 string inside a buffer the caller owns.
        unsafe {
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
        }
    }

    pub fn read_full(name: &str) -> std::io::Result<ServiceConfig> {
        let handle = open(name, SERVICE_QUERY_CONFIG)?;
        let mut needed = 0u32;
        // SAFETY: a null buffer of size 0 asks only for the size needed.
        unsafe { QueryServiceConfigW(handle.service, std::ptr::null_mut(), 0, &mut needed) };
        if needed == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        // SAFETY: the buffer holds at least `needed` bytes and is aligned.
        let ok = unsafe {
            QueryServiceConfigW(
                handle.service,
                buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>(),
                (buffer.len() * 8) as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: on success the buffer starts with an initialised
        // QUERY_SERVICE_CONFIGW whose strings point into the same buffer.
        let config = unsafe { &*buffer.as_ptr().cast::<QUERY_SERVICE_CONFIGW>() };
        let image_path = wide_string(config.lpBinaryPathName);
        let display_name = wide_string(config.lpDisplayName);
        let account = wide_string(config.lpServiceStartName);

        let mut needed = 0u32;
        // SAFETY: size query only.
        unsafe {
            QueryServiceConfig2W(
                handle.service,
                SERVICE_CONFIG_DESCRIPTION,
                std::ptr::null_mut(),
                0,
                &mut needed,
            )
        };
        let mut description = None;
        if needed > 0 {
            let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
            // SAFETY: the buffer holds `needed` bytes and is 8-byte aligned.
            let ok = unsafe {
                QueryServiceConfig2W(
                    handle.service,
                    SERVICE_CONFIG_DESCRIPTION,
                    buf.as_mut_ptr().cast(),
                    (buf.len() * 8) as u32,
                    &mut needed,
                )
            };
            if ok != 0 {
                // SAFETY: success initialised a SERVICE_DESCRIPTIONW in `buf`.
                let info = unsafe { &*buf.as_ptr().cast::<SERVICE_DESCRIPTIONW>() };
                if !info.lpDescription.is_null() {
                    description = Some(wide_string(info.lpDescription));
                }
            }
        }
        Ok(ServiceConfig {
            image_path,
            display_name,
            description,
            account,
        })
    }

    pub fn write_image_and_display(
        name: &str,
        image_path: &str,
        display_name: &str,
    ) -> std::io::Result<()> {
        let handle = open(name, SERVICE_CHANGE_CONFIG | SERVICE_QUERY_CONFIG)?;
        let image: Vec<u16> = image_path.encode_utf16().chain(Some(0)).collect();
        let display: Vec<u16> = display_name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: both strings are NUL-terminated and outlive the call; every
        // other pointer is null and every other field SERVICE_NO_CHANGE, so
        // only the command line and display name change (the account and its
        // password are left alone).
        let ok = unsafe {
            ChangeServiceConfigW(
                handle.service,
                SERVICE_NO_CHANGE,
                SERVICE_NO_CHANGE,
                SERVICE_NO_CHANGE,
                image.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                display.as_ptr(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn write_start_type(name: &str, start: StartType) -> std::io::Result<()> {
        let handle = open(name, SERVICE_CHANGE_CONFIG | SERVICE_QUERY_CONFIG)?;
        let raw = match start {
            StartType::Automatic | StartType::AutomaticDelayed => SERVICE_AUTO_START,
            StartType::Manual => SERVICE_DEMAND_START,
            StartType::Disabled => SERVICE_DISABLED,
        };
        let auto = matches!(start, StartType::Automatic | StartType::AutomaticDelayed);
        if !auto {
            // The flag only applies to automatic services; clearing it first
            // keeps a later switch back to Automatic from becoming delayed.
            let _ = set_delayed(&handle, false);
        }
        // SAFETY: every string pointer is null and every other field is
        // SERVICE_NO_CHANGE, so only the start type changes.
        let ok = unsafe {
            ChangeServiceConfigW(
                handle.service,
                SERVICE_NO_CHANGE,
                raw,
                SERVICE_NO_CHANGE,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if auto {
            set_delayed(&handle, start == StartType::AutomaticDelayed)?;
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod win {
    use super::{ServiceConfig, StartType};
    fn unsupported() -> std::io::Error {
        std::io::Error::other("Windows services are only available on Windows")
    }
    pub fn read_full(_: &str) -> std::io::Result<ServiceConfig> {
        Err(unsupported())
    }
    pub fn write_image_and_display(_: &str, _: &str, _: &str) -> std::io::Result<()> {
        Err(unsupported())
    }
    pub fn read_config(_: &str) -> std::io::Result<(StartType, String)> {
        Err(unsupported())
    }
    pub fn write_start_type(_: &str, _: StartType) -> std::io::Result<()> {
        Err(unsupported())
    }
}

/// Procrun (Tomcat's Windows service runner) keeps a service's settings in
/// `HKLM\SOFTWARE\Apache Software Foundation\Procrun 2.0\<service>\Parameters`,
/// keyed by service name. Only the Java 9 options are read and written here.
pub trait ProcrunParams {
    /// `Parameters\Java\Options9`: `None` when the value isn't there. An error
    /// when the service has no procrun `Parameters\Java` key at all.
    fn options9(&self, service: &str) -> Result<Option<Vec<String>>>;
    /// Sets `Options9` (`Some`) or deletes it (`None`).
    fn set_options9(&self, service: &str, value: Option<&[String]>) -> Result<()>;
}

/// The real registry.
pub struct WindowsProcrun;

impl ProcrunParams for WindowsProcrun {
    fn options9(&self, service: &str) -> Result<Option<Vec<String>>> {
        reg::read_options9(service).map_err(|e| registry_error(service, &e))
    }

    fn set_options9(&self, service: &str, value: Option<&[String]>) -> Result<()> {
        reg::write_options9(service, value).map_err(|e| registry_error(service, &e))
    }
}

fn registry_error(service: &str, e: &std::io::Error) -> MigrateError {
    MigrateError::GateBlocked(format!(
        "couldn't read or change the {service} service's Java settings in the registry ({e}); \
         this needs administrator rights, and the service must have been installed with Tomcat's \
         own service program"
    ))
}

const PROCRUN_JAVA_KEY: &str = r"SOFTWARE\Apache Software Foundation\Procrun 2.0";

#[cfg(windows)]
mod reg {
    use super::PROCRUN_JAVA_KEY;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
        REG_MULTI_SZ, REG_SZ,
    };

    const NOT_FOUND: i32 = 2; // ERROR_FILE_NOT_FOUND

    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: opened by RegOpenKeyExW below, closed exactly once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// Opens the service's `Parameters\Java` key in the 64-bit view, else the
    /// 32-bit one (a 32-bit procrun exe writes there), with `access`.
    fn open(service: &str, access: u32) -> std::io::Result<Key> {
        let path = wide(&format!("{PROCRUN_JAVA_KEY}\\{service}\\Parameters\\Java"));
        let mut last = std::io::Error::from_raw_os_error(NOT_FOUND);
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let mut handle: HKEY = std::ptr::null_mut();
            // SAFETY: `path` is NUL-terminated; `handle` is a valid out pointer.
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE,
                    path.as_ptr(),
                    0,
                    access | view,
                    &mut handle,
                )
            };
            if status == 0 {
                return Ok(Key(handle));
            }
            last = std::io::Error::from_raw_os_error(status as i32);
        }
        Err(last)
    }

    pub fn read_options9(service: &str) -> std::io::Result<Option<Vec<String>>> {
        let key = open(service, KEY_READ)?;
        let name = wide("Options9");
        let mut kind = 0u32;
        let mut len = 0u32;
        // SAFETY: a null data pointer asks only for the type and size.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                std::ptr::null(),
                &mut kind,
                std::ptr::null_mut(),
                &mut len,
            )
        };
        if status == NOT_FOUND as u32 {
            return Ok(None);
        }
        if status != 0 {
            return Err(std::io::Error::from_raw_os_error(status as i32));
        }
        let mut data = vec![0u8; len as usize + 2];
        let mut size = data.len() as u32;
        // SAFETY: `data` holds `size` bytes.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                std::ptr::null(),
                &mut kind,
                data.as_mut_ptr(),
                &mut size,
            )
        };
        if status != 0 {
            return Err(std::io::Error::from_raw_os_error(status as i32));
        }
        let units: Vec<u16> = data[..size as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        if kind != REG_MULTI_SZ && kind != REG_SZ {
            return Err(std::io::Error::other("Options9 isn't a text value"));
        }
        Ok(Some(
            units
                .split(|u| *u == 0)
                .filter(|s| !s.is_empty())
                .map(String::from_utf16_lossy)
                .collect(),
        ))
    }

    pub fn write_options9(service: &str, value: Option<&[String]>) -> std::io::Result<()> {
        let key = open(service, KEY_READ | KEY_SET_VALUE)?;
        let name = wide("Options9");
        match value {
            None => {
                // SAFETY: `name` is NUL-terminated.
                let status = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
                if status != 0 && status != NOT_FOUND as u32 {
                    return Err(std::io::Error::from_raw_os_error(status as i32));
                }
                Ok(())
            }
            Some(items) => {
                let mut units: Vec<u16> = Vec::new();
                for item in items {
                    units.extend(item.encode_utf16());
                    units.push(0);
                }
                units.push(0);
                let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
                // SAFETY: `bytes` holds a REG_MULTI_SZ (double-NUL ended).
                let status = unsafe {
                    RegSetValueExW(
                        key.0,
                        name.as_ptr(),
                        0,
                        REG_MULTI_SZ,
                        bytes.as_ptr(),
                        bytes.len() as u32,
                    )
                };
                if status != 0 {
                    return Err(std::io::Error::from_raw_os_error(status as i32));
                }
                Ok(())
            }
        }
    }
}

#[cfg(not(windows))]
mod reg {
    fn unsupported() -> std::io::Error {
        std::io::Error::other("the Windows registry is only available on Windows")
    }
    pub fn read_options9(_: &str) -> std::io::Result<Option<Vec<String>>> {
        Err(unsupported())
    }
    pub fn write_options9(_: &str, _: Option<&[String]>) -> std::io::Result<()> {
        Err(unsupported())
    }
}

/// A fake service manager for tests: state in memory, every call recorded.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    pub type FakeExtra = (String, Option<String>, String);

    #[derive(Default)]
    pub struct FakeServices {
        pub services: RefCell<BTreeMap<String, ServiceState>>,
        pub calls: RefCell<Vec<String>>,
        /// `set_start_type` fails while this is set.
        pub fail_set_start: Cell<bool>,
        /// `set_image_and_display` fails while this is set.
        pub fail_set_image: Cell<bool>,
        /// `start` fails while this is set.
        pub fail_start: Cell<bool>,
        /// `stop` fails while this is set.
        pub fail_stop: Cell<bool>,
        /// (display name, description, account) per service.
        pub extra: RefCell<BTreeMap<String, FakeExtra>>,
    }

    impl FakeServices {
        pub fn with(name: &str, start: StartType, running: bool, image: &str) -> Self {
            let fake = Self::default();
            fake.add(name, start, running, image);
            fake
        }

        pub fn add(&self, name: &str, start: StartType, running: bool, image: &str) {
            self.services.borrow_mut().insert(
                name.into(),
                ServiceState {
                    start_type: start,
                    running,
                    image_path: image.into(),
                },
            );
        }

        /// Sets the display name and account a service reports.
        pub fn describe(&self, name: &str, display: &str, account: &str) {
            self.extra.borrow_mut().insert(
                name.into(),
                (
                    display.into(),
                    Some("Apache Tomcat Server".into()),
                    account.into(),
                ),
            );
        }

        pub fn state(&self, name: &str) -> ServiceState {
            self.services.borrow()[name].clone()
        }

        pub fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }
    }

    impl ServiceManager for FakeServices {
        fn query(&self, name: &str) -> Result<ServiceState> {
            self.calls.borrow_mut().push(format!("query {name}"));
            self.services
                .borrow()
                .get(name)
                .cloned()
                .ok_or_else(|| MigrateError::GateBlocked(format!("no service {name}")))
        }

        fn config(&self, name: &str) -> Result<ServiceConfig> {
            self.calls.borrow_mut().push(format!("config {name}"));
            let image_path = self
                .services
                .borrow()
                .get(name)
                .ok_or_else(|| MigrateError::GateBlocked(format!("no service {name}")))?
                .image_path
                .clone();
            let (display_name, description, account) =
                self.extra.borrow().get(name).cloned().unwrap_or((
                    name.to_owned(),
                    Some("Apache Tomcat Server".into()),
                    "LocalSystem".into(),
                ));
            Ok(ServiceConfig {
                image_path,
                display_name,
                description,
                account,
            })
        }

        fn set_image_and_display(&self, name: &str, image: &str, display: &str) -> Result<()> {
            self.calls
                .borrow_mut()
                .push(format!("set_image {name} {image} | {display}"));
            if self.fail_set_image.get() {
                return Err(MigrateError::GateBlocked("access denied".into()));
            }
            self.services
                .borrow_mut()
                .get_mut(name)
                .ok_or_else(|| MigrateError::GateBlocked(format!("no service {name}")))?
                .image_path = image.to_owned();
            let mut extra = self.extra.borrow_mut();
            let entry = extra.entry(name.to_owned()).or_insert((
                name.to_owned(),
                Some("Apache Tomcat Server".into()),
                "LocalSystem".into(),
            ));
            entry.0 = display.to_owned();
            Ok(())
        }

        fn set_start_type(&self, name: &str, start: StartType) -> Result<()> {
            self.calls
                .borrow_mut()
                .push(format!("set_start_type {name} {start:?}"));
            if self.fail_set_start.get() {
                return Err(MigrateError::GateBlocked("access denied".into()));
            }
            self.services
                .borrow_mut()
                .get_mut(name)
                .ok_or_else(|| MigrateError::GateBlocked(format!("no service {name}")))?
                .start_type = start;
            Ok(())
        }

        fn start(&self, name: &str) -> Result<()> {
            self.calls.borrow_mut().push(format!("start {name}"));
            if self.fail_start.get() {
                return Err(MigrateError::GateBlocked("the service didn't start".into()));
            }
            let mut services = self.services.borrow_mut();
            let s = services
                .get_mut(name)
                .ok_or_else(|| MigrateError::GateBlocked(format!("no service {name}")))?;
            if s.start_type == StartType::Disabled {
                return Err(MigrateError::GateBlocked("service is disabled".into()));
            }
            s.running = true;
            Ok(())
        }

        fn stop(&self, name: &str) -> Result<()> {
            self.calls.borrow_mut().push(format!("stop {name}"));
            if self.fail_stop.get() {
                return Err(MigrateError::GateBlocked("the service didn't stop".into()));
            }
            self.services
                .borrow_mut()
                .get_mut(name)
                .ok_or_else(|| MigrateError::GateBlocked(format!("no service {name}")))?
                .running = false;
            Ok(())
        }
    }
}

/// A fake procrun registry for tests.
#[cfg(test)]
pub mod fake_procrun {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    #[derive(Default)]
    pub struct FakeProcrun {
        /// `None` value: the service has the key but no `Options9`.
        pub options9: RefCell<BTreeMap<String, Option<Vec<String>>>>,
        pub calls: RefCell<Vec<String>>,
        pub fail_set: Cell<bool>,
    }

    impl ProcrunParams for FakeProcrun {
        fn options9(&self, service: &str) -> Result<Option<Vec<String>>> {
            self.calls.borrow_mut().push(format!("options9 {service}"));
            self.options9
                .borrow()
                .get(service)
                .cloned()
                .ok_or_else(|| MigrateError::GateBlocked(format!("no procrun key for {service}")))
        }

        fn set_options9(&self, service: &str, value: Option<&[String]>) -> Result<()> {
            self.calls
                .borrow_mut()
                .push(format!("set_options9 {service} {value:?}"));
            if self.fail_set.get() {
                return Err(MigrateError::GateBlocked("registry access denied".into()));
            }
            self.options9
                .borrow_mut()
                .insert(service.to_owned(), value.map(<[String]>::to_vec));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeServices;
    use super::*;

    #[test]
    fn fake_records_calls_and_state() {
        let fake = FakeServices::with("Svc", StartType::Automatic, true, r"D:\x\a.exe");
        fake.stop("Svc").unwrap();
        fake.set_start_type("Svc", StartType::Disabled).unwrap();
        assert!(fake.start("Svc").is_err(), "a disabled service can't start");
        let state = fake.query("Svc").unwrap();
        assert_eq!(state.start_type, StartType::Disabled);
        assert!(!state.running);
        assert_eq!(
            fake.calls(),
            [
                "stop Svc",
                "set_start_type Svc Disabled",
                "start Svc",
                "query Svc"
            ]
        );
    }

    #[test]
    fn start_type_serializes_as_snake_case() {
        assert_eq!(
            serde_json::to_string(&StartType::AutomaticDelayed).unwrap(),
            "\"automatic_delayed\""
        );
    }
}
