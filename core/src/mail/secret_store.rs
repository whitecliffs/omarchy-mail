//! Where passwords and sign-in tokens are kept.
//!
//! Linux and macOS use the system keyring (Secret Service / Keychain). Android
//! has no such service reachable from Rust, so there they live in an
//! encrypted file in the app's private storage; the 32-byte key is supplied
//! by the app at start-up (kept wrapped by the Android Keystore).
use super::credentials::CredentialError;

#[cfg(not(target_os = "android"))]
mod platform {
    use super::CredentialError;
    use keyring::Entry;

    const SERVICE: &str = "org.omarchy.Mail";

    fn map(error: keyring::Error) -> CredentialError {
        match error {
            keyring::Error::NoEntry => CredentialError::NotFound,
            other => CredentialError::Store(other.to_string()),
        }
    }

    pub fn set(key: &str, value: &str) -> Result<(), CredentialError> {
        Entry::new(SERVICE, key)
            .map_err(map)?
            .set_password(value)
            .map_err(map)
    }

    pub fn get(key: &str) -> Result<String, CredentialError> {
        Entry::new(SERVICE, key)
            .map_err(map)?
            .get_password()
            .map_err(map)
    }

    pub fn delete(key: &str) -> Result<(), CredentialError> {
        Entry::new(SERVICE, key)
            .map_err(map)?
            .delete_credential()
            .map_err(map)
    }
}

#[cfg(target_os = "android")]
mod platform {
    pub use super::file_store::{delete, get, set};
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub mod file_store {
    //! Encrypted key/value file (ChaCha20-Poly1305, fresh nonce per write).
    use super::CredentialError;
    use chacha20poly1305::aead::{Aead, KeyInit, OsRng, rand_core::RngCore};
    use chacha20poly1305::{ChaCha20Poly1305, Nonce};
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};

    static KEY: OnceLock<[u8; 32]> = OnceLock::new();
    static LOCK: Mutex<()> = Mutex::new(());
    const MAGIC: &[u8; 8] = b"OMSECRT1";
    /// The file's name inside the data folder.
    pub const FILE_NAME: &str = "secrets.bin";

    /// Supplies the encryption key (once, at start-up).
    pub fn set_key(key: [u8; 32]) {
        let _ = KEY.set(key);
    }

    fn path() -> PathBuf {
        crate::paths::data_dir().join(FILE_NAME)
    }

    fn cipher() -> Result<ChaCha20Poly1305, CredentialError> {
        let key = KEY
            .get()
            .ok_or_else(|| CredentialError::Store("the secret store is locked".into()))?;
        Ok(ChaCha20Poly1305::new(key.into()))
    }

    fn read() -> Result<BTreeMap<String, String>, CredentialError> {
        let Ok(data) = std::fs::read(path()) else {
            return Ok(BTreeMap::new());
        };
        if data.len() < 20 || &data[..8] != MAGIC {
            return Err(CredentialError::Store("the secret store is damaged".into()));
        }
        let plain = cipher()?
            .decrypt(Nonce::from_slice(&data[8..20]), &data[20..])
            .map_err(|_| CredentialError::Store("the secret store could not be unlocked".into()))?;
        serde_json::from_slice(&plain).map_err(|e| CredentialError::Store(e.to_string()))
    }

    fn write(entries: &BTreeMap<String, String>) -> Result<(), CredentialError> {
        let mut nonce = [0_u8; 12];
        OsRng.fill_bytes(&mut nonce);
        let plain =
            serde_json::to_vec(entries).map_err(|e| CredentialError::Store(e.to_string()))?;
        let sealed = cipher()?
            .encrypt(Nonce::from_slice(&nonce), plain.as_slice())
            .map_err(|_| CredentialError::Store("encryption failed".into()))?;
        let mut data = MAGIC.to_vec();
        data.extend_from_slice(&nonce);
        data.extend_from_slice(&sealed);
        let path = path();
        if let Some(parent) = path.parent() {
            crate::security::ensure_private_dir(parent)
                .map_err(|e| CredentialError::Store(e.to_string()))?;
        }
        let temporary = path.with_extension("tmp");
        std::fs::write(&temporary, data).map_err(|e| CredentialError::Store(e.to_string()))?;
        let _ = crate::security::set_private_file_permissions(&temporary);
        std::fs::rename(&temporary, &path).map_err(|e| CredentialError::Store(e.to_string()))
    }

    pub fn set(key: &str, value: &str) -> Result<(), CredentialError> {
        let _lock = LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut entries = read()?;
        entries.insert(key.to_string(), value.to_string());
        write(&entries)
    }

    pub fn get(key: &str) -> Result<String, CredentialError> {
        let _lock = LOCK.lock().unwrap_or_else(|p| p.into_inner());
        read()?.remove(key).ok_or(CredentialError::NotFound)
    }

    pub fn delete(key: &str) -> Result<(), CredentialError> {
        let _lock = LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut entries = read()?;
        if entries.remove(key).is_none() {
            return Err(CredentialError::NotFound);
        }
        write(&entries)
    }
}

pub use platform::{delete, get, set};

#[cfg(test)]
mod tests {
    use super::file_store;

    #[test]
    fn file_store_round_trips_and_never_stores_plain_text() {
        let home = tempfile::tempdir().unwrap();
        // SAFETY: test-only; the file store reads OMARCHY_MAIL_HOME for its path.
        unsafe { std::env::set_var("OMARCHY_MAIL_HOME", home.path()) };
        file_store::set_key([7; 32]);
        file_store::set("imap:jim@example.com", "s3cret-password").unwrap();
        file_store::set("smtp:jim@example.com", "other").unwrap();
        assert_eq!(
            file_store::get("imap:jim@example.com").unwrap(),
            "s3cret-password"
        );
        let raw = std::fs::read(home.path().join("data/secrets.bin")).unwrap();
        assert!(!raw.windows(6).any(|w| w == b"s3cret"));
        file_store::delete("imap:jim@example.com").unwrap();
        assert!(matches!(
            file_store::get("imap:jim@example.com"),
            Err(super::CredentialError::NotFound)
        ));
        assert_eq!(file_store::get("smtp:jim@example.com").unwrap(), "other");
    }
}
