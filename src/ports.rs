use std::net::{SocketAddr, TcpListener};
use std::path::Path;

use crate::production_endpoints::{
    is_endpoint_free, is_endpoint_in_use, parse_apache_listen_endpoints, parse_mariadb_endpoint,
};

/// Returns true if 127.0.0.1:`port` can be bound right now. Quick, so it
/// suits polling for a server this tool just started; it misses a listener
/// on `0.0.0.0`, `[::]` or `[::1]`, so before starting a server use
/// [`port_holder`] (or [`assert_ports_free`]) instead.
pub fn is_port_free(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpListener::bind(addr).is_ok()
}

/// What holds TCP `port`: `None` only when nothing listens on it on any
/// address (IPv4 or IPv6, loopback or not). Otherwise a description that
/// names the program(s) listening (PID and program name when Windows gives
/// it). A listing that fails counts as in use, so a server is never started
/// on a port that couldn't be checked.
pub fn port_holder(port: u16) -> Option<String> {
    port_holder_from(
        port,
        crate::owned_process::listening_pids(port),
        is_port_free(port),
        || reserved_range_for(&windows_reserved_ranges(), port),
    )
}

/// `reserved` is asked only when nothing listens but the port still can't
/// be bound: Windows NAT (Hyper-V, WSL, Docker) reserves port ranges that
/// no program can use and that `netstat` doesn't show (pass 34 L1).
fn port_holder_from(
    port: u16,
    listing: std::io::Result<Vec<u32>>,
    loopback_bindable: bool,
    reserved: impl FnOnce() -> Option<(u16, u16)>,
) -> Option<String> {
    match listing {
        Ok(pids) if pids.is_empty() => (!loopback_bindable).then(|| match reserved() {
            Some(range) => reserved_holder(range),
            None => format!(
                "a program Windows doesn't list (127.0.0.1:{port} can't be bound); check with \
                 `netstat -ano | findstr :{port}`"
            ),
        }),
        Ok(pids) => Some(
            pids.iter()
                .map(|pid| describe_pid(*pid))
                .collect::<Vec<_>>()
                .join(", "),
        ),
        Err(e) => Some(format!(
            "an unknown program: the list of listening programs couldn't be read ({e}), so the port \
             is treated as in use; check with `netstat -ano | findstr :{port}`"
        )),
    }
}

/// `PID 1234 (node.exe)`, or `PID 1234` when the name can't be read.
pub(crate) fn describe_pid(pid: u32) -> String {
    let name = crate::owned_process::executable_path_for_pid(pid)
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .or_else(|| image_name_from_tasklist(pid));
    match name {
        Some(name) => format!("PID {pid} ({name})"),
        None => format!("PID {pid}"),
    }
}

/// The image name `tasklist` reports, for a process this one can't open
/// (an elevated or system process such as PID 4, Windows' HTTP service).
fn image_name_from_tasklist(pid: u32) -> Option<String> {
    let out = crate::platform::output_with_timeout(
        crate::platform::command("tasklist.exe").args([
            "/FI",
            &format!("PID eq {pid}"),
            "/FO",
            "CSV",
            "/NH",
        ]),
        crate::platform::PROBE_TIMEOUT,
    )
    .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| l.starts_with('"'))?;
    let name = line.trim_start_matches('"').split('"').next()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

pub fn is_production_mariadb_listening(production_root: &Path) -> bool {
    is_endpoint_in_use(&parse_mariadb_endpoint(production_root))
}

pub fn is_production_mariadb_port_free(production_root: &Path) -> bool {
    is_endpoint_free(&parse_mariadb_endpoint(production_root))
}

/// Primary HTTP listen port from production Apache config (first `Listen`, else 80).
pub fn production_apache_primary_port(production_root: &Path) -> u16 {
    parse_apache_listen_endpoints(production_root)
        .first()
        .map(|e| e.port)
        .unwrap_or(80)
}

