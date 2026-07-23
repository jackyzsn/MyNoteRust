//! CryptoJS-compatible AES helpers.
//!
//! The React Native app used `react-native-crypto-js` (`CryptoJS.AES.encrypt(text, passphrase)`),
//! which produces OpenSSL "Salted__" output: AES-256-CBC with a random 8-byte salt and a
//! key + IV derived from the passphrase via the OpenSSL EVP_BytesToKey routine using MD5.
//!
//! Ciphertext layout (before base64): `b"Salted__"` (8) + salt (8) + AES-256-CBC ciphertext.

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use base64::{engine::general_purpose, Engine as _};
use md5::{Digest, Md5};
use rand::RngCore;
use sha2::Sha256;

type Aes256CbcEnc = cbc::Encryptor<aes::Aes256>;
type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;

const SALT_PREFIX: &[u8; 8] = b"Salted__";

/// OpenSSL EVP_BytesToKey with MD5, 1 iteration. Returns (32-byte key, 16-byte IV).
fn evp_bytes_to_key(pass: &[u8], salt: &[u8]) -> ([u8; 32], [u8; 16]) {
    let mut derived: Vec<u8> = Vec::with_capacity(48);
    let mut prev: Vec<u8> = Vec::new();

    while derived.len() < 48 {
        let mut hasher = Md5::new();
        hasher.update(&prev);
        hasher.update(pass);
        hasher.update(salt);
        prev = hasher.finalize().to_vec();
        derived.extend_from_slice(&prev);
    }

    let mut key = [0u8; 32];
    let mut iv = [0u8; 16];
    key.copy_from_slice(&derived[0..32]);
    iv.copy_from_slice(&derived[32..48]);
    (key, iv)
}

/// Encrypt `text` with `key`, producing a CryptoJS-compatible base64 string.
pub fn encrypt(text: &str, key: &str) -> String {
    let mut salt = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut salt);

    let (k, iv) = evp_bytes_to_key(key.as_bytes(), &salt);
    let ct = Aes256CbcEnc::new(&k.into(), &iv.into())
        .encrypt_padded_vec_mut::<Pkcs7>(text.as_bytes());

    let mut out = Vec::with_capacity(16 + ct.len());
    out.extend_from_slice(SALT_PREFIX);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&ct);

    general_purpose::STANDARD.encode(out)
}

/// Decrypt a CryptoJS-compatible base64 string with `key`.
/// Returns `None` when the key is wrong or the data is malformed (mirrors the RN app,
/// which treats an empty/failed decrypt as "could not decrypt").
pub fn decrypt(ciphertext_b64: &str, key: &str) -> Option<String> {
    let data = general_purpose::STANDARD
        .decode(ciphertext_b64.trim().as_bytes())
        .ok()?;

    if data.len() < 16 || &data[0..8] != SALT_PREFIX {
        return None;
    }

    let salt = &data[8..16];
    let (k, iv) = evp_bytes_to_key(key.as_bytes(), salt);

    let pt = Aes256CbcDec::new(&k.into(), &iv.into())
        .decrypt_padded_vec_mut::<Pkcs7>(&data[16..])
        .ok()?;

    String::from_utf8(pt).ok()
}

/// SHA-256 hex digest — used as the `delete_key` (matches `react-native-sha256`'s `sha256`).
pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let ct = encrypt("hello world", "secret");
        assert_eq!(decrypt(&ct, "secret").as_deref(), Some("hello world"));
    }

    #[test]
    fn wrong_key_fails() {
        let ct = encrypt("hello world", "secret");
        assert!(decrypt(&ct, "wrong").is_none());
    }

    #[test]
    fn decrypts_real_cryptojs_output() {
        // Produced by `react-native-crypto-js` (the exact lib the RN app uses):
        //   CryptoJS.AES.encrypt('Hello 世界 secret-note!', 'myPassphrase123').toString()
        let ct = "U2FsdGVkX18HeGddAOKJIPqbpm2nTZnZQKRTUG/twExKWNla/AXPJpFdv4B5PXH+";
        assert_eq!(
            decrypt(ct, "myPassphrase123").as_deref(),
            Some("Hello 世界 secret-note!")
        );
        assert!(decrypt(ct, "wrongkey").is_none());
    }

    #[test]
    fn sha256_known() {
        assert_eq!(
            sha256_hex("test"),
            "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
        );
    }
}
