//! Disposable Apache checks. The public release-only check is credential-free;
//! combined validation additionally tests the preserved configuration/login.
//! These checks never mutate the prepared tree or grant switch readiness alone.
use super::{artifact, prepare};
use crate::{error::Result, file_inventory::FileInventory, MigrateError};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    time::{Duration, Instant},
};

pub struct WebCheckOptions<'a> {
    pub xampp_root: Option<&'a Path>,
    pub work_root: &'a Path,
    pub version: &'a str,
    pub port: u16,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct WebCheckReport {
    pub target_version: String,
    pub php_version: String,
    pub login_page_checked: bool,
    pub stylesheet_checked: bool,
    pub javascript_checked: bool,
    pub storage_checked: bool,
    pub login_checked: bool,
    pub login_skipped: bool,
    pub database_version: Option<String>,
    pub prepared_configuration_checked: bool,
    pub ready_to_switch: bool,
    pub detail: String,
}

fn blocked(message: &str) -> MigrateError {
    MigrateError::GateBlocked(message.into())
}

pub fn check(options: WebCheckOptions<'_>) -> Result<WebCheckReport> {
    run(options, false, None)
}

pub(crate) fn check_prepared(
    options: WebCheckOptions<'_>,
    password: Option<&str>,
) -> Result<WebCheckReport> {
    run(options, true, password)
}

