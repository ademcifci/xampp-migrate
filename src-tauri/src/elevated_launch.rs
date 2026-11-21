use std::path::Path;

/// Starts `exe` through the UAC "runas" verb. Err if the user declines the
/// prompt or the launch fails; the caller exits only on Ok.
#[cfg(windows)]
pub fn launch_elevated(exe: &Path, work_root: &Path) -> Result<(), String> {
    launch_elevated_with_parameters(
        exe,
        &format!(
            "--elevated-relaunch --work-root {}",
            quote_argument(&work_root.to_string_lossy())
        ),
    )
}

#[cfg(windows)]
pub fn launch_elevated_with_parameters(exe: &Path, parameters: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |s: &std::ffi::OsStr| {
        s.encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    };
    let verb = wide(std::ffi::OsStr::new("runas"));
    let file = wide(exe.as_os_str());
    let params = wide(std::ffi::OsStr::new(parameters));
    // SAFETY: all strings are NUL-terminated UTF-16 buffers that outlive
    // the call; null hwnd/parameters/directory are documented as allowed.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW returns a value > 32 on success; anything else is an
    // error code (e.g. the user declined the UAC prompt).
    if result as isize > 32 {
        Ok(())
    } else {
        Err(format!(
            "could not restart as administrator (the prompt may have been declined; code {})",
            result as isize
        ))
    }
}

#[cfg(not(windows))]
pub fn launch_elevated(_exe: &Path, _work_root: &Path) -> Result<(), String> {
    Err("restarting as administrator is only supported on Windows".into())
}

fn quote_argument(value: &str) -> String {
    let mut quoted = String::from("\"");
    let mut slashes = 0;
    for c in value.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        quoted.extend(std::iter::repeat_n(
            '\\',
            if c == '"' { slashes * 2 + 1 } else { slashes },
        ));
        quoted.push(c);
        slashes = 0;
    }
    quoted.extend(std::iter::repeat_n('\\', slashes * 2));
    quoted.push('"');
    quoted
}

pub fn work_root_argument(args: impl IntoIterator<Item = String>) -> Option<String> {
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--work-root" {
            return args.next().filter(|s| !s.is_empty());
        }
    }
    None
}

/// Env vars the Settings screen's "apply on restart" control is allowed to
/// set this way. Deliberately excludes `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES`
/// / `_READS`: those are meant to be an out-of-band confirmation outside the
/// app (see `cutover_wizard::safety::production_writes_allowed`), and
/// `XAMPP_TOOLBOX_DB_PASSWORD`, which never goes on a command line (see
/// `relaunch_with_db_password` below).
pub const RELAUNCH_SETTABLE_ENV_VARS: &[&str] = &[
    "XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS",
    "XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH",
    "XAMPP_TOOLBOX_HTDOCS_RECONCILE_MAX_FILES",
];

/// Repeated `--set-env KEY=VALUE` pairs from argv, filtered to
/// [`RELAUNCH_SETTABLE_ENV_VARS`] — never an arbitrary key, whatever argv
/// contains.
pub fn set_env_arguments(args: impl IntoIterator<Item = String>) -> Vec<(String, String)> {
    let mut args = args.into_iter();
    let mut pairs = Vec::new();
    while let Some(arg) = args.next() {
        if arg != "--set-env" {
            continue;
        }
        let Some(pair) = args.next() else { break };
        if let Some((key, value)) = pair.split_once('=') {
            if RELAUNCH_SETTABLE_ENV_VARS.contains(&key) {
                pairs.push((key.to_string(), value.to_string()));
            }
        }
    }
    pairs
}

/// Relaunches `exe` with `work_root` and `pairs` applied as environment
/// overrides (filtered to [`RELAUNCH_SETTABLE_ENV_VARS`] again here, so a
/// caller can't widen the allow-list by constructing the list itself).
/// `elevated` picks the UAC "runas" path (env values travel as `--set-env`
/// command-line arguments, since `ShellExecuteW` has no environment-block
/// parameter) or a plain child process (which gets a real environment
/// block, but these values aren't secret so the command line is fine too).
pub fn relaunch_with_env(
    exe: &Path,
    work_root: &Path,
    pairs: &[(String, String)],
    elevated: bool,
) -> Result<(), String> {
    let pairs: Vec<&(String, String)> = pairs
        .iter()
        .filter(|(k, _)| RELAUNCH_SETTABLE_ENV_VARS.contains(&k.as_str()))
        .collect();
    if elevated {
        let mut parameters = format!(
            "--elevated-relaunch --work-root {}",
            quote_argument(&work_root.to_string_lossy())
        );
        for (key, value) in &pairs {
            parameters.push_str(&format!(
                " --set-env {}",
                quote_argument(&format!("{key}={value}"))
            ));
        }
        launch_elevated_with_parameters(exe, &parameters)
    } else {
        let mut command = std::process::Command::new(exe);
        command.arg("--work-root").arg(work_root);
        for (key, value) in &pairs {
            command.arg("--set-env").arg(format!("{key}={value}"));
        }
        command.spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

/// Relaunches `exe` (never elevated) with `XAMPP_TOOLBOX_DB_PASSWORD` set in
/// the child's environment block. Never passed as a command-line argument
/// (unlike [`relaunch_with_env`]) — Windows process command lines are
/// readable by other local processes/Task Manager, and a password must
/// never land there.
pub fn relaunch_with_db_password(
    exe: &Path,
    work_root: &Path,
    password: &str,
) -> Result<(), String> {
    std::process::Command::new(exe)
        .arg("--work-root")
        .arg(work_root)
        .env("XAMPP_TOOLBOX_DB_PASSWORD", password)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relaunch_keeps_the_work_folder_across_windows_argument_parsing() {
        assert_eq!(
            quote_argument(r"D:\Work folder\"),
            "\"D:\\Work folder\\\\\""
        );
        assert_eq!(
            quote_argument("D:\\Développement\\work"),
            "\"D:\\Développement\\work\""
        );
        assert_eq!(
            work_root_argument(
                [
                    "app",
                    "--elevated-relaunch",
                    "--work-root",
                    r"D:\Work folder\"
                ]
                .map(String::from)
            ),
            Some(r"D:\Work folder\".into())
        );
    }

    #[test]
    fn set_env_arguments_keeps_only_allow_listed_keys() {
        let pairs = set_env_arguments(
            [
                "app",
                "--set-env",
                "XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS=1",
                "--set-env",
                "XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1",
                "--set-env",
                "XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH=20",
                "--set-env",
                "NOT_EVEN_PREFIXED=1",
            ]
            .map(String::from),
        );
        assert_eq!(
            pairs,
            vec![
                (
                    "XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS".to_string(),
                    "1".to_string()
                ),
                (
                    "XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH".to_string(),
                    "20".to_string()
                ),
            ]
        );
    }
}
