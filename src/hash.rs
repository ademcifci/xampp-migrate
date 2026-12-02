use md5::{Digest, Md5};
use sha2::{Sha256, Sha512};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[doc(hidden)]
pub mod diagnostic;

#[derive(Debug, Default, Clone, serde::Serialize)]
pub(crate) struct ReadTimings {
    pub metadata_seconds: f64,
    pub open_seconds: f64,
    pub read_seconds: f64,
    pub digest_seconds: f64,
    pub bytes_read: u64,
}

/// A freshly downloaded archive can be briefly locked by antivirus or an
/// indexer right after the writer closes it; wait that out instead of
/// failing the whole stage on a transient access-denied. Retries the whole
/// open-and-read, not just the open: a scan-on-read antivirus can deny a
/// `read()` on a handle that opened fine, part way through a multi-hundred
/// megabyte archive, and a partial hash can't be resumed — only restarted.
fn hash_file_with_retry<D: Digest>(path: &Path) -> std::io::Result<String> {
    hash_file::<D, false>(path, None).map(|(digest, _)| digest)
}

fn hash_file<D: Digest, const PROFILE: bool>(
    path: &Path,
    stop: Option<&AtomicBool>,
) -> std::io::Result<(String, ReadTimings)> {
    let mut timings = ReadTimings::default();
    let elapsed = |start: Option<Instant>| {
        start
            .map(|t| t.elapsed())
            .unwrap_or(Duration::ZERO)
            .as_secs_f64()
    };
    crate::component_swap::retry_io_value(crate::component_swap::FILE_LOCK_TIMEOUT, || {
        let check = || {
            if stop.is_some() {
                crate::jobs::check_cancelled().map_err(std::io::Error::other)?;
            }
            if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return Err(std::io::Error::other(
                    "hash scan stopped after another failure",
                ));
            }
            Ok(())
        };
        check()?;
        let opened = PROFILE.then(Instant::now);
        let mut file = File::open(path)?;
        timings.open_seconds += elapsed(opened);
        let mut hasher = D::new();
        let mut bytes_this_attempt = 0u64;
        // Small on purpose: a fresh 1 MiB zeroed buffer per file dominated
        // trees of many small files.
        let mut buffer = [0u8; 256 * 1024];
        loop {
            check()?;
            let reading = PROFILE.then(Instant::now);
            let n = file.read(&mut buffer)?;
            timings.read_seconds += elapsed(reading);
            if n == 0 {
                break;
            }
            timings.bytes_read += n as u64;
            bytes_this_attempt += n as u64;
            if PROFILE && bytes_this_attempt > 16 * 1024 * 1024 {
                return Err(std::io::Error::other(
                    "diagnostic file grew beyond the 16 MiB sample limit",
                ));
            }
            let digesting = PROFILE.then(Instant::now);
            hasher.update(&buffer[..n]);
            timings.digest_seconds += elapsed(digesting);
        }
        let digesting = PROFILE.then(Instant::now);
        let digest = hex::encode(hasher.finalize());
        timings.digest_seconds += elapsed(digesting);
        Ok(digest)
    })
    .map(|digest| (digest, timings))
}

pub(crate) fn scan_sha256(
    path: &Path,
    stop: &AtomicBool,
    profile: bool,
) -> std::io::Result<(String, ReadTimings)> {
    if profile {
        hash_file::<Sha256, true>(path, Some(stop))
    } else {
        hash_file::<Sha256, false>(path, Some(stop))
    }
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
