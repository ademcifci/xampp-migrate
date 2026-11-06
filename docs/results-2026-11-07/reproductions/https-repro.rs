use std::{cell::Cell, path::{Path, PathBuf}, sync::Arc};
use rcgen::{BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType, ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, KeyPair, KeyUsagePurpose, NameConstraints};
use xampp_toolbox::{local_config, local_https::cert::{check_tool_authority, AuthorityUse}, php_update::test_instance::ApacheControl, Result};
use rustls::client::danger::ServerCertVerifier;

struct FakeApache { work: PathBuf, stopped: Cell<bool> }
impl ApacheControl for FakeApache {
    fn running(&self) -> Result<bool> { Ok(!self.stopped.get()) }
    fn config_test(&self) -> Result<()> { Ok(()) }
    fn describe(&self) -> String { "audit fixture; no real service".into() }
    fn stop(&self) -> Result<()> {
        self.stopped.set(true);
        println!("rollback pending at fake stop: {}", local_config::pending(&self.work));
        assert!(!local_config::pending(&self.work));
        panic!("simulated interruption immediately after fake stop")
    }
    fn start(&self) -> Result<()> { self.stopped.set(false); Ok(()) }
}

fn main() {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::default();
    let mut name = DistinguishedName::new();
    name.push(DnType::OrganizationName, "XAMPP Toolbox (this computer only)");
    ca.distinguished_name = name;
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca.name_constraints = Some(NameConstraints {
        permitted_subtrees: vec![GeneralSubtree::IpAddress(CidrSubnet::V4([127,0,0,1], [255;4]))],
        excluded_subtrees: Vec::new(),
    });
    let ca = ca.self_signed(&ca_key).unwrap();
    let accepted = check_tool_authority(ca.der(), AuthorityUse::Trust);
    println!("IP-only CA accepted by Toolbox: {accepted:?}");
    assert!(accepted.is_ok());
    let leaf_key = KeyPair::generate().unwrap();
    let mut leaf = CertificateParams::new(vec!["public-example.com".to_string()]).unwrap();
    leaf.is_ca = IsCa::ExplicitNoCa;
    leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let leaf = leaf.signed_by(&leaf_key, &ca, &ca_key).unwrap();
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(rustls::pki_types::CertificateDer::from(ca.der().to_vec())).unwrap();
    let verifier = rustls::client::WebPkiServerVerifier::builder(Arc::new(roots)).build().unwrap();
    let public_leaf = verifier.verify_server_cert(
        &rustls::pki_types::CertificateDer::from(leaf.der().to_vec()), &[],
        &rustls::pki_types::ServerName::try_from("public-example.com").unwrap(), &[],
        rustls::pki_types::UnixTime::now(),
    );
    println!("offline TLS verification of public DNS leaf: {public_leaf:?}");
    assert!(public_leaf.is_ok());

    let base = Path::new(".local-work/audit-2026-11-07/https-fixture");
    let root = base.join("xampp");
    let work = base.join("work");
    let hosts = base.join("unused-hosts");
    std::fs::create_dir_all(root.join("apache/conf")).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(root.join("apache/conf/httpd.conf"), "audit fixture config").unwrap();
    let fake = FakeApache { work: work.clone(), stopped: Cell::new(false) };
    let transaction = local_config::Transaction::begin_without_hosts(&root, &work, &hosts, &fake).unwrap();
    assert!(local_config::pending(&work));
    let original_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| transaction.rollback(&fake)));
    std::panic::set_hook(original_hook);
    assert!(interrupted.is_err());
    println!("after simulated interruption: fake stopped={}, pending={}", fake.stopped.get(), local_config::pending(&work));
    assert!(fake.stopped.get() && !local_config::pending(&work));
}
