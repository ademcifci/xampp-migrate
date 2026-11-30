//! HTTP clients for requests to this computer's own servers: production
//! Apache, the test copies, local domains and local HTTPS.
//!
//! `reqwest` sends every request through a proxy named in `HTTP_PROXY`,
//! `HTTPS_PROXY` or `ALL_PROXY`, or set in Windows Settings, `localhost` and
//! `127.0.0.1` included, unless `NO_PROXY` (or the Windows bypass list) names
//! them. A proxy would then answer for this computer's sites: a health check
//! would test the proxy, not Apache, and a `resolve()` pin to 127.0.0.1 would
//! be ignored (the proxy resolves the name). So every client that talks to
//! this computer is built here, with proxies off.
//!
//! Downloads (XAMPP, PHP, MariaDB, phpMyAdmin, the update check) keep the
//! proxy: they build their own clients, each marked with
//! `// download client: proxy wanted` on the line above. A test refuses any
//! other client.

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

    /// The comment a download client's builder must have on the line above
    /// it. Such a client keeps proxies, so it must never talk to this
    /// computer.
    const DOWNLOAD_MARKER: &str = "// download client: proxy wanted";

    /// The only files whose builders may carry `DOWNLOAD_MARKER`.
    const DOWNLOAD_FILES: &[&str] = &[
        "src/jobs.rs",
        "src/release_discovery.rs",
        "src/update_check.rs",
        "src/php_update/release.rs",
        "src/php_update/xdebug.rs",
        "src/mailpit_update/release.rs",
        "src/mariadb_update/release.rs",
        "src/phpmyadmin_update/release.rs",
        "src/phpmyadmin_update/artifact.rs",
    ];

    /// Every `reqwest` client built outside this module that would use a
    /// proxy without saying so, as `file:line: why`. `rel` is the file's
    /// path from the repository root, with forward slashes.
    fn unmarked_clients(rel: &str, text: &str) -> Vec<String> {
        let lines: Vec<&str> = text.lines().collect();
        let mut found = Vec::new();
        for (n, line) in lines.iter().enumerate() {
            let at = format!("{rel}:{}", n + 1);
            // Both always use a proxy when one is set, and can't be marked.
            if line.contains("blocking::get(") || line.contains("Client::new()") {
                found.push(format!("{at}: build it with local_http::client_builder()"));
                continue;
            }
            if !(line.contains("Client::builder()") || line.contains("ClientBuilder::new()")) {
                continue;
            }
            let marked = n > 0 && lines[n - 1].trim() == DOWNLOAD_MARKER;
            if !marked {
                found.push(format!(
                    "{at}: build it with local_http::client_builder(), or mark a download client with \
                     `{DOWNLOAD_MARKER}` on the line above"
                ));
            } else if !DOWNLOAD_FILES.contains(&rel) {
                found.push(format!(
                    "{at}: only the download modules may build a client that uses a proxy"
                ));
            }
        }
        found
    }

    /// Pass 14 M1, tightened by pass 15 L2: a new client for this computer's
    /// servers can't be added without going through `client_builder` (and so
    /// without `no_proxy`), whichever way it's built and whichever file it's
    /// in. Download clients are allowed one by one, not file by file.
    #[test]
    fn only_marked_downloaders_build_http_clients_directly() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut offenders = Vec::new();
        for dir in ["src", "src-tauri/src"] {
            for entry in walkdir::WalkDir::new(repo.join(dir)).into_iter().flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|e| e != "rs") {
                    continue;
                }
                let rel = path
                    .strip_prefix(repo)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel == "src/local_http.rs" {
                    continue;
                }
                let text = std::fs::read_to_string(path).unwrap();
                offenders.extend(unmarked_clients(&rel, &text));
            }
        }
        assert!(offenders.is_empty(), "{offenders:#?}");
    }

    /// The scan itself catches each way a client that uses a proxy could
    /// slip in, including one added to a download module.
    #[test]
    fn the_client_scan_catches_every_unmarked_client() {
        let builder = ["let c = reqwest::blocking::Client", "::builder()"].concat();
        let marked = format!("{DOWNLOAD_MARKER}\n{builder}");
        assert!(unmarked_clients("src/jobs.rs", &marked).is_empty());
        assert_eq!(
            unmarked_clients("src/jobs.rs", &builder).len(),
            1,
            "unmarked, in a download module"
        );
        assert_eq!(
            unmarked_clients("src/health.rs", &marked).len(),
            1,
            "marked, outside the download modules"
        );
        let get = ["reqwest::blocking", "::get(url)"].concat();
        assert_eq!(unmarked_clients("src/jobs.rs", &get).len(), 1);
        let new = ["reqwest::Client", "::new()"].concat();
        assert_eq!(unmarked_clients("src-tauri/src/commands.rs", &new).len(), 1);
        let async_builder = ["reqwest::Client", "::builder()"].concat();
        assert_eq!(unmarked_clients("src/health.rs", &async_builder).len(), 1);
    }

    /// Pass 14 M1: with a proxy set that nothing listens on, a request to a
    /// server on this computer still reaches it.
    #[test]
    fn a_proxy_in_the_environment_is_not_used_for_this_computer() {
        // Other tests in this process reach only this computer, through
        // `client_builder` or the downloader's test path (both with proxies
        // off), so the proxy set here briefly can't affect them (pass 15 L1).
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
        let saved: Vec<_> = [
            "HTTP_PROXY",
            "http_proxy",
            "ALL_PROXY",
            "NO_PROXY",
            "no_proxy",
        ]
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
