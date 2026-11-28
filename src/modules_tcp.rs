//! Read-only Windows TCP listener inventory. Failures are not an empty table.
use std::io;

#[derive(Clone, Copy)]
enum Family {
    V4,
    V6,
}

// Windows tables begin with a u32 count followed by fixed-layout owner-PID
// rows. Read bytes rather than dereferencing potentially unaligned pointers.
fn parse_table(bytes: &[u8], family: Family) -> io::Result<Vec<(u16, u32)>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Malformed TCP listener table");
    let count = u32::from_ne_bytes(
        bytes
            .get(..4)
            .ok_or_else(invalid)?
            .try_into()
            .map_err(|_| invalid())?,
    ) as usize;
    let (size, port_offset, pid_offset) = match family {
        Family::V4 => (24usize, 8usize, 20usize),
        Family::V6 => (56, 20, 52),
    };
    let needed = count
        .checked_mul(size)
        .and_then(|n| n.checked_add(4))
        .ok_or_else(invalid)?;
    if bytes.len() < needed {
        return Err(invalid());
    }
    let mut result = Vec::with_capacity(count);
    for row in bytes[4..needed].chunks_exact(size) {
        let port = u16::from_be_bytes([row[port_offset], row[port_offset + 1]]);
        let pid = u32::from_ne_bytes(
            row[pid_offset..pid_offset + 4]
                .try_into()
                .map_err(|_| invalid())?,
        );
        result.push((port, pid));
    }
    Ok(result)
}

#[cfg(windows)]
fn table(family: Family) -> io::Result<Vec<(u16, u32)>> {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    let af = match family {
        Family::V4 => AF_INET as u32,
        Family::V6 => AF_INET6 as u32,
    };
    let mut size = 0u32;
    // SAFETY: a null buffer with size zero requests the required buffer size.
    let status = unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            af,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if status != ERROR_INSUFFICIENT_BUFFER && status != NO_ERROR {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    for _ in 0..4 {
        if !(4..=64 * 1024 * 1024).contains(&size) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid TCP listener table size",
            ));
        }
        let mut words = vec![0u32; (size as usize).div_ceil(4)];
        let mut actual = size;
        // SAFETY: bytes owns a writable allocation of `actual` bytes; the API
        // writes at most that size and updates it when the table grows.
        let status = unsafe {
            GetExtendedTcpTable(
                words.as_mut_ptr().cast(),
                &mut actual,
                0,
                af,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER {
            size = actual;
            continue;
        }
        if status != NO_ERROR {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        if actual > size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "TCP table exceeded buffer",
            ));
        }
        // SAFETY: `words` is initialized and owns at least `actual` bytes.
        let bytes =
            unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), actual as usize) };
        return parse_table(bytes, family);
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "TCP listener table changed repeatedly",
    ))
}

#[cfg(windows)]
pub(crate) fn listeners() -> io::Result<Vec<(u16, u32)>> {
    let mut rows = table(Family::V4)?;
    rows.extend(table(Family::V6)?);
    rows.sort_unstable();
    rows.dedup();
    Ok(rows)
}
#[cfg(not(windows))]
pub(crate) fn listeners() -> io::Result<Vec<(u16, u32)>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "TCP listener inventory requires Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(family: Family, port: u16, pid: u32) -> Vec<u8> {
        let (size, port_offset, pid_offset) = match family {
            Family::V4 => (24, 8, 20),
            Family::V6 => (56, 20, 52),
        };
        let mut bytes = vec![0; 4 + size];
        bytes[..4].copy_from_slice(&1u32.to_ne_bytes());
        bytes[4 + port_offset..6 + port_offset].copy_from_slice(&port.to_be_bytes());
        bytes[4 + pid_offset..8 + pid_offset].copy_from_slice(&pid.to_ne_bytes());
        bytes
    }
    #[test]
    fn parses_v4_and_v6_port_in_network_order() {
        for family in [Family::V4, Family::V6] {
            assert_eq!(
                parse_table(&fixture(family, 3306, 0x12345678), family).unwrap(),
                [(3306, 0x12345678)]
            );
        }
    }
    #[test]
    fn refuses_short_header_truncated_row_and_oversized_count() {
        for family in [Family::V4, Family::V6] {
            assert!(parse_table(&[0, 0], family).is_err());
            let mut bytes = fixture(family, 80, 5);
            bytes.pop();
            assert!(parse_table(&bytes, family).is_err());
            let mut bytes = fixture(family, 80, 5);
            bytes[..4].copy_from_slice(&u32::MAX.to_ne_bytes());
            assert!(parse_table(&bytes, family).is_err());
        }
    }
    #[cfg(windows)]
    #[test]
    fn native_inventory_finds_ephemeral_loopback_listener() {
        let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        assert!(listeners().unwrap().contains(&(port, std::process::id())));
    }
}
