#[derive(Clone, Copy)]
pub(super) enum Kind {
    String,
    List,
}
const BYTES: usize = 64 * 1024;

// Both registry views must agree when both contain a value. Never turn an
// unreadable/malformed view into an apparently missing override.
pub(super) fn read(path: &str, name: &str, kind: Kind) -> Result<Option<Vec<String>>, ()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
        use windows_sys::Win32::System::Registry::{KEY_WOW64_32KEY, KEY_WOW64_64KEY};
        let first = read_view(HKEY_LOCAL_MACHINE, path, name, kind, KEY_WOW64_64KEY)?;
        let second = read_view(HKEY_LOCAL_MACHINE, path, name, kind, KEY_WOW64_32KEY)?;
        agree(first, second)
    }
    #[cfg(not(windows))]
    {
        let _ = (path, name, kind);
        Err(())
    }
}

fn agree(
    first: Option<Vec<String>>,
    second: Option<Vec<String>>,
) -> Result<Option<Vec<String>>, ()> {
    match (first, second) {
        (Some(a), Some(b)) if a != b => Err(()),
        (Some(a), _) | (_, Some(a)) => Ok(Some(a)),
        _ => Ok(None),
    }
}

#[cfg(windows)]
fn read_view(
    root: windows_sys::Win32::System::Registry::HKEY,
    path: &str,
    name: &str,
    kind: Kind,
    view: u32,
) -> Result<Option<Vec<String>>, ()> {
    use windows_sys::Win32::System::Registry::*;
    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }
    let path: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let mut key = std::ptr::null_mut();
    let status = unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, KEY_QUERY_VALUE | view, &mut key) };
    if status == 2 || status == 3 {
        return Ok(None);
    }
    if status != 0 {
        return Err(());
    }
    let key = Key(key);
    let mut bytes = 0;
    let mut actual = 0;
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            std::ptr::null(),
            &mut actual,
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    if status == 2 {
        return Ok(None);
    }
    if status != 0 || bytes as usize > BYTES {
        return Err(());
    }
    let mut data = vec![0u8; bytes as usize];
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            std::ptr::null(),
            &mut actual,
            data.as_mut_ptr(),
            &mut bytes,
        )
    };
    let expected = match kind {
        Kind::String => REG_SZ,
        Kind::List => REG_MULTI_SZ,
    };
    if status != 0 || actual != expected || bytes as usize > data.len() {
        return Err(());
    }
    decode(&data[..bytes as usize], kind).map(Some)
}

