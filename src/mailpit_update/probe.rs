//! Talking to a running Mailpit on loopback: its `/api/v1/info`, its SMTP
//! greeting, and sending one test message.
use serde::Serialize;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use crate::error::{MigrateError, Result};

/// What `GET /api/v1/info` says.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Info {
    /// Without a leading `v`: `1.34.0`.
    pub version: String,
    pub messages: u64,
    pub unread: u64,
    pub database_size: u64,
}

/// The fields Mailpit's info reply has (`Version`, `Messages`, `Unread`,
/// `DatabaseSize`). `None` for anything that isn't such a reply.
pub fn parse_info(text: &str) -> Option<Info> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let version = super::layout::normalize_version(v.get("Version")?.as_str()?);
    if version.is_empty() {
        return None;
    }
    Some(Info {
        version,
        messages: v.get("Messages").and_then(|m| m.as_u64()).unwrap_or(0),
        unread: v.get("Unread").and_then(|m| m.as_u64()).unwrap_or(0),
        database_size: v.get("DatabaseSize").and_then(|m| m.as_u64()).unwrap_or(0),
    })
}

/// `GET http://127.0.0.1:<port>/api/v1/info`, without a proxy. `None` when
/// nothing Mailpit-like answers.
pub fn http_info(port: u16) -> Option<Info> {
    use std::io::Read;
    let client = crate::local_http::client_builder()
        .timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let response = client
        .get(format!("http://127.0.0.1:{port}/api/v1/info"))
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut body = Vec::new();
    response.take(64 * 1024).read_to_end(&mut body).ok()?;
    parse_info(&String::from_utf8_lossy(&body))
}

/// Mailpit's SMTP greeting names it ("220 host Mailpit ESMTP Service ready").
pub fn is_mailpit_banner(banner: &str) -> bool {
    banner.to_ascii_lowercase().contains("mailpit")
}

/// Two free loopback ports, found by binding and releasing them. Another
/// program could take one before it is used; the caller's start then fails
/// and says so.
pub fn free_loopback_ports() -> Result<(u16, u16)> {
    let a = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    let b = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok((a.local_addr()?.port(), b.local_addr()?.port()))
}

/// One reply: lines until one whose fourth character isn't `-`. Returns the
/// code and the text.
fn read_reply(reader: &mut impl BufRead) -> Result<(u16, String)> {
    let mut text = String::new();
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| MigrateError::Other(format!("the SMTP server stopped answering ({e})")))?;
        if n == 0 {
            return Err(MigrateError::Other(
                "the SMTP server closed the connection".into(),
            ));
        }
        if text.len() < 2048 {
            text.push_str(line.trim_end());
            text.push(' ');
        }
        let bytes = line.as_bytes();
        if bytes.len() >= 3 && bytes[..3].iter().all(u8::is_ascii_digit) {
            let code: u16 = line[..3].parse().unwrap_or(0);
            if bytes.len() == 3 || bytes[3] != b'-' {
                return Ok((code, text.trim().to_owned()));
            }
        } else {
            return Err(MigrateError::Other(format!(
                "the SMTP server sent something that isn't a reply: {:?}",
                line.trim()
            )));
        }
    }
}

fn expect(reader: &mut impl BufRead, want: u16, step: &str) -> Result<()> {
    let (code, text) = read_reply(reader)?;
    if code == want {
        Ok(())
    } else {
        Err(MigrateError::Other(format!(
            "the SMTP server answered {code} to {step} (expected {want}): {text}"
        )))
    }
}