fn run(
    options: WebCheckOptions<'_>,
    prepared: bool,
    password: Option<&str>,
) -> Result<WebCheckReport> {
    if let Some(secret) = password {
        crate::diagnostics::register_secrets(&[secret.to_owned()]);
    }
    artifact::archive_name(options.version)?;
    let root = crate::php_update::inventory::resolve_xampp_root(options.xampp_root)?;
    crate::safety_io::separate(&root, options.work_root)?;
    let _root = crate::safety_io::operation_lock(&root)?;
    let _work = crate::work_root_guard::assert_independent_work_root_access(
        options.work_root,
        "check phpMyAdmin release pages",
    )?;
    crate::component_swap::ensure_no_other_update(
        options.work_root,
        crate::component_swap::Component::PhpMyAdmin,
    )?;
    // A previous pass must not survive a failed/cancelled attempt.
    let report_path = artifact::work_path(options.work_root, "reports/phpmyadmin-web-check.json")?;
    if report_path.exists() {
        std::fs::remove_file(&report_path)?;
    }
    validate_port(&root, options.port)?;
    let (marker, _) = prepare::verified_preparation(&root, options.work_root, options.version)?;
    crate::jobs::report_progress("Verifying the cached release before the isolated page check");
    let raw = artifact::download_with_mode(options.work_root, options.version, true)?;
    let test_dir = artifact::work_path(
        options.work_root,
        &format!("phpmyadmin-web-check/.test-{:016x}", rand::random::<u64>()),
    )?;
    std::fs::create_dir_all(test_dir.parent().unwrap())?;
    std::fs::create_dir(&test_dir)?;
    let mut scratch = Scratch(test_dir, true);
    for sub in ["htdocs", "logs", "tmp"] {
        std::fs::create_dir(scratch.0.join(sub))?;
    }
    // Only verified upstream code is executed: carried-over PHP headers,
    // themes and the original configuration cannot run in this test server.
    crate::component_swap::copy_verified(
        if prepared {
            &marker.prepared_dir
        } else {
            &raw.extracted_dir
        },
        &scratch.0.join("htdocs/phpmyadmin"),
        &if prepared {
            marker.prepared_files.clone()
        } else {
            FileInventory::capture(&raw.extracted_dir)?
        },
    )?;
    let php = root.join("php");
    let production_ini = std::fs::read_to_string(php.join("php.ini"))?;
    let extensions = crate::php_update::prepare::enabled_extensions(&production_ini);
    std::fs::write(
        scratch.0.join("php.ini"),
        isolated_ini(&php, &scratch.0, &extensions),
    )?;
    std::fs::write(
        scratch.0.join("htdocs/phpmyadmin/config.inc.php"),
        if prepared {
            runtime_config(
                &std::fs::read_to_string(marker.prepared_dir.join("config.inc.php"))?,
                &scratch.0,
            )?
        } else {
            isolated_config()
        },
    )?;
    let extension_files: Vec<_> = extensions
        .iter()
        .map(|e| crate::php_update::prepare::extension_file_name(e))
        .collect();
    let preload: Vec<_> =
        crate::php_update::prepare::shared_dlls(&root.join("apache/bin"), &php, &extension_files)
            .into_iter()
            .filter(|d| d.preload)
            .map(|d| d.name)
            .collect();
    let conf = scratch.0.join("httpd-test.conf");
    std::fs::write(
        &conf,
        crate::php_update::prepare::test_httpd_conf(
            &root.join("apache"),
            &php,
            &scratch.0,
            options.port,
            &preload,
        ),
    )?;
    let nonce = format!("{:032x}", rand::random::<u128>());
    let probe_name = format!("probe-{nonce}.php");
    std::fs::write(scratch.0.join("htdocs").join(&probe_name), format!("<?php header('Content-Type: application/json'); echo json_encode(['nonce'=>'{nonce}','version'=>PHP_VERSION,'sapi'=>PHP_SAPI]);"))?;
    crate::jobs::check_cancelled()?;
    crate::jobs::report_progress("Loading phpMyAdmin's login page on an isolated loopback Apache");
    let httpd = root.join("apache/bin/httpd.exe");
    let base_path = std::env::var_os("PATH").unwrap_or_default();
    let (path, _) = crate::php_update::prepare::test_path_env(&base_path, &php, &php);
    let mut child = ChildGuard(
        crate::platform::command(&httpd)
            .args(["-X", "-d"])
            .arg(&scratch.0)
            .arg("-f")
            .arg(&conf)
            .env("PATH", path)
            .env("PHPRC", &scratch.0)
            .env("PHP_INI_SCAN_DIR", "")
            .env_remove("MYSQL_PWD")
            .env_remove("XAMPP_TOOLBOX_DB_PASSWORD")
            .current_dir(&scratch.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let result = (|| {
        wait_for_listener(&mut child.0, options.port, Duration::from_secs(30))?;
        let owned = crate::owned_process::OwnedProcess::capture(child.0.id(), &httpd, &conf)?;
        if !owned.owns_port(options.port) {
            let holder = crate::ports::port_holder(options.port)
                .unwrap_or_else(|| "an unknown listener".into());
            return Err(blocked(&format!(
                "{}; the listener is not owned by the temporary Apache",
                crate::ports::port_in_use_message(options.port, &holder)
            )));
        }
        let base = reqwest::Url::parse(&format!("http://127.0.0.1:{}/", options.port)).unwrap();
        let report = if prepared {
            let client = crate::local_http::client_builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(10))
                .build()
                .map_err(|_| blocked("could not construct the isolated client"))?;
            verify_probe(&client, &base, &probe_name, &nonce, &marker.website_php)?;
            let config = super::config::Config::parse(&std::fs::read_to_string(
                marker.prepared_dir.join("config.inc.php"),
            )?)
            .map_err(|e| blocked(&e.to_string()))?;
            let login = super::login::probe(
                &base,
                password,
                config.text(true, "auth_type").unwrap_or("cookie") == "config",
                Some(options.version),
            )?;
            WebCheckReport { target_version: options.version.into(), php_version: marker.website_php.clone(), login_page_checked: true,
                stylesheet_checked: true, javascript_checked: true, storage_checked: false, login_checked: login.login_checked,
                login_skipped: login.login_skipped, prepared_configuration_checked: true, ready_to_switch: false,
                database_version: login.database_version,
                detail: if login.login_skipped { "Prepared configuration/page/assets passed. Cookie login was explicitly skipped because no password was supplied." } else { "Prepared configuration, page/assets and authenticated login passed with storage writes disabled in the disposable copy." }.into() }
        } else {
            check_pages(
                &base,
                &probe_name,
                &nonce,
                &marker.website_php,
                options.version,
            )?
        };
        check_logs(&scratch.0)?;
        marker.verify_files_and_source()?;
        Ok(report)
    })();
    // Stop and reap before the disposable web root can be removed.
    if child.stop().is_err() {
        scratch.1 = false;
        return Err(blocked(
            "could not stop the temporary Apache; its work folder was retained",
        ));
    }
    let report = result.map_err(|error| {
        crate::failure_logs::append_paths_error(
            error,
            &[
                scratch.0.join("logs/php_error_log"),
                scratch.0.join("logs/error.log"),
            ],
        )
    })?;
    crate::jobs::check_cancelled()?;
    crate::safety_io::atomic_write(&report_path, &serde_json::to_vec_pretty(&report)?)?;
    Ok(report)
}

fn validate_port(root: &Path, port: u16) -> Result<()> {
    if port < 1024
        || crate::production_endpoints::parse_apache_listen_endpoints(root)
            .iter()
            .any(|e| e.port == port)
        || crate::production_endpoints::parse_mariadb_endpoint(root).port == port
    {
        return Err(blocked("choose an unprivileged test port separate from the installation's Apache and MariaDB ports"));
    }
    if let Some(holder) = crate::ports::port_holder(port) {
        return Err(blocked(&crate::ports::port_in_use_message(port, &holder)));
    }
    Ok(())
}

struct Scratch(PathBuf, bool);
impl Drop for Scratch {
    fn drop(&mut self) {
        if self.1 {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
struct ChildGuard(Child);
impl ChildGuard {
    fn stop(&mut self) -> Result<()> {
        if self.0.try_wait()?.is_none() {
            if let Err(error) = self.0.kill() {
                if self.0.try_wait()?.is_none() {
                    return Err(error.into());
                }
            }
        }
        self.0.wait()?;
        Ok(())
    }
}
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn wait_for_listener(child: &mut Child, port: u16, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        crate::jobs::check_cancelled()?;
        if child.try_wait()?.is_some() {
            return Err(blocked(
                "the isolated Apache exited before serving phpMyAdmin",
            ));
        }
        if !crate::ports::is_port_free(port) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(blocked(
                "the isolated Apache did not start within 30 seconds",
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn isolated_config() -> String {
    // No control connection, database password, custom includes or production
    // endpoint. Cookie login form rendering does not need a database server.
    format!("<?php\n$cfg['blowfish_secret'] = '{}';\n$cfg['Servers'][1]['auth_type'] = 'cookie';\n$cfg['Servers'][1]['host'] = '127.0.0.1';\n$cfg['Servers'][1]['port'] = '1';\n$cfg['Servers'][1]['connect_type'] = 'tcp';\n$cfg['Servers'][1]['AllowNoPassword'] = false;\n$cfg['AllowArbitraryServer'] = false;\n$cfg['Lang'] = 'en';\n$cfg['TempDir'] = 'tmp';\n$cfg['VersionCheck'] = false;\n", hex::encode(rand::random::<[u8; 16]>()))
}

fn runtime_config(source: &str, test: &Path) -> Result<String> {
    use super::config::{Config, Literal};
    let config = Config::parse(source).map_err(|e| blocked(&e.to_string()))?;
    if config
        .text(false, "CaptchaLoginPublicKey")
        .is_some_and(|s| !s.is_empty())
    {
        return Err(blocked(
            "CAPTCHA-protected logins require manual qualification",
        ));
    }
    let dir = test.to_string_lossy().replace('\\', "/");
    super::config::rewrite(
        source,
        &[
            (true, "pmadb", Literal::Text(String::new())),
            (true, "controluser", Literal::Text(String::new())),
            (true, "controlpass", Literal::Text(String::new())),
            (
                false,
                "TempDir",
                Literal::Text(format!("{dir}/htdocs/phpmyadmin/tmp")),
            ),
            (
                false,
                "AuthLog",
                Literal::Text(format!("{dir}/logs/auth.log")),
            ),
            (false, "PmaAbsoluteUri", Literal::Text(String::new())),
            (false, "ZeroConf", Literal::Bool(false)),
            (false, "VersionCheck", Literal::Bool(false)),
            (false, "AllowArbitraryServer", Literal::Bool(false)),
            (false, "SendErrorReports", Literal::Text("never".into())),
            (false, "Lang", Literal::Text("en".into())),
        ],
    )
    .map_err(|e| blocked(&e.to_string()))
}

pub(crate) fn isolated_ini(php: &Path, test: &Path, enabled: &[String]) -> String {
    let fwd = |p: &Path| p.to_string_lossy().replace('\\', "/");
    let mut ini = format!("[PHP]\nextension_dir=\"{}/ext\"\nerror_reporting=E_ALL\ndisplay_errors=On\nlog_errors=On\nerror_log=\"{}/logs/php_error_log\"\nsession.save_path=\"{}/tmp\"\nupload_tmp_dir=\"{}/tmp\"\nsys_temp_dir=\"{}/tmp\"\ndate.timezone=UTC\n", fwd(php), fwd(test), fwd(test), fwd(test), fwd(test));
    for name in ["mysqli", "mbstring", "openssl", "curl", "gd", "bz2", "zip"] {
        if enabled.iter().any(|e| {
            e.eq_ignore_ascii_case(name) || e.eq_ignore_ascii_case(&format!("php_{name}.dll"))
        }) {
            ini.push_str(&format!("extension={name}\n"));
        }
    }
    ini
}

#[derive(Deserialize)]
struct Probe {
    nonce: String,
    version: String,
    sapi: String,
}

fn check_pages(
    base: &reqwest::Url,
    probe_name: &str,
    nonce: &str,
    expected_php: &str,
    version: &str,
) -> Result<WebCheckReport> {
    let client = crate::local_http::client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| blocked("could not construct the isolated HTTP client"))?;
    verify_probe(&client, base, probe_name, nonce, expected_php)?;
    let page_url = base.join("phpmyadmin/").unwrap();
    let body = get(&client, &page_url, "html")?;
    if !has_login_form(&body) {
        return Err(blocked("phpMyAdmin did not render its cookie login form"));
    }
    for (tag, attribute, extension, mime) in [
        ("link", "href", "css", "css"),
        ("script", "src", "js", "javascript"),
    ] {
        let url = asset_url(&body, &page_url, tag, attribute, extension)?;
        get(&client, &url, mime)?;
    }
    Ok(WebCheckReport {
        target_version: version.into(), php_version: expected_php.into(),
        login_page_checked: true, stylesheet_checked: true, javascript_checked: true,
        storage_checked: false, login_checked: false, login_skipped: true, prepared_configuration_checked: false, ready_to_switch: false,
        database_version: None,
        detail: "The verified release rendered its cookie login page, stylesheet and JavaScript under the installation's Apache/PHP using an isolated configuration. Run combined validation before switching.".into(),
    })
}

fn verify_probe(
    client: &reqwest::blocking::Client,
    base: &reqwest::Url,
    probe_name: &str,
    nonce: &str,
    expected_php: &str,
) -> Result<()> {
    let probe: Probe = serde_json::from_str(&get(client, &base.join(probe_name).unwrap(), "json")?)
        .map_err(|_| blocked("the isolated PHP probe did not return valid JSON"))?;
    if probe.nonce != nonce || probe.sapi != "apache2handler" || probe.version != expected_php {
        return Err(blocked(
            "the isolated PHP probe did not match the prepared website PHP version and Apache SAPI",
        ));
    }
    Ok(())
}

pub(crate) fn get(
    client: &reqwest::blocking::Client,
    url: &reqwest::Url,
    mime: &str,
) -> Result<String> {
    crate::jobs::check_cancelled()?;
    let response = client
        .get(url.clone())
        .send()
        .map_err(|_| blocked("an isolated phpMyAdmin HTTP request failed"))?;
    read_response(response, mime)
}

pub(crate) fn read_response(response: reqwest::blocking::Response, mime: &str) -> Result<String> {
    if !response.status().is_success() {
        return Err(blocked(
            "an isolated phpMyAdmin page or asset returned an HTTP error or redirect",
        ));
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim();
    let valid = match mime {
        "json" => content_type == "application/json",
        "html" => content_type == "text/html",
        "css" => content_type == "text/css",
        _ => matches!(
            content_type,
            "text/javascript" | "application/javascript" | "application/x-javascript"
        ),
    };
    if !valid {
        return Err(blocked(
            "an isolated phpMyAdmin response has the wrong content type",
        ));
    }
    let mut bytes = Vec::new();
    response
        .take(2 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| blocked("could not read an isolated phpMyAdmin response"))?;
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return Err(blocked(
            "an isolated phpMyAdmin response is empty or exceeds the size limit",
        ));
    }
    let body = String::from_utf8(bytes)
        .map_err(|_| blocked("an isolated phpMyAdmin response is not UTF-8"))?;
    if has_php_error(&body) {
        return Err(blocked(
            "PHP emitted errors in an isolated page or asset; no response contents were recorded",
        ));
    }
    Ok(body)
}

fn has_php_error(body: &str) -> bool {
    regex::Regex::new(
        r"(?i)(?:PHP\s+|<b>)(?:Fatal error|Parse error|Warning|Notice|Deprecated)(?:</b>)?\s*:",
    )
    .unwrap()
    .is_match(body)
}

fn check_logs(test_dir: &Path) -> Result<()> {
    for name in ["php_error_log", "error.log"] {
        let file = match std::fs::File::open(test_dir.join("logs").join(name)) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(blocked("could not inspect the isolated PHP/Apache logs")),
        };
        let mut bytes = Vec::new();
        file.take(8 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| blocked("could not inspect the isolated PHP/Apache logs"))?;
        let text = String::from_utf8_lossy(&bytes);
        if bytes.len() > 8 * 1024 * 1024
            || (name == "php_error_log" && !text.trim().is_empty())
            || has_php_error(&text)
        {
            return Err(blocked(
                "PHP emitted startup or page errors during the isolated check",
            ));
        }
    }
    Ok(())
}

pub(crate) fn tags<'a>(body: &'a str, tag: &str) -> Vec<&'a str> {
    let re = regex::Regex::new(&format!(r"(?is)<{tag}\b[^>]*>")).unwrap();
    re.find_iter(body).map(|m| m.as_str()).collect()
}
pub(crate) fn attribute(tag: &str, name: &str) -> Option<String> {
    let re = regex::Regex::new(&format!(r#"(?is)\s{name}\s*=\s*(?:"([^"]*)"|'([^']*)')"#)).unwrap();
    let caps = re.captures(tag)?;
    Some(
        caps.get(1)
            .or_else(|| caps.get(2))?
            .as_str()
            .replace("&amp;", "&"),
    )
}
pub(crate) fn has_login_form(body: &str) -> bool {
    tags(body, "form")
        .iter()
        .any(|t| attribute(t, "id").as_deref() == Some("login_form"))
        && ["pma_username", "pma_password"].iter().all(|name| {
            tags(body, "input")
                .iter()
                .any(|t| attribute(t, "name").as_deref() == Some(name))
        })
}
pub(crate) fn asset_url(
    body: &str,
    page: &reqwest::Url,
    tag: &str,
    attr: &str,
    extension: &str,
) -> Result<reqwest::Url> {
    for t in tags(body, tag) {
        if tag == "link" && attribute(t, "rel").as_deref() != Some("stylesheet") {
            continue;
        }
        if let Some(value) = attribute(t, attr) {
            let url = page
                .join(&value)
                .map_err(|_| blocked("phpMyAdmin emitted an invalid asset URL"))?;
            if url.origin() != page.origin()
                || !url.username().is_empty()
                || url.password().is_some()
                || !url.path().starts_with("/phpmyadmin/")
                || url.path().contains('%')
            {
                return Err(blocked(
                    "phpMyAdmin emitted an asset outside the isolated release",
                ));
            }
            if url.path().ends_with(&format!(".{extension}")) {
                return Ok(url);
            }
        }
    }
    Err(blocked(
        "phpMyAdmin did not reference the expected stylesheet or JavaScript",
    ))
}

#[cfg(test)]
#[path = "web_check_tests.rs"]
mod tests;
