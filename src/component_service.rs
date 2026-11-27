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

pub trait ServiceManager {
    fn query(&self, name: &str) -> Result<ServiceState>;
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
    use super::StartType;
    use windows_sys::Win32::System::Services::{
        ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, OpenSCManagerW,
        OpenServiceW, QueryServiceConfig2W, QueryServiceConfigW, QUERY_SERVICE_CONFIGW,
        SC_MANAGER_CONNECT, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG,
        SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_DELAYED_AUTO_START_INFO,
        SERVICE_DEMAND_START, SERVICE_DISABLED, SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG,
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
    use super::StartType;
    fn unsupported() -> std::io::Error {
        std::io::Error::other("Windows services are only available on Windows")
    }
    pub fn read_config(_: &str) -> std::io::Result<(StartType, String)> {
        Err(unsupported())
    }
    pub fn write_start_type(_: &str, _: StartType) -> std::io::Result<()> {
        Err(unsupported())
    }
}

/// A fake service manager for tests: state in memory, every call recorded.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    #[derive(Default)]
    pub struct FakeServices {
        pub services: RefCell<BTreeMap<String, ServiceState>>,
        pub calls: RefCell<Vec<String>>,
        /// `set_start_type` fails while this is set.
        pub fail_set_start: Cell<bool>,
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
            self.services
                .borrow_mut()
                .get_mut(name)
                .ok_or_else(|| MigrateError::GateBlocked(format!("no service {name}")))?
                .running = false;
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
