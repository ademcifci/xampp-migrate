use md5::{Digest, Md5};
use sha2::Sha256;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

/// A freshly downloaded archive can be briefly locked by antivirus or an
/// indexer right after the writer closes it; wait that out instead of
/// failing the whole stage on a transient access-denied.
fn open_with_retry(path: &Path) -> std::io::Result<File> {
    crate::component_swap::retry_io_value(crate::component_swap::FILE_LOCK_TIMEOUT, || {
        File::open(path)
    })
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let file = open_with_retry(path)?;
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// MD5 is only ever used here as a sanity cross-check against the MD5 a
/// third-party file listing (e.g. SourceForge's RSS feed) publishes for a
/// file we are about to trust — never as the actual integrity guarantee.
/// SHA256 (above) remains the real trust anchor pinned into
/// `known-releases.json`.
pub fn md5_file(path: &Path) -> std::io::Result<String> {
    let file = open_with_retry(path)?;
    let mut reader = BufReader::new(file);
    let mut hasher = Md5::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn sha256_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}
