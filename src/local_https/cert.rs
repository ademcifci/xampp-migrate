//! Making the certificates (plan §3). A one-off local authority, limited by
//! name constraints to the names chosen, signs the certificate Apache
//! serves; the authority's private key is never written anywhere, so
//! nothing can be signed with it afterwards.

use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    GeneralSubtree, IsCa, KeyPair, KeyUsagePurpose, NameConstraints, SanType,
};
use sha2::{Digest, Sha256};
use std::net::IpAddr;

use crate::error::{MigrateError, Result};

/// 397 days: the longest any browser accepts for a server certificate.
pub const VALID_DAYS: i64 = 397;

pub struct Issued {
    /// The local authority's certificate, DER. Public: this is what Windows
    /// is told to trust.
    pub ca_der: Vec<u8>,
    pub ca_pem: String,
    /// Apache's certificate and private key, PEM.
    pub server_pem: String,
    pub server_key_pem: String,
    pub ca_sha256: String,
    pub server_sha256: String,
    pub not_after: chrono::DateTime<chrono::Utc>,
}

fn err(e: rcgen::Error) -> MigrateError {
    MigrateError::Other(format!("couldn't make the certificate: {e}"))
}

/// A DNS name constraint for a certificate name: `*.site.test` → `site.test`
/// (which also covers `site.test` itself).
fn dns_constraint(name: &str) -> String {
    name.strip_prefix("*.").unwrap_or(name).to_string()
}

fn ip_constraint(ip: IpAddr) -> CidrSubnet {
    match ip {
        IpAddr::V4(v4) => CidrSubnet::V4(v4.octets(), [255; 4]),
        IpAddr::V6(v6) => CidrSubnet::V6(v6.octets(), [255; 16]),
    }
}

/// Issues a server certificate for `names` (DNS names, `*.` wildcards, IP
/// addresses) from a fresh local authority. `label` goes in the authority's
/// name so it can be recognised in Windows' certificate manager.
pub fn issue(names: &[String], label: &str) -> Result<Issued> {
    if names.is_empty() {
        return Err(MigrateError::GateBlocked("choose at least one name for the certificate".into()));
    }
    let now = time::OffsetDateTime::now_utc();
    let not_before = now - time::Duration::days(1);
    let not_after = now + time::Duration::days(VALID_DAYS);

    let mut permitted = Vec::new();
    let mut sans = Vec::new();
    for name in names {
        match name.parse::<IpAddr>() {
            Ok(ip) => {
                permitted.push(GeneralSubtree::IpAddress(ip_constraint(ip)));
                sans.push(SanType::IpAddress(ip));
            }
            Err(_) => {
                let constraint = GeneralSubtree::DnsName(dns_constraint(name));
                if !permitted.contains(&constraint) {
                    permitted.push(constraint);
                }
                sans.push(SanType::DnsName(name.as_str().try_into().map_err(err)?));
            }
        }
    }

    let ca_key = KeyPair::generate().map_err(err)?;
    let mut ca = CertificateParams::default();
    let mut ca_name = DistinguishedName::new();
    ca_name.push(DnType::CommonName, format!("XAMPP Toolbox local HTTPS ({label})"));
    ca_name.push(DnType::OrganizationName, "XAMPP Toolbox (this computer only)");
    ca.distinguished_name = ca_name;
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca.name_constraints = Some(NameConstraints {
        permitted_subtrees: permitted,
        excluded_subtrees: Vec::new(),
    });
    ca.not_before = not_before;
    ca.not_after = not_after + time::Duration::days(1);
    let ca_cert = ca.self_signed(&ca_key).map_err(err)?;

    let server_key = KeyPair::generate().map_err(err)?;
    let mut server = CertificateParams::default();
    let mut server_name = DistinguishedName::new();
    server_name.push(
        DnType::CommonName,
        names.iter().find(|n| n.parse::<IpAddr>().is_err()).unwrap_or(&names[0]).clone(),
    );
    server.distinguished_name = server_name;
    server.subject_alt_names = sans;
    server.is_ca = IsCa::ExplicitNoCa;
    server.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    server.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    server.not_before = not_before;
    server.not_after = not_after;
    let server_cert = server.signed_by(&server_key, &ca_cert, &ca_key).map_err(err)?;
    // `ca_key` is dropped here and was never serialized.

    Ok(Issued {
        ca_sha256: hex::encode(Sha256::digest(ca_cert.der())),
        server_sha256: hex::encode(Sha256::digest(server_cert.der())),
        ca_der: ca_cert.der().to_vec(),
        ca_pem: ca_cert.pem(),
        server_pem: server_cert.pem(),
        server_key_pem: server_key.serialize_pem(),
        not_after: chrono::DateTime::from_timestamp(not_after.unix_timestamp(), 0).unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issues_a_constrained_authority_and_a_server_certificate() {
        let names: Vec<String> = ["localhost", "*.site.test", "site.test", "other.test", "127.0.0.1", "::1"]
            .into_iter()
            .map(String::from)
            .collect();
        let issued = issue(&names, "test").unwrap();
        assert!(issued.server_pem.starts_with("-----BEGIN CERTIFICATE-----"));
        assert!(issued.server_key_pem.contains("PRIVATE KEY"));
        assert!(issued.ca_pem.starts_with("-----BEGIN CERTIFICATE-----"));
        assert_ne!(issued.ca_sha256, issued.server_sha256);
        let days = (issued.not_after - chrono::Utc::now()).num_days();
        assert!((VALID_DAYS - 1..=VALID_DAYS).contains(&days), "{days}");
        // Name constraints (OID 2.5.29.30) are in the authority, marked critical.
        let der = &issued.ca_der;
        let oid = [0x06, 0x03, 0x55, 0x1D, 0x1E];
        let at = der.windows(oid.len()).position(|w| w == oid).expect("name constraints present");
        assert_eq!(&der[at + 5..at + 8], &[0x01, 0x01, 0xFF], "critical");
        // "site.test" appears once as a constraint though two names use it.
        let constraints = &der[at..];
        assert_eq!(constraints.windows(9).filter(|w| *w == b"site.test").count(), 1);
    }

    #[test]
    fn needs_a_name() {
        assert!(issue(&[], "test").is_err());
    }

    #[test]
    fn wildcards_constrain_their_parent() {
        assert_eq!(dns_constraint("*.site.test"), "site.test");
        assert_eq!(dns_constraint("site.test"), "site.test");
    }
}
