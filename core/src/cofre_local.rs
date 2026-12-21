//! Protects secrets on this computer (login session, api_hash, encryption key).
//!
//! A random 32-byte key is kept in the OS keychain (Windows Credential Manager, macOS Keychain,
//! Linux Secret Service). Secrets are sealed with it (AES-256-GCM) before they touch the disk.
//! Where no keychain is available (e.g. a Linux server without a desktop) the key is kept in a file
//! readable only by the user, next to the data, and the log says so.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{anyhow, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use rand::RngCore;
use std::path::Path;

#[cfg(not(target_os = "android"))]
const SERVICE: &str = "TeleDisk";

#[derive(Clone)]
pub struct CofreLocal {
    key: [u8; 32],
    /// true when the key lives in the OS keychain (false = file fallback).
    pub no_chaveiro: bool,
}

impl CofreLocal {
    /// Loads (or creates) the key. `conta` separates installs (e.g. a portable copy) in the keychain.
    pub fn abrir(data_dir: &Path, conta: &str) -> Result<Self> {
        #[cfg(target_os = "android")]
        let _ = conta; // the key file sits in the app's private storage, which no other app can read
        #[cfg(not(target_os = "android"))]
        if std::env::var_os("TELEDISK_SEM_CHAVEIRO").is_none() {
            if let Ok(k) = Self::do_chaveiro(conta) {
                return Ok(CofreLocal { key: k, no_chaveiro: true });
            }
        }
        Ok(CofreLocal { key: Self::do_arquivo(data_dir)?, no_chaveiro: false })
    }

    /// Removes the key of a data folder that was deleted (nothing it sealed can be opened anymore).
    pub fn esquecer(conta: &str) {
        #[cfg(target_os = "android")]
        let _ = conta;
        #[cfg(not(target_os = "android"))]
        if let Ok(e) = keyring::Entry::new(SERVICE, conta) {
            let _ = e.delete_credential();
        }
    }

    #[cfg(not(target_os = "android"))]
    fn do_chaveiro(conta: &str) -> Result<[u8; 32]> {
        let e = keyring::Entry::new(SERVICE, conta)?;
        match e.get_password() {
            Ok(s) => decode_key(&s),
            Err(keyring::Error::NoEntry) => {
                let k = nova_chave();
                e.set_password(&B64.encode(k))?;
                // read back: some backends accept the write but cannot store it
                let lido = decode_key(&e.get_password()?)?;
                if lido != k {
                    return Err(anyhow!("keychain did not keep the key"));
                }
                Ok(k)
            }
            Err(x) => Err(x.into()),
        }
    }

    fn do_arquivo(data_dir: &Path) -> Result<[u8; 32]> {
        let f = data_dir.join("local.key");
        if let Ok(s) = std::fs::read_to_string(&f) {
            return decode_key(s.trim());
        }
        std::fs::create_dir_all(data_dir)?;
        let k = nova_chave();
        std::fs::write(&f, B64.encode(k))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(k)
    }

    /// Seals bytes: "v1:" + base64(nonce || ciphertext).
    pub fn selar(&self, dados: &[u8]) -> String {
        let mut nonce = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce);
        let c = Aes256Gcm::new_from_slice(&self.key).expect("32-byte key");
        let mut out = nonce.to_vec();
        out.extend(c.encrypt(Nonce::from_slice(&nonce), dados).expect("encrypt"));
        format!("v1:{}", B64.encode(out))
    }

    pub fn abrir_selado(&self, s: &str) -> Result<Vec<u8>> {
        let b = B64.decode(s.strip_prefix("v1:").ok_or_else(|| anyhow!("unknown format"))?)?;
        if b.len() < 12 {
            return Err(anyhow!("too short"));
        }
        let c = Aes256Gcm::new_from_slice(&self.key).expect("32-byte key");
        c.decrypt(Nonce::from_slice(&b[..12]), &b[12..]).map_err(|_| anyhow!("cannot open (key changed?)"))
    }
}

fn nova_chave() -> [u8; 32] {
    let mut k = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut k);
    k
}

fn decode_key(s: &str) -> Result<[u8; 32]> {
    B64.decode(s.trim())?.try_into().map_err(|_| anyhow!("bad key length"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_roundtrip_file_fallback() {
        let d = tempfile::tempdir().unwrap();
        let k = CofreLocal { key: CofreLocal::do_arquivo(d.path()).unwrap(), no_chaveiro: false };
        let s = k.selar(b"segredo");
        assert_eq!(k.abrir_selado(&s).unwrap(), b"segredo");
        // the same file gives the same key
        let k2 = CofreLocal { key: CofreLocal::do_arquivo(d.path()).unwrap(), no_chaveiro: false };
        assert_eq!(k2.abrir_selado(&s).unwrap(), b"segredo");
    }
}
