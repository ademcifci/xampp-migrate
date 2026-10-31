use super::*;
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
};
const FORM: &str = "<form id='login_form' method='post' action='index.php?route=/'><input name='pma_username'><input name='pma_password'><input type='hidden' name='token' value='tok&amp;en'><input type='hidden' name='set_session' value='session'></form><link rel='stylesheet' href='style.css'><script src='app.js'></script><span>5.2.3</span>";
const MAIN: &str = "<div id='maincontainer'>Server version: 10.4.32-MariaDB<a href='index.php?db=mysql&amp;x=1'>mysql</a><span class='version'>5.2.3</span></div><link rel='stylesheet' href='style.css'><script src='app.js'></script>";
struct Server {
    base: Url,
    stop: Arc<AtomicBool>,
    posted: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Server {
    fn new(mode: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let posted = Arc::new(AtomicBool::new(false));
        let submitted = posted.clone();
        let worker = std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                let (mut stream, _) = match listener.accept() {
                    Ok(s) => s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut buf = [0; 2048];
                let mut length = None;
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&buf[..n]);
                    if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&bytes[..end]);
                        let body_len = headers
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|s| s.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        length = Some(end + 4 + body_len);
                    }
                    if length.is_some_and(|n| bytes.len() >= n) || bytes.len() > 32768 {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&bytes);
                let first = request.lines().next().unwrap_or("");
                let mut status = 200;
                let mut extra = "";
                let mime;
                let body;
                if first.contains("style.css") {
                    mime = "text/css";
                    body = "body{}".into();
                } else if first.contains("app.js") {
                    mime = "application/javascript";
                    body = "window.ok=true;".into();
                } else if first.starts_with("POST ") {
                    let valid = request
                        .to_ascii_lowercase()
                        .contains("cookie: fixture=session")
                        && request.contains("token=tok%26en")
                        && request.contains("set_session=session")
                        && request.contains("pma_password=fixture+pass")
                        && request.contains("pma_username=root");
                    submitted.store(valid, Ordering::SeqCst);
                    mime = "text/html";
                    if mode == "redirect" {
                        status = 303;
                        extra = "Location: https://example.invalid/steal\r\n";
                        body = "redirect".into();
                    } else if valid && mode != "bad_login" {
                        status = 303;
                        extra = "Location: index.php?route=/&server=1\r\n";
                        body = "redirect".into();
                    } else {
                        body = FORM.into();
                    }
                } else if first.contains("index.php") && first.contains("server=1") {
                    mime = "text/html";
                    body = MAIN.into();
                } else {
                    mime = "text/html";
                    extra = "Set-Cookie: fixture=session; Path=/phpmyadmin/; HttpOnly\r\n";
                    body = match mode {
                        "config" => MAIN.into(),
                        "external_form" => FORM.replace(
                            "action='index.php?route=/'",
                            "action='https://example.invalid/steal'",
                        ),
                        _ => FORM.into(),
                    };
                }
                let body: String = body;
                let _ = write!(stream, "HTTP/1.1 {status} fixture\r\nContent-Type: {mime}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = stream.shutdown(std::net::Shutdown::Write);
                let _ = stream.read(&mut buf);
            }
        });
        Self {
            base,
            stop,
            posted,
            worker: Some(worker),
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.worker.take().unwrap().join().unwrap();
    }
}
#[test]
fn actual_cookie_token_post_and_redirect_exchange_is_required_for_login_success() {
    let server = Server::new("success");
    let result = probe(&server.base, Some("fixture pass"), false, Some("5.2.3")).unwrap();
    assert!(result.login_checked && !result.login_skipped && server.posted.load(Ordering::SeqCst));
}
#[test]
fn no_password_is_explicitly_skipped_and_config_auth_requires_the_main_page() {
    let server = Server::new("success");
    let result = probe(&server.base, None, false, Some("5.2.3")).unwrap();
    assert!(!result.login_checked && result.login_skipped && !server.posted.load(Ordering::SeqCst));
    let server = Server::new("config");
    assert!(
        probe(&server.base, None, true, Some("5.2.3"))
            .unwrap()
            .login_checked
    );
}
#[test]
fn login_form_200_external_form_external_redirect_and_wrong_version_never_pass() {
    for mode in ["bad_login", "external_form", "redirect"] {
        let server = Server::new(mode);
        let error = probe(&server.base, Some("fixture pass"), false, Some("5.2.3"))
            .err()
            .unwrap()
            .to_string();
        assert!(!error.contains("fixture pass") && !error.contains("tok&en"));
    }
    let server = Server::new("config");
    assert!(probe(&server.base, None, true, Some("5.2.4")).is_err());
    let page = Url::parse("http://127.0.0.1:8189/phpmyadmin/").unwrap();
    assert!(login_form(&FORM.replace("name='token'", "name='other'"), &page).is_err());
    assert!(main_page(&MAIN.replace("db=mysql", "db=other"), true, None).is_err());
    let localized = MAIN
        .replace("Server version:", "Version du serveur:")
        .replace(
            "</div>",
            "<li id='li_mysql_client_version'>mysqlnd</li></div>",
        );
    assert!(main_page(&localized, true, Some("5.2.3")).is_ok());
}
