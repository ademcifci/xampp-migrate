//! Telling Windows to trust the local authority, and forgetting it again
//! (plan §3). Uses the system certificate stores directly, the same ones
//! `certmgr.msc` shows.

use serde::{Deserialize, Serialize};

use crate::error::{MigrateError, Result};

/// Whose browsers trust the certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustScope {
    /// Current user's Trusted Root. No administrator rights; Windows asks
    /// the user to confirm adding (and removing) it.
    CurrentUser,
    /// Every account on the computer. Needs administrator rights.
    AllUsers,
}

impl TrustScope {
    pub fn describe(self) -> &'static str {
        match self {
            TrustScope::CurrentUser => "your Windows account",
            TrustScope::AllUsers => "every account on this computer",
        }
    }
}

/// Trusted Root ("Root"), or another store for tests.
pub const ROOT_STORE: &str = "Root";

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Security::Cryptography::{
        CertAddEncodedCertificateToStore, CertCloseStore, CertDeleteCertificateFromStore,
        CertDuplicateCertificateContext, CertEnumCertificatesInStore, CertOpenStore, CERT_CONTEXT,
        CERT_STORE_ADD_REPLACE_EXISTING, CERT_STORE_PROV_SYSTEM_W, CERT_SYSTEM_STORE_CURRENT_USER,
        CERT_SYSTEM_STORE_LOCAL_MACHINE, HCERTSTORE, X509_ASN_ENCODING,
    };

    struct Store(HCERTSTORE);

    impl Drop for Store {
        fn drop(&mut self) {
            // SAFETY: the handle came from CertOpenStore and is closed once.
            unsafe { CertCloseStore(self.0, 0) };
        }
    }

    fn open(scope: TrustScope, name: &str) -> Result<Store> {
        open_with(scope, name, 0)
    }

    /// For looking only: a read-only handle, which the computer-wide store
    /// grants without administrator rights.
    fn open_read_only(scope: TrustScope, name: &str) -> Result<Store> {
        const CERT_STORE_READONLY_FLAG: u32 = 0x0000_8000;
        open_with(scope, name, CERT_STORE_READONLY_FLAG)
    }

    fn open_with(scope: TrustScope, name: &str, flags: u32) -> Result<Store> {
        let location = match scope {
            TrustScope::CurrentUser => CERT_SYSTEM_STORE_CURRENT_USER,
            TrustScope::AllUsers => CERT_SYSTEM_STORE_LOCAL_MACHINE,
        };
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `wide` is NUL-terminated and outlives the call.
        let handle = unsafe {
            CertOpenStore(
                CERT_STORE_PROV_SYSTEM_W,
                0,
                0,
                location | flags,
                wide.as_ptr().cast(),
            )
        };
        if handle.is_null() {
            let e = std::io::Error::last_os_error();
            return Err(MigrateError::Other(match scope {
                TrustScope::AllUsers => format!(
                    "couldn't open the computer's {name} certificate store ({e}); trusting it for every \
                     account needs administrator rights"
                ),
                TrustScope::CurrentUser => format!("couldn't open your {name} certificate store: {e}"),
            }));
        }
        Ok(Store(handle))
    }

    /// The certificate in `store` whose encoding equals `der`, duplicated
    /// (the caller frees it).
    fn find(store: &Store, der: &[u8]) -> Option<*mut CERT_CONTEXT> {
        let mut ctx: *mut CERT_CONTEXT = std::ptr::null_mut();
        loop {
            // SAFETY: `ctx` is null or the previous context from this
            // enumeration, which the call frees.
            ctx = unsafe { CertEnumCertificatesInStore(store.0, ctx) };
            if ctx.is_null() {
                return None;
            }
            // SAFETY: a non-null context from the store; its encoded bytes
            // are valid for `cbCertEncoded` while it lives.
            let encoded = unsafe {
                std::slice::from_raw_parts((*ctx).pbCertEncoded, (*ctx).cbCertEncoded as usize)
            };
            if encoded == der {
                // SAFETY: duplicate before the enumeration would free it;
                // freeing `ctx` ends the enumeration.
                let dup = unsafe { CertDuplicateCertificateContext(ctx) };
                unsafe {
                    windows_sys::Win32::Security::Cryptography::CertFreeCertificateContext(ctx)
                };
                return Some(dup);
            }
        }
    }

    pub fn add(scope: TrustScope, name: &str, der: &[u8]) -> Result<()> {
        let store = open(scope, name)?;
        // SAFETY: `der` is valid for its length; no context is returned.
        let ok = unsafe {
            CertAddEncodedCertificateToStore(
                store.0,
                X509_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
                CERT_STORE_ADD_REPLACE_EXISTING,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let e = std::io::Error::last_os_error();
            // ERROR_CANCELLED: the person said No in Windows' dialog.
            return Err(MigrateError::GateBlocked(
                if e.raw_os_error() == Some(1223) {
                    "Windows asked whether to trust the certificate and the answer was No".into()
                } else {
                    format!("couldn't add the certificate to the {name} store: {e}")
                },
            ));
        }
        Ok(())
    }

    /// Err when the store can't be opened: unknown, never "not trusted".
    pub fn contains(scope: TrustScope, name: &str, der: &[u8]) -> Result<bool> {
        let store = open_read_only(scope, name)?;
        Ok(match find(&store, der) {
            Some(ctx) => {
                // SAFETY: a duplicated context from `find`.
                unsafe {
                    windows_sys::Win32::Security::Cryptography::CertFreeCertificateContext(ctx)
                };
                true
            }
            None => false,
        })
    }

    /// Deletes a whole current-user store (tests only: their private store).
    #[cfg(test)]
    pub fn delete_current_user_store(name: &str) {
        const CERT_STORE_DELETE_FLAG: u32 = 0x10;
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: as in `open`; with the delete flag no handle is returned.
        unsafe {
            CertOpenStore(
                CERT_STORE_PROV_SYSTEM_W,
                0,
                0,
                CERT_SYSTEM_STORE_CURRENT_USER | CERT_STORE_DELETE_FLAG,
                wide.as_ptr().cast(),
            )
        };
    }

    /// True if it was there and is now gone.
    pub fn remove(scope: TrustScope, name: &str, der: &[u8]) -> Result<bool> {
        let store = open(scope, name)?;
        let Some(ctx) = find(&store, der) else {
            return Ok(false);
        };
        // SAFETY: a context from `find`; the call frees it either way.
        if unsafe { CertDeleteCertificateFromStore(ctx) } == 0 {
            let e = std::io::Error::last_os_error();
            return Err(MigrateError::GateBlocked(
                if e.raw_os_error() == Some(1223) {
                    "Windows asked whether to remove the certificate and the answer was No".into()
                } else {
                    format!("couldn't remove the certificate from the {name} store: {e}")
                },
            ));
        }
        Ok(true)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn add(_: TrustScope, _: &str, _: &[u8]) -> Result<()> {
        Err(MigrateError::Other(
            "certificate stores are Windows only".into(),
        ))
    }
    pub fn contains(_: TrustScope, _: &str, _: &[u8]) -> Result<bool> {
        Err(MigrateError::Other(
            "certificate stores are Windows only".into(),
        ))
    }
    pub fn remove(_: TrustScope, _: &str, _: &[u8]) -> Result<bool> {
        Ok(false)
    }
}

pub use imp::{add, contains, remove};

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// A private store of the current user's, not Trusted Root: adding to
    /// it changes nothing about what Windows trusts, and shows no dialog.
    const TEST_STORE: &str = "xampp-toolbox-test";

    #[test]
    fn adds_finds_and_removes_in_a_private_store() {
        let issued = super::super::cert::issue(&["localhost".to_string()], "store test").unwrap();
        let der = &issued.ca_der;
        assert!(!contains(TrustScope::CurrentUser, TEST_STORE, der).unwrap());
        add(TrustScope::CurrentUser, TEST_STORE, der).unwrap();
        assert!(contains(TrustScope::CurrentUser, TEST_STORE, der).unwrap());
        add(TrustScope::CurrentUser, TEST_STORE, der).unwrap();
        assert!(remove(TrustScope::CurrentUser, TEST_STORE, der).unwrap());
        assert!(!contains(TrustScope::CurrentUser, TEST_STORE, der).unwrap());
        assert!(
            !remove(TrustScope::CurrentUser, TEST_STORE, der).unwrap(),
            "already gone"
        );
        imp::delete_current_user_store(TEST_STORE);
    }
}
