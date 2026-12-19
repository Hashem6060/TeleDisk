//! Optional file encryption, byte-compatible with the JS version (src/cifra.js).
//!
//! - Each file is encrypted with AES-256-CTR before it leaves the PC. CTR allows reading any byte range
//!   (video seeking) without downloading the whole file.
//! - The master key is random. Only a copy "wrapped" with the user's password (scrypt + AES-256-GCM)
//!   is stored in the index (the "vault", `meta.cifra`).

use aes::Aes256;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{bail, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use ctr::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

type Ctr = ctr::Ctr128BE<Aes256>;

pub type Key = [u8; 32];

/// The wrapped master key as stored in `meta.cifra` (same field names as the JS version).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Cofre {
    pub v: u32,
    pub id: String,
    pub sal: String,
    pub iv: String,
    pub chave: String,
    pub tag: String,
    #[serde(default)]
    pub at: i64,
}

fn derivar(senha: &str, sal: &[u8]) -> Result<Key> {
    let senha: String = senha.nfc().collect();
    let params = scrypt::Params::new(15, 8, 1, 32).map_err(|e| anyhow::anyhow!("scrypt: {e}"))?;
    let mut out = [0u8; 32];
    scrypt::scrypt(senha.as_bytes(), sal, &params, &mut out).map_err(|e| anyhow::anyhow!("scrypt: {e}"))?;
    Ok(out)
}

/// Short fingerprint of a key (does not reveal it): tells whether a stored key belongs to the account.
pub fn id_chave(k: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b"teledisk-id");
    h.update(k);
    hex::encode(h.finalize())[..16].to_string()
}

fn agora_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Creates a new master key and its vault.
pub fn criar_cofre(senha: &str) -> Result<(Key, Cofre)> {
    let mut chave = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut chave);
    let cofre = embrulhar(&chave, senha)?;
    Ok((chave, cofre))
}

/// Wraps the master key with a password.
pub fn embrulhar(chave: &Key, senha: &str) -> Result<Cofre> {
    // the JS version counts UTF-16 units; for a minimum length check chars are close enough
    if senha.encode_utf16().count() < 6 {
        bail!("The password must be at least 6 characters.");
    }
    let mut sal = [0u8; 16];
    let mut iv = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut sal);
    rand::thread_rng().fill_bytes(&mut iv);
    let gcm = Aes256Gcm::new_from_slice(&derivar(senha, &sal)?).expect("32-byte key");
    let mut ct = gcm
        .encrypt(Nonce::from_slice(&iv), Payload { msg: chave, aad: b"" })
        .map_err(|_| anyhow::anyhow!("encryption failed"))?;
    let tag = ct.split_off(ct.len() - 16);
    Ok(Cofre {
        v: 1,
        id: id_chave(chave),
        sal: B64.encode(sal),
        iv: B64.encode(iv),
        chave: B64.encode(ct),
        tag: B64.encode(tag),
        at: agora_ms(),
    })
}

/// Opens the vault with the password. A wrong password is an error.
pub fn abrir_cofre(cofre: &Cofre, senha: &str) -> Result<Key> {
    let errado = || anyhow::anyhow!("Wrong encryption password.");
    let sal = B64.decode(&cofre.sal).map_err(|_| errado())?;
    let iv = B64.decode(&cofre.iv).map_err(|_| errado())?;
    let mut ct = B64.decode(&cofre.chave).map_err(|_| errado())?;
    ct.extend(B64.decode(&cofre.tag).map_err(|_| errado())?);
    if iv.len() != 12 {
        return Err(errado());
    }
    let gcm = Aes256Gcm::new_from_slice(&derivar(senha, &sal)?).expect("32-byte key");
    let k = gcm.decrypt(Nonce::from_slice(&iv), Payload { msg: &ct, aad: b"" }).map_err(|_| errado())?;
    k.try_into().map_err(|_| errado())
}

/// Encrypts or decrypts in place (the same operation in CTR) a chunk that starts at byte `offset` of the file.
pub fn aplicar_ctr(chave: &Key, iv_b64: &str, offset: u64, buf: &mut [u8]) -> Result<()> {
    let iv = B64.decode(iv_b64)?;
    if iv.len() != 16 {
        bail!("invalid encryption IV");
    }
    let mut c = Ctr::new(chave.into(), iv.as_slice().into());
    c.seek(offset);
    c.apply_keystream(buf);
    Ok(())
}

/// Streaming encryptor for a new upload.
pub struct Cifrador {
    pub iv: String,
    c: Ctr,
}

impl Cifrador {
    pub fn novo(chave: &Key) -> Self {
        let mut iv = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut iv);
        Cifrador { iv: B64.encode(iv), c: Ctr::new(chave.into(), (&iv).into()) }
    }
    pub fn cifrar(&mut self, buf: &mut [u8]) {
        self.c.apply_keystream(buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cofre_roundtrip() {
        let (k, cofre) = criar_cofre("segredo123").unwrap();
        assert_eq!(abrir_cofre(&cofre, "segredo123").unwrap(), k);
        assert!(abrir_cofre(&cofre, "errado123").is_err());
        assert!(embrulhar(&k, "12345").is_err());
    }

    #[test]
    fn ctr_seek_matches_stream() {
        let k = [7u8; 32];
        let mut c = Cifrador::novo(&k);
        let plain: Vec<u8> = (0..5000u32).map(|i| (i * 31 % 251) as u8).collect();
        let mut enc = plain.clone();
        c.cifrar(&mut enc[..1000]);
        c.cifrar(&mut enc[1000..]);
        // decrypting from an arbitrary (unaligned) offset
        let mut part = enc[1234..3001].to_vec();
        aplicar_ctr(&k, &c.iv, 1234, &mut part).unwrap();
        assert_eq!(part, &plain[1234..3001]);
    }
}
