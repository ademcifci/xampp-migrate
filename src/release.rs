use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XamppRelease {
    pub version: &'static str,
    pub zip_name: &'static str,
    pub download_url: &'static str,
    pub expected_sha256: &'static str,
}

/// `expected_sha256` was recorded by hand and apachefriends.org only
/// publishes MD5/SHA1 for this build, so there's no authoritative SHA256 to
/// diff it against. `stage` fails safe either way (refuses to extract on a
/// mismatch), but re-verify this once against a fresh download — e.g.
/// `Get-FileHash -Algorithm SHA256 .\xampp-windows-x64-8.2.12-0-VS16.zip` —
/// before relying on it.
pub fn release_8_2_12() -> XamppRelease {
    XamppRelease {
        version: "8.2.12",
        zip_name: "xampp-windows-x64-8.2.12-0-VS16.zip",
        download_url:
            "https://downloads.sourceforge.net/project/xampp/XAMPP%20Windows/8.2.12/xampp-windows-x64-8.2.12-0-VS16.zip",
        expected_sha256: "5F925BDB474D1DAEC61461CE76649B2464E446F95342254248369A3043066108",
    }
}

pub fn by_version(version: &str) -> Option<XamppRelease> {
    match version {
        "8.2.12" => Some(release_8_2_12()),
        _ => None,
    }
}

/// ZIP local file header magic: PK\x03\x04, PK\x05\x06 (empty), PK\x07\x08 (spanned).
pub fn is_zip_magic(header: &[u8]) -> bool {
    if header.len() < 4 {
        return false;
    }
    header[0] == 0x50
        && header[1] == 0x4B
        && matches!(header[2], 0x03 | 0x05 | 0x07)
}

#[cfg(test)]
mod tests {
    use super::is_zip_magic;

    #[test]
    fn zip_magic() {
        assert!(is_zip_magic(&[0x50, 0x4B, 0x03, 0x04]));
        assert!(!is_zip_magic(&[0x00, 0x00, 0x00, 0x00]));
    }
}
