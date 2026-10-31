//! Credential-free phpMyAdmin test instances. Copies programs and a verified
//! original release, never the source's data, credentials, sites or services.
use super::{artifact, inventory, web_check};
use crate::{MigrateError, Result};
use std::path::Path;

pub fn create(
    source: &Path,
    destination: &Path,
    work: &Path,
    port: u16,
    db_port: u16,
) -> Result<crate::php_update::test_instance::TestInstance> {
    if !crate::discover::is_probable_xampp(source) {
        return Err(MigrateError::InstallNotFound(source.display().to_string()));
    }
    if destination.exists() {
        return Err(MigrateError::GateBlocked(
            "choose a new destination for the phpMyAdmin test instance".into(),
        ));
    }
    crate::safety_io::separate(source, destination)?;
    crate::safety_io::separate(work, destination)?;
    crate::safety_io::separate(source, work)?;
    if port < 1024
        || db_port < 1024
        || port == db_port
        || db_port == crate::production_endpoints::parse_mariadb_endpoint(source).port
        || crate::production_endpoints::parse_apache_listen_endpoints(source)
            .iter()
            .any(|e| e.port == port || e.port == db_port)
    {
        return Err(MigrateError::GateBlocked("test HTTP/database ports must be unprivileged and separate from the source installation's ports".into()));
    }
    crate::ports::assert_ports_free(&[port, db_port]).map_err(MigrateError::GateBlocked)?;
    let version = inventory::installed_version(source).ok_or_else(|| {
        MigrateError::GateBlocked("the source has no recognized phpMyAdmin release".into())
    })?;
    let baseline = artifact::baseline(work, &version, false)?;
    std::fs::create_dir_all(destination.join("apache/logs"))?;
    for folder in ["bin", "modules"] {
        crate::php_update::prepare::copy_tree(
            &source.join("apache").join(folder),
            &destination.join("apache").join(folder),
        )?;
    }
    std::fs::create_dir_all(destination.join("apache/conf"))?;
    std::fs::copy(
        source.join("apache/conf/mime.types"),
        destination.join("apache/conf/mime.types"),
    )?;
    crate::php_update::prepare::copy_tree(&source.join("php"), &destination.join("php"))?;
    for folder in ["htdocs", "mysql/bin", "tmp", "logs"] {
        std::fs::create_dir_all(destination.join(folder))?;
    }
    std::fs::write(
        destination.join("htdocs/index.php"),
        "<?php echo 'Isolated phpMyAdmin test instance';",
    )?;
    let ini = std::fs::read_to_string(source.join("php/php.ini"))?;
    let extensions = crate::php_update::prepare::enabled_extensions(&ini);
    std::fs::write(
        destination.join("php/php.ini"),
        web_check::isolated_ini(&destination.join("php"), destination, &extensions),
    )?;
    std::fs::write(
        destination.join("mysql/bin/my.ini"),
        format!("[mysqld]\nport={db_port}\nbind-address=127.0.0.1\n"),
    )?;
    crate::component_swap::copy_verified(
        &baseline.extracted_dir,
        &destination.join("phpMyAdmin"),
        &crate::file_inventory::FileInventory::capture(&baseline.extracted_dir)?,
    )?;
    let config = format!("<?php\n$cfg['blowfish_secret']='{}';\n$cfg['Servers'][1]['host']='127.0.0.1';\n$cfg['Servers'][1]['port']={db_port};\n$cfg['Servers'][1]['auth_type']='cookie';\n$cfg['Servers'][1]['AllowNoPassword']=true;\n$cfg['ZeroConf']=false;\n", hex::encode(rand::random::<[u8;16]>()));
    std::fs::write(destination.join("phpMyAdmin/config.inc.php"), config)?;
    let fwd = |p: &Path| p.to_string_lossy().replace('\\', "/");
    let apache = destination.join("apache");
    let php = destination.join("php");
    let files: Vec<_> = extensions
        .iter()
        .map(|e| crate::php_update::prepare::extension_file_name(e))
        .collect();
    let preload: Vec<_> =
        crate::php_update::prepare::shared_dlls(&apache.join("bin"), &php, &files)
            .into_iter()
            .filter(|d| d.preload)
            .map(|d| d.name)
            .collect();
    let conf = crate::php_update::prepare::test_httpd_conf(&apache, &php, &apache, port, &preload)
        .replace(
            &fwd(&apache.join("htdocs")),
            &fwd(&destination.join("htdocs")),
        )
        .replace(
            &format!("PHPINIDir \"{}\"", fwd(&apache)),
            &format!("PHPINIDir \"{}\"", fwd(&php)),
        );
    std::fs::write(apache.join("conf/httpd.conf"), format!("{conf}\nLoadModule alias_module \"{}\"\nAlias /phpmyadmin \"{}/\"\n<Directory \"{}\">\nRequire all granted\nAllowOverride None\n</Directory>\n", fwd(&apache.join("modules/mod_alias.so")), fwd(&destination.join("phpMyAdmin")), fwd(&destination.join("phpMyAdmin"))))?;
    let instance = crate::php_update::test_instance::TestInstance {
        source: source.to_owned(),
        port,
        ssl_port: None,
        created_at: chrono::Utc::now(),
    };
    crate::safety_io::atomic_write(
        &destination.join(crate::php_update::test_instance::MARKER_FILE),
        &serde_json::to_vec_pretty(&instance)?,
    )?;
    Ok(instance)
}
