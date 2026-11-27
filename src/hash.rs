use md5::{Digest, Md5};
use sha2::{Sha256, Sha512};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

/// A freshly downloaded archive can be briefly locked by antivirus or an
/// indexer right after the writer closes it; wait that out instead of
/// failing the whole stage on a transient access-denied. Retries the whole
/// open-and-read, not just the open: a scan-on-read antivirus can deny a
/// `read()` on a handle that opened fine, part way through a multi-hundred
/// megabyte archive, and a partial hash can't be resumed — only restarted.
fn hash_file_with_retry<D: Digest>(path: &Path) -> std::io::Result<String> {
    crate::component_swap::retry_io_value(crate::component_swap::FILE_LOCK_TIMEOUT, || {
        let file = File::open(path)?;
        let mut reader = BufReader::new(file);
        let mut hasher = D::new();
        let mut buffer = vec![0u8; 1024 * 1024];
        loop {
            let n = reader.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        Ok(hex::encode(hasher.finalize()))
    })
}

/// SHA-512, for components whose publisher only gives that (Apache Tomcat).
pub fn sha512_file(path: &Path) -> std::io::Result<String> {
    hash_file_with_retry::<Sha512>(path)
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    hash_file_with_retry::<Sha256>(path)
}

/// MD5 is only ever used here as a sanity cross-check against the MD5 a
/// third-party file listing (e.g. SourceForge's RSS feed) publishes for a
/// file we are about to trust — never as the actual integrity guarantee.
/// SHA256 (above) remains the real trust anchor pinned into
/// `known-releases.json`.
pub fn md5_file(path: &Path) -> std::io::Result<String> {
    hash_file_with_retry::<Md5>(path)
}

pub fn sha256_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}
