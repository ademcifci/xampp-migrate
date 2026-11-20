//! HTTP clients for requests to this computer's own servers: production
//! Apache, the test copies, local domains and local HTTPS.
//!
//! `reqwest` sends every request through a proxy named in `HTTP_PROXY`,
//! `HTTPS_PROXY` or `ALL_PROXY`, `localhost` and `127.0.0.1` included, unless
//! `NO_PROXY` lists them. A proxy would then answer for this computer's
//! sites: a health check would test the proxy, not Apache, and a `resolve()`
//! pin to 127.0.0.1 would be ignored (the proxy resolves the name). So every
//! client that talks to this computer is built here, with proxies off.
//!
//! Downloads (XAMPP, PHP, MariaDB, phpMyAdmin, the update check) keep the
//! proxy: they build their own clients.

/// A client builder that never uses a proxy. Use it for every request to a
/// server on this computer.
pub fn client_builder() -> reqwest::blocking::ClientBuilder {
    reqwest::blocking::Client::builder().no_proxy()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::Path;

    /// Files allowed to build a `reqwest` client directly: this module and
    /// the downloaders, which should go through a proxy when one is set.
    const DIRECT_CLIENT_FILES: &[&str] = &[
        "local_http.rs",
        "jobs.rs",
        "release_discovery.rs",
        "update_check.rs",
        "php_update/release.rs",
        "mariadb_update/release.rs",
        "phpmyadmin_update/release.rs",
        "phpmyadmin_update/artifact.rs",
    ];

    /// Pass 14 M1: a new client for this computer's servers can't be added
    /// without going through `client_builder` (and so without `no_proxy`).
    #[test]
    fn only_downloaders_build_http_clients_directly() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        for entry in walkdir::WalkDir::new(&src).into_iter().flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let rel = path
                .strip_prefix(&src)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if DIRECT_CLIENT_FILES.contains(&rel.as_str()) {
                continue;
            }
            let text = std::fs::read_to_string(path).unwrap();
            for (n, line) in text.lines().enumerate() {
                if line.contains("Client::builder()") || line.contains("ClientBuilder::new()") {
                    offenders.push(format!("{rel}:{}", n + 1));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "build clients for this computer's servers with local_http::client_builder(): {offenders:?}"
        );
    }

    /// Pass 14 M1: with a proxy set that nothing listens on, a request to a
    /// server on this computer still reaches it.
    #[test]
    fn a_proxy_in_the_environment_is_not_used_for_this_computer() {
        // Other tests in this process only reach this computer, through
        // `client_builder`, so the proxy set here briefly can't affect them.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        });
        let saved: Vec<_> = ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "NO_PROXY", "no_proxy"]
            .iter()
            .map(|k| (*k, std::env::var_os(k)))
            .collect();
        std::env::set_var("HTTP_PROXY", "http://127.0.0.1:9");
        std::env::set_var("ALL_PROXY", "http://127.0.0.1:9");
        std::env::remove_var("NO_PROXY");
        std::env::remove_var("no_proxy");
        let response = client_builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap()
            .get(format!("http://127.0.0.1:{port}/"))
            .send();
        for (k, v) in saved {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
        let response = response.expect("the local server must be reached directly");
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(response.text().unwrap(), "ok");
        server.join().unwrap();
    }
}