pub fn is_production_apache_listening(production_root: &Path) -> bool {
    parse_apache_listen_endpoints(production_root)
        .iter()
        .any(is_endpoint_in_use)
}

/// Refuses when anything listens on one of `ports`, on any address (see
/// [`port_holder`]), naming what holds it.
pub fn assert_ports_free(ports: &[u16]) -> Result<(), String> {
    for port in ports {
        if let Some(holder) = port_holder(*port) {
            return Err(port_in_use_message(*port, &holder));
        }
    }
    Ok(())
}

/// "port N is already in use by …; stop it, then try again". A port Windows
/// has reserved gets advice that works instead: there's no program to stop.
pub fn port_in_use_message(port: u16, holder: &str) -> String {
    if holder.starts_with(RESERVED_HOLDER_PREFIX) {
        return format!("port {port} can't be used: it's held by {holder}. {WINNAT_ADVICE}");
    }
    format!("port {port} is already in use by {holder}; stop that program (or free the port), then try again")
}

const RESERVED_HOLDER_PREFIX: &str = "Windows itself";

/// What frees a port Windows NAT has reserved.
const WINNAT_ADVICE: &str = "From an administrator prompt, run `net stop winnat` and then \
`net start winnat` (this briefly interrupts WSL and Docker networking), or restart Windows; \
either usually moves the reservation. Then try again";

fn range_text((start, end): (u16, u16)) -> String {
    if start == end {
        format!("port {start}")
    } else {
        format!("ports {start}-{end}")
    }
}

fn reserved_holder(range: (u16, u16)) -> String {
    format!(
        "{RESERVED_HOLDER_PREFIX}, which has reserved {} (usually for Hyper-V, WSL or Docker), so no \
         program can use it and netstat shows nothing",
        range_text(range)
    )
}

/// One message for test ports Windows has reserved, each with its range.
pub fn reserved_ports_message(found: &[(u16, (u16, u16))]) -> String {
    let list = found
        .iter()
        .map(|(port, range)| format!("{port} (in its reserved {})", range_text(*range)))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Windows has reserved these ports: {list}, usually for Hyper-V, WSL or Docker, so no program can \
         use them and netstat shows nothing to stop. {WINNAT_ADVICE}"
    )
}

/// The TCP port ranges Windows has excluded from use, IPv4 and IPv6. Empty
/// when `netsh` can't be run or read: callers then fall back to their
/// generic "in use" text, so a failed lookup never hides a real holder.
pub fn windows_reserved_ranges() -> Vec<(u16, u16)> {
    let mut ranges = Vec::new();
    for family in ["ipv4", "ipv6"] {
        let Ok(out) = crate::platform::output_with_timeout(
            crate::platform::command("netsh.exe").args([
                "interface",
                family,
                "show",
                "excludedportrange",
                "protocol=tcp",
            ]),
            crate::platform::SHORT_TIMEOUT,
        ) else {
            continue;
        };
        if out.status.success() {
            ranges.extend(parse_excluded_ranges(&String::from_utf8_lossy(&out.stdout)));
        }
    }
    ranges
}

/// The `start end [*]` rows of `netsh … show excludedportrange`. Only the
/// number rows are read, so the translated headings on a non-English
/// Windows don't matter.
fn parse_excluded_ranges(text: &str) -> Vec<(u16, u16)> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let start = fields.next()?.parse::<u16>().ok()?;
            let end = fields.next()?.parse::<u16>().ok()?;
            match fields.next() {
                None | Some("*") => {}
                Some(_) => return None,
            }
            (start <= end && fields.next().is_none()).then_some((start, end))
        })
        .collect()
}

