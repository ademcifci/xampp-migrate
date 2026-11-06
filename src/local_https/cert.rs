//! Making the certificates (plan §3). A one-off local authority, limited by
//! name constraints to the names chosen, signs the certificate Apache
//! serves; the authority's private key is never written anywhere, so
//! nothing can be signed with it afterwards.

use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, KeyPair, KeyUsagePurpose, NameConstraints,
    SanType,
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
        return Err(MigrateError::GateBlocked(
            "choose at least one name for the certificate".into(),
        ));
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

    // Every kind of name gets a limit, chosen or not: a kind without one
    // isn't limited at all (RFC 5280 applies limits per kind), and Windows'
    // trust is only asked for authorities limited in every kind.
    if !permitted
        .iter()
        .any(|s| matches!(s, GeneralSubtree::DnsName(_)))
    {
        permitted.push(GeneralSubtree::DnsName("localhost".into()));
    }
    for loopback in [
        IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
    ] {
        if !permitted.iter().any(|s| {
            matches!(
                (s, loopback),
                (GeneralSubtree::IpAddress(CidrSubnet::V4(..)), IpAddr::V4(_))
                    | (GeneralSubtree::IpAddress(CidrSubnet::V6(..)), IpAddr::V6(_))
            )
        }) {
            permitted.push(GeneralSubtree::IpAddress(ip_constraint(loopback)));
        }
    }

    let ca_key = KeyPair::generate().map_err(err)?;
    let mut ca = CertificateParams::default();
    let mut ca_name = DistinguishedName::new();
    ca_name.push(
        DnType::CommonName,
        format!("XAMPP Toolbox local HTTPS ({label})"),
    );
    ca_name.push(
        DnType::OrganizationName,
        "XAMPP Toolbox (this computer only)",
    );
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
        names
            .iter()
            .find(|n| n.parse::<IpAddr>().is_err())
            .unwrap_or(&names[0])
            .clone(),
    );
    server.distinguished_name = server_name;
    server.subject_alt_names = sans;
    server.is_ca = IsCa::ExplicitNoCa;
    server.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    server.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    server.not_before = not_before;
    server.not_after = not_after;
    let server_cert = server
        .signed_by(&server_key, &ca_cert, &ca_key)
        .map_err(err)?;
    // `ca_key` is dropped here and was never serialized.

    Ok(Issued {
        ca_sha256: hex::encode(Sha256::digest(ca_cert.der())),
        server_sha256: hex::encode(Sha256::digest(server_cert.der())),
        ca_der: ca_cert.der().to_vec(),
        ca_pem: ca_cert.pem(),
        server_pem: server_cert.pem(),
        server_key_pem: server_key.serialize_pem(),
        not_after: chrono::DateTime::from_timestamp(not_after.unix_timestamp(), 0)
            .unwrap_or_default(),
    })
}

/// One DER element: (tag, contents, what follows it).
fn tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (first as usize, rest)
    } else {
        let n = (first & 0x7F) as usize;
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        (
            rest[..n]
                .iter()
                .fold(0usize, |acc, b| (acc << 8) | *b as usize),
            &rest[n..],
        )
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

/// The elements inside a constructed element's contents.
fn children(mut contents: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let mut out = Vec::new();
    while !contents.is_empty() {
        let (tag, value, rest) = tlv(contents)?;
        out.push((tag, value));
        contents = rest;
    }
    Some(out)
}

const SEQUENCE: u8 = 0x30;
const OID_NAME_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x1E];
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x13];
/// The organization this tool puts in every authority it makes, before and
/// after the app's rename.
const AUTHORITY_ORGS: [&[u8]; 2] = [
    b"XAMPP Toolbox (this computer only)",
    b"XAMPP Migrate (this computer only)",
];

/// What a recorded authority is about to be used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorityUse {
    /// Added to Windows' trust: every name limit must be local, names under
    /// it included.
    Trust,
    /// Removed from Windows' trust, or only compared: also accepts the
    /// one-word name limits (`nas`) that earlier versions issued, so those
    /// authorities can still be removed. Removing one of this tool's
    /// authorities can't harm anyone else's.
    Identify,
}