/// Sends one message to `test@localhost` over SMTP at `addr`:
/// `EHLO`, `MAIL FROM`, `RCPT TO`, `DATA`. Anything but the expected reply is
/// an error. `subject` must be one line.
pub fn smtp_send(addr: SocketAddr, subject: &str) -> Result<()> {
    if subject.contains(['\r', '\n']) {
        return Err(MigrateError::Other(
            "a subject can't have a line break".into(),
        ));
    }
    let timeout = Duration::from_secs(5);
    let stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| MigrateError::Other(format!("couldn't connect to {addr} ({e})")))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let mut send = |text: &str| -> Result<()> {
        writer
            .write_all(text.as_bytes())
            .map_err(|e| MigrateError::Other(format!("couldn't write to {addr} ({e})")))
    };
    expect(&mut reader, 220, "the connection")?;
    send("EHLO xampp-toolbox.localhost\r\n")?;
    expect(&mut reader, 250, "EHLO")?;
    send("MAIL FROM:<xampp-toolbox@localhost>\r\n")?;
    expect(&mut reader, 250, "MAIL FROM")?;
    send("RCPT TO:<test@localhost>\r\n")?;
    expect(&mut reader, 250, "RCPT TO")?;
    send("DATA\r\n")?;
    expect(&mut reader, 354, "DATA")?;
    send(&format!(
        "From: XAMPP Toolbox <xampp-toolbox@localhost>\r\nTo: test@localhost\r\nSubject: {subject}\r\n\
         \r\nThis message was sent by XAMPP Toolbox to check that Mailpit catches mail.\r\n.\r\n"
    ))?;
    expect(&mut reader, 250, "the message")?;
    let _ = send("QUIT\r\n");
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn info_is_read_from_mailpits_reply() {
        let info = parse_info(
            r#"{"Version":"v1.34.0","LatestVersion":"","Database":"x.db","DatabaseSize":12345,
                "Messages":12,"Unread":3,"Tags":{},"RuntimeStats":{"Uptime":4}}"#,
        )
        .unwrap();
        assert_eq!(
            info,
            Info {
                version: "1.34.0".into(),
                messages: 12,
                unread: 3,
                database_size: 12345
            }
        );
    }

    #[test]
    fn something_that_isnt_an_info_reply_is_none() {
        assert_eq!(parse_info("<html>"), None);
        assert_eq!(parse_info("{}"), None);
        assert_eq!(parse_info(r#"{"Version":""}"#), None);
        assert_eq!(parse_info(r#"{"Version":5}"#), None);
    }

    #[test]
    fn only_a_mailpit_greeting_counts() {
        assert!(is_mailpit_banner("220 box Mailpit ESMTP Service ready"));
        assert!(!is_mailpit_banner("220 box ESMTP server ready (Mercury)"));
    }

    #[test]
    fn two_free_loopback_ports_differ() {
        let (a, b) = free_loopback_ports().unwrap();
        assert_ne!(a, b);
        assert!(a > 0 && b > 0);
    }

    /// A minimal SMTP server on loopback for one connection. `reject_at`
    /// answers 550 to that command; the reply to the others is as expected.
    /// Returns the address and the lines the client sent.
    pub(crate) fn fake_smtp(
        reject_at: Option<&'static str>,
    ) -> (SocketAddr, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut writer = stream.try_clone().unwrap();
            let mut reader = BufReader::new(stream);
            let mut seen = Vec::new();
            writer
                .write_all(b"220 test Mailpit ESMTP Service ready\r\n")
                .unwrap();
            let mut in_data = false;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let line = line.trim_end().to_owned();
                seen.push(line.clone());
                if in_data {
                    if line == "." {
                        in_data = false;
                        let reply: &[u8] = if reject_at == Some("DATA-END") {
                            b"550 no\r\n"
                        } else {
                            b"250 2.0.0 Ok: queued\r\n"
                        };
                        writer.write_all(reply).unwrap();
                    }
                    continue;
                }
                let upper = line.to_ascii_uppercase();
                let cmd = upper.split([' ', ':']).next().unwrap_or("").to_owned();
                if reject_at == Some(cmd.as_str()) {
                    writer.write_all(b"550 not today\r\n").unwrap();
                    continue;
                }
                match cmd.as_str() {
                    "EHLO" => writer
                        .write_all(b"250-test\r\n250-SIZE 0\r\n250 8BITMIME\r\n")
                        .unwrap(),
                    "MAIL" | "RCPT" => writer.write_all(b"250 2.1.0 Ok\r\n").unwrap(),
                    "DATA" => {
                        in_data = true;
                        writer.write_all(b"354 Go ahead\r\n").unwrap();
                    }
                    "QUIT" => {
                        let _ = writer.write_all(b"221 Bye\r\n");
                        break;
                    }
                    _ => writer.write_all(b"500 what\r\n").unwrap(),
                }
            }
            seen
        });
        (addr, handle)
    }

    #[test]
    fn a_test_message_goes_through_the_whole_smtp_conversation() {
        let (addr, server) = fake_smtp(None);
        smtp_send(addr, "XAMPP Toolbox test message").unwrap();
        let seen = server.join().unwrap();
        assert!(seen[0].starts_with("EHLO "));
        assert_eq!(seen[1], "MAIL FROM:<xampp-toolbox@localhost>");
        assert_eq!(seen[2], "RCPT TO:<test@localhost>");
        assert_eq!(seen[3], "DATA");
        assert!(seen.contains(&"Subject: XAMPP Toolbox test message".to_owned()));
        assert!(seen.contains(&".".to_owned()));
        assert_eq!(seen.last().unwrap(), "QUIT");
    }

    #[test]
    fn a_refusal_at_any_step_is_an_error_naming_it() {
        for step in ["EHLO", "MAIL", "RCPT", "DATA", "DATA-END"] {
            let (addr, server) = fake_smtp(Some(step));
            let err = smtp_send(addr, "x").unwrap_err().to_string();
            assert!(err.contains("550"), "{step}: {err}");
            let _ = server.join();
        }
    }

    #[test]
    fn nothing_listening_is_an_error() {
        let (a, _) = free_loopback_ports().unwrap();
        assert!(smtp_send(SocketAddr::from(([127, 0, 0, 1], a)), "x").is_err());
    }

    #[test]
    fn a_subject_with_a_line_break_is_refused() {
        let (addr, _server) = fake_smtp(None);
        assert!(smtp_send(addr, "a\r\nBcc: x").is_err());
    }
}
