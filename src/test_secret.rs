//! Only the disposable server's generated credential is stored here.
//! Production credentials remain session-only. DPAPI binds ciphertext to
//! the Windows user; a different account must rebuild disposable state.
use std::path::Path;

fn path(work: &Path) -> std::path::PathBuf {
    work.join("isolated-mariadb").join("admin.dpapi")
}

pub fn create(work: &Path) -> crate::Result<()> {
    use rand::{distributions::Alphanumeric, Rng};
    let secret: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(48)
        .map(char::from)
        .collect();
    let encrypted = protect(secret.as_bytes(), true)?;
    crate::safety_io::atomic_write(&path(work), &encrypted)?;
    Ok(())
}

pub fn load(work: &Path) -> crate::Result<String> {
    let encrypted = std::fs::read(path(work)).map_err(|_| {
        crate::MigrateError::GateBlocked(
            "isolated database credential missing; rebuild the disposable test database".into(),
        )
    })?;
    String::from_utf8(protect(&encrypted, false)?)
        .map_err(|_| crate::MigrateError::Other("invalid isolated credential".into()))
}

#[cfg(windows)]
fn protect(bytes: &[u8], encrypt: bool) -> crate::Result<Vec<u8>> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes
            .len()
            .try_into()
            .map_err(|_| crate::MigrateError::Other("secret too long".into()))?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: DPAPI reads the borrowed input and allocates output with
    // LocalAlloc; output is copied before freeing with LocalFree.
    let ok = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err(crate::MigrateError::GateBlocked("Windows could not protect/unprotect the isolated credential; use the owning account or rebuild disposable test state".into()));
    }
    let result =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData.cast());
    }
    Ok(result)
}

#[cfg(not(windows))]
fn protect(_bytes: &[u8], _encrypt: bool) -> crate::Result<Vec<u8>> {
    Err(crate::MigrateError::GateBlocked(
        "isolated credential storage requires Windows DPAPI".into(),
    ))
}