fn decode(bytes: &[u8], kind: Kind) -> Result<Vec<String>, ()> {
    if bytes.len() > BYTES || !bytes.len().is_multiple_of(2) {
        return Err(());
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    if units.last() != Some(&0) {
        return Err(());
    }
    match kind {
        Kind::String => {
            let value = &units[..units.len() - 1];
            if value.contains(&0) {
                return Err(());
            }
            Ok(vec![String::from_utf16(value).map_err(|_| ())?])
        }
        Kind::List => {
            if units.len() < 2 || units[units.len() - 2] != 0 {
                return Err(());
            }
            let body = &units[..units.len() - 2];
            if body.is_empty() {
                return Ok(Vec::new());
            }
            let mut result = Vec::new();
            for value in body.split(|unit| *unit == 0) {
                if value.is_empty() {
                    return Err(());
                }
                if result.len() == 256 {
                    return Err(());
                }
                result.push(String::from_utf16(value).map_err(|_| ())?);
            }
            Ok(result)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bytes(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }
    #[test]
    fn registry_text_requires_strict_terminated_utf16_and_bounded_lists() {
        assert_eq!(
            decode(&bytes("-f\0C:/config file.conf\0\0"), Kind::List).unwrap(),
            ["-f", "C:/config file.conf"]
        );
        assert!(decode(&bytes("\0\0"), Kind::List).unwrap().is_empty());
        assert_eq!(
            decode(&bytes("literal\0"), Kind::String).unwrap(),
            ["literal"]
        );
        for text in ["", "-f", "-f\0", "-f\0\0hidden\0\0", "\0hidden\0\0"] {
            assert!(decode(&bytes(text), Kind::List).is_err());
        }
        assert!(decode(&[0x00, 0xd8, 0, 0, 0, 0], Kind::List).is_err());
        assert!(decode(&[1, 0, 0], Kind::String).is_err());
        assert!(decode(&bytes("one\0hidden\0"), Kind::String).is_err());
        assert!(decode(&bytes(&format!("{}\0", "x\0".repeat(257))), Kind::List).is_err());
        assert!(decode(&vec![0; BYTES + 2], Kind::List).is_err());
    }
    #[test]
    fn registry_views_must_agree_instead_of_hiding_an_override() {
        let first = Some(vec!["-f".into(), "C:/one.conf".into()]);
        assert_eq!(agree(first.clone(), first.clone()).unwrap(), first);
        assert_eq!(agree(None, first.clone()).unwrap(), first);
        assert!(agree(first, Some(vec!["-f".into(), "C:/two.conf".into()])).is_err());
        assert!(agree(Some(vec![]), Some(vec!["hidden".into()])).is_err());
        assert_eq!(agree(None, None).unwrap(), None);
    }

    #[cfg(windows)]
    #[test]
    fn native_registry_reads_private_fixture_values_without_type_or_size_fallback() {
        use windows_sys::Win32::System::Registry::*;
        struct Fixture {
            key: HKEY,
            path: Vec<u16>,
        }
        impl Drop for Fixture {
            fn drop(&mut self) {
                unsafe {
                    RegCloseKey(self.key);
                    RegDeleteTreeW(HKEY_CURRENT_USER, self.path.as_ptr());
                }
            }
        }
        let path = format!(
            r"Software\XAMPPToolboxQualification-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        );
        let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        let mut key = std::ptr::null_mut();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_READ | KEY_WRITE | KEY_WOW64_64KEY,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(
            status, 0,
            "create private registry qualification fixture: {status}"
        );
        let fixture = Fixture { key, path: wide };
        let name: Vec<u16> = "Value".encode_utf16().chain(Some(0)).collect();
        let set = |kind, data: &[u8]| {
            assert_eq!(
                unsafe {
                    RegSetValueExW(
                        fixture.key,
                        name.as_ptr(),
                        0,
                        kind,
                        data.as_ptr(),
                        data.len() as u32,
                    )
                },
                0
            );
        };
        assert_eq!(
            read_view(
                HKEY_CURRENT_USER,
                &path,
                "Value",
                Kind::List,
                KEY_WOW64_64KEY
            ),
            Ok(None)
        );
        set(REG_MULTI_SZ, &bytes("-f\0C:/fixture config.conf\0\0"));
        assert_eq!(
            read_view(
                HKEY_CURRENT_USER,
                &path,
                "Value",
                Kind::List,
                KEY_WOW64_64KEY
            )
            .unwrap()
            .unwrap(),
            ["-f", "C:/fixture config.conf"]
        );
        assert!(read_view(
            HKEY_CURRENT_USER,
            &path,
            "Value",
            Kind::String,
            KEY_WOW64_64KEY
        )
        .is_err());
        set(REG_SZ, &bytes("literal\0"));
        assert_eq!(
            read_view(
                HKEY_CURRENT_USER,
                &path,
                "Value",
                Kind::String,
                KEY_WOW64_64KEY
            )
            .unwrap()
            .unwrap(),
            ["literal"]
        );
        set(REG_EXPAND_SZ, &bytes("%USERPROFILE%\0"));
        assert!(read_view(
            HKEY_CURRENT_USER,
            &path,
            "Value",
            Kind::String,
            KEY_WOW64_64KEY
        )
        .is_err());
        set(REG_MULTI_SZ, &vec![0; BYTES + 2]);
        assert!(read_view(
            HKEY_CURRENT_USER,
            &path,
            "Value",
            Kind::List,
            KEY_WOW64_64KEY
        )
        .is_err());
        set(REG_MULTI_SZ, &[0, 0xd8, 0, 0, 0, 0]);
        assert!(read_view(
            HKEY_CURRENT_USER,
            &path,
            "Value",
            Kind::List,
            KEY_WOW64_64KEY
        )
        .is_err());
        drop(fixture);
        assert_eq!(
            read_view(
                HKEY_CURRENT_USER,
                &path,
                "Value",
                Kind::List,
                KEY_WOW64_64KEY
            ),
            Ok(None)
        );
    }
}