/// The reserved range holding `port`, if any.
pub fn reserved_range_for(ranges: &[(u16, u16)], port: u16) -> Option<(u16, u16)> {
    ranges
        .iter()
        .copied()
        .find(|(start, end)| (*start..=*end).contains(&port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listener_on_any_address_holds_the_port_and_is_named() {
        // `[::]` alone: a 127.0.0.1 bind would still succeed on it.
        let Ok(listener) = TcpListener::bind("[::]:0") else {
            return; // No IPv6 on this machine.
        };
        let port = listener.local_addr().unwrap().port();
        let holder = port_holder(port).expect("a listener on [::] holds the port");
        assert!(
            holder.contains(&format!("PID {}", std::process::id())),
            "{holder}"
        );
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_name().unwrap().to_string_lossy().to_string();
        assert!(holder.contains(&name), "{holder}");
        let refused = assert_ports_free(&[port]).unwrap_err();
        assert!(
            refused.contains(&format!("port {port}")) && refused.contains(&name),
            "{refused}"
        );
        drop(listener);
        assert_eq!(port_holder(port), None);
    }

    #[test]
    fn a_listing_that_fails_counts_as_in_use() {
        let failed = port_holder_from(8080, Err(std::io::Error::other("timed out")), true, || None)
            .expect("fail closed");
        assert!(
            failed.contains("couldn't be read") && failed.contains("timed out"),
            "{failed}"
        );
        assert_eq!(port_holder_from(8080, Ok(vec![]), true, || None), None);
        assert!(port_holder_from(8080, Ok(vec![]), false, || None).is_some());
        let named = port_holder_from(8080, Ok(vec![std::process::id()]), true, || None).unwrap();
        assert!(
            named.starts_with(&format!("PID {}", std::process::id())),
            "{named}"
        );
    }

    /// Pass 34 L1: a port Windows has reserved isn't "a program", and the
    /// advice must be something the operator can do.
    #[test]
    fn a_port_windows_reserved_is_named_as_reserved_with_working_advice() {
        let holder = port_holder_from(8080, Ok(vec![]), false, || Some((8040, 8139))).unwrap();
        assert!(holder.contains("reserved ports 8040-8139"), "{holder}");
        let message = port_in_use_message(8080, &holder);
        assert!(message.contains("net stop winnat"), "{message}");
        assert!(!message.contains("stop that program"), "{message}");
        // A listener wins over the reservation lookup, which isn't asked.
        let named = port_holder_from(8080, Ok(vec![std::process::id()]), false, || {
            panic!("not asked when a program is listening")
        })
        .unwrap();
        assert!(port_in_use_message(8080, &named).contains("stop that program"));
        // A failed lookup keeps the old text.
        let unknown = port_holder_from(8080, Ok(vec![]), false, || None).unwrap();
        assert!(unknown.contains("netstat"), "{unknown}");
    }

    #[test]
    fn excluded_port_ranges_are_read_from_the_number_rows_only() {
        // Headings are translated on a non-English Windows; rows aren't.
        let text = "\r\nProtokoll tcp Portausschlussbereiche\r\n\r\nStartport    Endport\r\n\
                    ----------    --------\r\n      5357        5357\r\n     50000       50059     *\r\n\
                    \r\n* - Verwaltete Portausschlüsse.\r\n";
        let ranges = parse_excluded_ranges(text);
        assert_eq!(ranges, vec![(5357, 5357), (50000, 50059)]);
        assert_eq!(reserved_range_for(&ranges, 50010), Some((50000, 50059)));
        assert_eq!(reserved_range_for(&ranges, 8080), None);
        assert!(parse_excluded_ranges("1 2 3\n9 4\n").is_empty());
    }

    #[test]
    fn several_reserved_test_ports_share_one_piece_of_advice() {
        let message = reserved_ports_message(&[(8080, (8040, 8139)), (3307, (3307, 3307))]);
        assert!(
            message.contains("8080 (in its reserved ports 8040-8139)"),
            "{message}"
        );
        assert!(
            message.contains("3307 (in its reserved port 3307)"),
            "{message}"
        );
        assert_eq!(message.matches("net stop winnat").count(), 1, "{message}");
    }
}
