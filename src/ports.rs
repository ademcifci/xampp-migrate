use std::net::{SocketAddr, TcpListener};
use std::path::Path;

use crate::production_endpoints::{
    is_endpoint_free, is_endpoint_in_use, parse_apache_listen_endpoints, parse_mariadb_endpoint,
};

/// Returns true if nothing is accepting TCP connections on 127.0.0.1 for this port.
pub fn is_port_free(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpListener::bind(addr).is_ok()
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

pub fn assert_ports_free(ports: &[u16]) -> Result<(), String> {
    for port in ports {
        if !is_port_free(*port) {
            return Err(format!("port {} is already in use on 127.0.0.1", port));
        }
    }
    Ok(())
}