/// A DNS name limit acceptable for `purpose`. A limit stands for the name
/// and every name under it; an empty one stands for every name.
fn local_dns_limit(limit: &str, purpose: AuthorityUse) -> bool {
    let name = limit.trim_start_matches('.');
    if super::apache_conf::is_local_name(name) {
        return true;
    }
    purpose == AuthorityUse::Identify
        && !name.is_empty()
        && !name.contains('.')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Checks that `der` is an authority this tool could have made, before
/// Windows is asked to trust it or remove it: self-signed with this tool's
/// organization, a CA, and name-constrained (critically) to local names only.
/// To be trusted, it must have limits for DNS names, IPv4 and IPv6 addresses
/// alike: a kind of name without a limit isn't limited at all.
/// The certificate comes from a file in the work folder, which programs
/// running without elevation can rewrite: unchecked, they could get any root
/// trusted for every account, or have a real one (a company's) removed.
pub fn check_tool_authority(der: &[u8], purpose: AuthorityUse) -> Result<()> {
    let refuse = |why: &str| {
        Err(MigrateError::GateBlocked(format!(
            "the certificate recorded in local-https.json isn't a local authority made by this tool ({why}), so \
             Windows' trust was left alone. Set up Local HTTPS again"
        )))
    };
    let Some((SEQUENCE, cert, [])) = tlv(der) else {
        return refuse("not a certificate");
    };
    let Some(Some((SEQUENCE, tbs))) = children(cert).map(|c| c.first().copied()) else {
        return refuse("not a certificate");
    };
    let Some(fields) = children(tbs) else {
        return refuse("not a certificate");
    };
    // [0] version, serial, signature, issuer, validity, subject, key, ..., [3] extensions
    let fields: Vec<(u8, &[u8])> = if fields.first().is_some_and(|(t, _)| *t == 0xA0) {
        fields[1..].to_vec()
    } else {
        fields
    };
    if fields.len() < 6 {
        return refuse("not a certificate");
    }
    let (issuer, subject) = (fields[2], fields[4]);
    if issuer != subject
        || !AUTHORITY_ORGS
            .iter()
            .any(|org| subject.1.windows(org.len()).any(|w| w == *org))
    {
        return refuse("it wasn't issued by this tool");
    }
    let Some(extensions) = fields
        .iter()
        .find(|(t, _)| *t == 0xA3)
        .and_then(|(_, v)| tlv(v))
        .and_then(|(t, v, _)| (t == SEQUENCE).then_some(v))
        .and_then(children)
    else {
        return refuse("it has no extensions");
    };
    let mut is_ca = false;
    let mut constrained = false;
    let (mut dns, mut ipv4, mut ipv6) = (false, false, false);
    for (tag, extension) in extensions {
        let Some(parts) = children(extension).filter(|_| tag == SEQUENCE) else {
            return refuse("damaged extension");
        };
        let (oid, critical, value) = match parts.as_slice() {
            [(0x06, oid), (0x01, critical), (0x04, value)] => {
                (*oid, critical.first().is_some_and(|b| *b != 0), *value)
            }
            [(0x06, oid), (0x04, value)] => (*oid, false, *value),
            _ => return refuse("damaged extension"),
        };
        if oid == OID_BASIC_CONSTRAINTS {
            is_ca = matches!(tlv(value).and_then(|(t, v, _)| (t == SEQUENCE).then_some(v)).and_then(children).as_deref(),
                Some([(0x01, flag), ..]) if flag.first().is_some_and(|b| *b != 0));
        } else if oid == OID_NAME_CONSTRAINTS {
            if constrained {
                return refuse("damaged name limits");
            }
            if !critical {
                return refuse("its name limits aren't enforced");
            }
            let Some(Some(sections)) =
                tlv(value).and_then(|(t, v, _)| (t == SEQUENCE).then(|| children(v)))
            else {
                return refuse("damaged name limits");
            };
            let [(0xA0, permitted)] = sections.as_slice() else {
                return refuse("its name limits aren't only permitted names");
            };
            let Some(subtrees) = children(permitted).filter(|s| !s.is_empty()) else {
                return refuse("damaged name limits");
            };
            for (tag, subtree) in subtrees {
                let base = children(subtree)
                    .filter(|_| tag == SEQUENCE)
                    .and_then(|s| s.first().copied());
                let local = match base {
                    Some((0x82, name)) => {
                        dns = true;
                        std::str::from_utf8(name).is_ok_and(|d| local_dns_limit(d, purpose))
                    }
                    // Address then mask: a single loopback address.
                    Some((0x87, [a, b, c, d, 255, 255, 255, 255])) => {
                        ipv4 = true;
                        std::net::Ipv4Addr::new(*a, *b, *c, *d).is_loopback()
                    }
                    Some((0x87, ip)) if ip.len() == 32 && ip[16..].iter().all(|b| *b == 255) => {
                        ipv6 = true;
                        <[u8; 16]>::try_from(&ip[..16])
                            .is_ok_and(|a| std::net::Ipv6Addr::from(a).is_loopback())
                    }
                    _ => false,
                };
                if !local {
                    return refuse("it may sign certificates for names that aren't local");
                }
            }
            constrained = true;
        }
    }
    if !is_ca {
        return refuse("it isn't an authority");
    }
    if !constrained {
        return refuse("it isn't limited to local names");
    }
    // Removing an older authority that lacks a kind harms no one.
    if purpose == AuthorityUse::Trust && !(dns && ipv4 && ipv6) {
        return refuse(
            "its name limits don't cover DNS names, IPv4 and IPv6 addresses alike, so it could sign for any name \
             of a kind it doesn't limit",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Audit 2026-11-06: the authority to trust (or remove) is read from a
    /// user-writable file; only this tool's local-only authorities pass.
    #[test]
    fn only_this_tools_local_authorities_pass_the_check() {
        let names: Vec<String> = ["localhost", "*.site.test", "127.0.0.1", "::1", "nas.lan"]
            .into_iter()
            .map(String::from)
            .collect();
        let issued = issue(&names, "test").unwrap();
        check_tool_authority(&issued.ca_der, AuthorityUse::Trust).unwrap();
        check_tool_authority(&issued.ca_der, AuthorityUse::Identify).unwrap();

        let refused = |der: &[u8]| {
            check_tool_authority(der, AuthorityUse::Trust)
                .unwrap_err()
                .to_string()
        };
        assert!(refused(&[]).contains("not a certificate"));
        assert!(refused(b"\x30\x03\x02\x01\x01").contains("not a certificate"));
        let mut trailing = issued.ca_der.clone();
        trailing.push(0);
        assert!(refused(&trailing).contains("not a certificate"));

        // A real domain in the constraints: what an issue() call without
        // the local-name check would have produced.
        let public = issue(
            &["localhost".to_string(), "shop.com.au".to_string()],
            "test",
        )
        .unwrap();
        assert!(refused(&public.ca_der).contains("aren't local"));
        let public_ip = issue(&["8.8.8.8".to_string()], "test").unwrap();
        assert!(refused(&public_ip.ca_der).contains("aren't local"));

        // Someone else's root: an unconstrained self-signed CA.
        let key = KeyPair::generate().unwrap();
        let mut other = CertificateParams::default();
        let mut name = DistinguishedName::new();
        name.push(DnType::CommonName, "Example Corp Root");
        other.distinguished_name = name;
        other.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let other = other.self_signed(&key).unwrap();
        assert!(refused(other.der()).contains("wasn't issued by this tool"));

        // The same organization, but no name limits.
        let mut unconstrained = CertificateParams::default();
        let mut name = DistinguishedName::new();
        name.push(
            DnType::OrganizationName,
            "XAMPP Toolbox (this computer only)",
        );
        unconstrained.distinguished_name = name;
        unconstrained.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        let unconstrained = unconstrained.self_signed(&key).unwrap();
        assert!(refused(unconstrained.der()).contains("isn't limited to local names"));
    }

    /// A self-signed CA with this tool's organization and these name limits.
    fn by_tool_org(permitted: Vec<GeneralSubtree>) -> Vec<u8> {
        let key = KeyPair::generate().unwrap();
        let mut ca = CertificateParams::default();
        let mut name = DistinguishedName::new();
        name.push(
            DnType::OrganizationName,
            "XAMPP Toolbox (this computer only)",
        );
        ca.distinguished_name = name;
        ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        ca.name_constraints = Some(NameConstraints {
            permitted_subtrees: permitted,
            excluded_subtrees: Vec::new(),
        });
        ca.self_signed(&key).unwrap().der().to_vec()
    }

    fn loopback_ips() -> Vec<GeneralSubtree> {
        vec![
            GeneralSubtree::IpAddress(ip_constraint("127.0.0.1".parse().unwrap())),
            GeneralSubtree::IpAddress(ip_constraint("::1".parse().unwrap())),
        ]
    }

    /// Audit 2026-11-07: a name limit stands for every name under it, so a
    /// one-word limit (`com`) or an empty one made a planted authority pass
    /// as "local" while it could sign for whole public domains.
    #[test]
    fn a_planted_authority_limited_to_a_whole_domain_is_never_trusted() {
        let dns = |limit: &str| {
            let mut permitted = vec![GeneralSubtree::DnsName(limit.into())];
            permitted.extend(loopback_ips());
            by_tool_org(permitted)
        };
        for limit in ["com", "", ".", ".com", "au", "nas"] {
            let err = check_tool_authority(&dns(limit), AuthorityUse::Trust)
                .unwrap_err()
                .to_string();
            assert!(err.contains("aren't local"), "{limit:?}: {err}");
        }
        for limit in ["", ".", "com.au"] {
            assert!(
                check_tool_authority(&dns(limit), AuthorityUse::Identify).is_err(),
                "{limit:?}"
            );
        }
        // An authority an earlier version issued for a one-word name can
        // still be identified (to be removed), but not trusted again.
        let older = issue(&["localhost".to_string(), "nas".to_string()], "older").unwrap();
        check_tool_authority(&older.ca_der, AuthorityUse::Identify).unwrap();
        assert!(check_tool_authority(&older.ca_der, AuthorityUse::Trust).is_err());
        check_tool_authority(&dns("lan"), AuthorityUse::Trust).unwrap();
    }

    /// Audit 2026-11-07 (HTTPS7-3): RFC 5280 applies name limits per kind of
    /// name, so an authority limited only to loopback addresses may sign for
    /// any DNS name (and one limited only to DNS names, for any address).
    #[test]
    fn an_authority_limited_in_only_some_kinds_of_name_is_never_trusted() {
        let localhost = || GeneralSubtree::DnsName("localhost".into());
        let [v4, v6] = <[GeneralSubtree; 2]>::try_from(loopback_ips()).unwrap();
        for (what, permitted) in [
            ("IP only", loopback_ips()),
            ("IPv4 only", vec![v4.clone()]),
            ("DNS only", vec![localhost()]),
            ("DNS and IPv4", vec![localhost(), v4.clone()]),
            ("DNS and IPv6", vec![localhost(), v6.clone()]),
        ] {
            let err = check_tool_authority(&by_tool_org(permitted.clone()), AuthorityUse::Trust)
                .unwrap_err()
                .to_string();
            assert!(err.contains("alike"), "{what}: {err}");
            // Still removable, should one be in Windows' trust already
            // (earlier versions issued DNS-only or IP-only authorities).
            check_tool_authority(&by_tool_org(permitted), AuthorityUse::Identify).unwrap();
        }
        check_tool_authority(&by_tool_org(vec![localhost(), v4, v6]), AuthorityUse::Trust).unwrap();
    }

    /// This tool's own authorities carry every kind of limit, whichever
    /// names were chosen, so they can always be trusted.
    #[test]
    fn issued_authorities_are_limited_in_every_kind_of_name() {
        for names in [
            vec!["127.0.0.1"],
            vec!["::1"],
            vec!["shop.test"],
            vec!["localhost", "127.0.0.1", "::1"],
            vec!["*.site.test", "127.0.0.1"],
        ] {
            let names: Vec<String> = names.into_iter().map(String::from).collect();
            let issued = issue(&names, "test").unwrap();
            check_tool_authority(&issued.ca_der, AuthorityUse::Trust)
                .unwrap_or_else(|e| panic!("{names:?}: {e}"));
        }
    }

    #[test]
    fn issues_a_constrained_authority_and_a_server_certificate() {
        let names: Vec<String> = [
            "localhost",
            "*.site.test",
            "site.test",
            "other.test",
            "127.0.0.1",
            "::1",
        ]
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
        let at = der
            .windows(oid.len())
            .position(|w| w == oid)
            .expect("name constraints present");
        assert_eq!(&der[at + 5..at + 8], &[0x01, 0x01, 0xFF], "critical");
        // "site.test" appears once as a constraint though two names use it.
        let constraints = &der[at..];
        assert_eq!(
            constraints
                .windows(9)
                .filter(|w| *w == b"site.test")
                .count(),
            1
        );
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
