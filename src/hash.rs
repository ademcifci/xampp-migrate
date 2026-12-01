use md5::{Digest, Md5};
use sha2::{Sha256, Sha512};
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// A freshly downloaded archive can be briefly locked by antivirus or an
/// indexer right after the writer closes it; wait that out instead of
/// failing the whole stage on a transient access-denied. Retries the whole
/// open-and-read, not just the open: a scan-on-read antivirus can deny a
/// `read()` on a handle that opened fine, part way through a multi-hundred
/// megabyte archive, and a partial hash can't be resumed — only restarted.
fn hash_file_with_retry<D: Digest>(path: &Path) -> std::io::Result<String> {
    crate::component_swap::retry_io_value(crate::component_swap::FILE_LOCK_TIMEOUT, || {
        let mut file = File::open(path)?;
        let mut hasher = D::new();
        // Small on purpose: a fresh 1 MiB zeroed buffer per file dominated
        // trees of many small files.
        let mut buffer = [0u8; 256 * 1024];
        loop {
            let n = file.read(&mut buffer)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_hashes_match_in_memory_digests_across_buffer_boundaries() {
        let dir = std::env::temp_dir().join(format!("hash-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (i, len) in [0usize, 1, 256 * 1024, 256 * 1024 + 1, 3 * 1024 * 1024 + 7]
            .into_iter()
            .enumerate()
        {
            let data: Vec<u8> = (0..len).map(|n| (n * 31 % 251) as u8).collect();
            let path = dir.join(format!("f{i}"));
            std::fs::write(&path, &data).unwrap();
            assert_eq!(
                sha256_file(&path).unwrap(),
                sha256_bytes(&data),
                "sha256 {len}"
            );
            assert_eq!(
                sha512_file(&path).unwrap(),
                hex::encode(Sha512::digest(&data)),
                "sha512 {len}"
            );
            assert_eq!(
                md5_file(&path).unwrap(),
                hex::encode(Md5::digest(&data)),
                "md5 {len}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
