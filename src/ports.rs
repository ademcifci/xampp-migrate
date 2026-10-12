use std::net::{SocketAddr, TcpListener};

/// Returns true if nothing is accepting TCP connections on 127.0.0.1 for this port.
pub fn is_port_free(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpListener::bind(addr).is_ok()
}

pub fn assert_ports_free(ports: &[u16]) -> Result<(), String> {
    for port in ports {
        if !is_port_free(*port) {
            return Err(format!("port {} is already in use on 127.0.0.1", port));
        }
    }
    Ok(())
}
