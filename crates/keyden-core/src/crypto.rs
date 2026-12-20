//! AES-256-GCM 保管库加解密，管线对齐 VaultService.swift：
//! 明文 Vault JSON → AES-GCM 密封（12B nonce / 16B tag）→ EncryptedVault JSON

use aes_gcm::aead::{AeadCore, AeadInPlace, KeyInit, OsRng};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;

use crate::models::{EncryptedVault, Vault};

pub const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    #[error("serialization failed: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("encryption failed")]
    Encryption,
    #[error("decryption failed (wrong key or corrupted data)")]
    Decryption,
    #[error("invalid key length")]
    InvalidKey,
    #[error("corrupted vault container: {0}")]
    Corrupted(String),
}

impl From<aes_gcm::Error> for CryptoError {
    fn from(_: aes_gcm::Error) -> Self {
        CryptoError::Decryption
    }
}

/// 加密保管库 → EncryptedVault JSON 字节
pub fn encrypt_vault(vault: &Vault, key: &[u8; KEY_LEN]) -> Result<Vec<u8>, CryptoError> {
    Ok(serde_json::to_vec(&seal_vault(vault, key)?)?)
}

/// 文件保存直接序列化此容器，避免额外构建完整的外层 JSON 字节数组。
pub(crate) fn seal_vault(
    vault: &Vault,
    key: &[u8; KEY_LEN],
) -> Result<EncryptedVault, CryptoError> {
    let mut bytes = serde_json::to_vec(vault)?;
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng); // 12 字节随机
    let tag = cipher
        .encrypt_in_place_detached(&nonce, b"", &mut bytes)
        .map_err(|_| CryptoError::Encryption)?;

    Ok(EncryptedVault {
        version: EncryptedVault::CURRENT_VERSION,
        salt: String::new(), // 设备密钥模式不使用
        iterations: 0,
        nonce: B64.encode(nonce),
        ciphertext: B64.encode(bytes),
        tag: B64.encode(tag),
    })
}

/// 解密 EncryptedVault JSON 字节 → Vault
pub fn decrypt_vault(bytes: &[u8], key: &[u8; KEY_LEN]) -> Result<Vault, CryptoError> {
    let container: EncryptedVault =
        serde_json::from_slice(bytes).map_err(|e| CryptoError::Corrupted(e.to_string()))?;
    let nonce_bytes = B64
        .decode(&container.nonce)
        .map_err(|e| CryptoError::Corrupted(format!("nonce: {}", e)))?;
    if nonce_bytes.len() != NONCE_LEN {
        return Err(CryptoError::Corrupted("nonce 长度非法".into()));
    }
    let mut ciphertext = B64
        .decode(&container.ciphertext)
        .map_err(|e| CryptoError::Corrupted(format!("ciphertext: {}", e)))?;
    let tag = B64
        .decode(&container.tag)
        .map_err(|e| CryptoError::Corrupted(format!("tag: {}", e)))?;
    if tag.len() != TAG_LEN || ciphertext.is_empty() {
        return Err(CryptoError::Corrupted("tag/ciphertext 长度非法".into()));
    }

    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Nonce::from_slice(&nonce_bytes);
    drop(container);
    cipher.decrypt_in_place_detached(
        nonce,
        b"",
        &mut ciphertext,
        aes_gcm::Tag::from_slice(&tag),
    )?;
    Ok(serde_json::from_slice(&ciphertext)?)
}

/// 生成随机 256 位密钥
pub fn generate_key() -> [u8; KEY_LEN] {
    use rand::RngCore;
    let mut key = [0u8; KEY_LEN];
    rand::rngs::OsRng.fill_bytes(&mut key);
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Token;

    #[test]
    fn detached_container_decodes_with_combined_api() {
        use aes_gcm::aead::Aead;
        let key = generate_key();
        let vault = Vault::new();
        let box_data = seal_vault(&vault, &key).unwrap();
        let nonce = B64.decode(box_data.nonce).unwrap();
        let mut sealed = B64.decode(box_data.ciphertext).unwrap();
        sealed.extend(B64.decode(box_data.tag).unwrap());
        let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
        let plain = cipher
            .decrypt(Nonce::from_slice(&nonce), sealed.as_ref())
            .unwrap();
        assert_eq!(plain, serde_json::to_vec(&vault).unwrap());
    }

    #[test]
    fn roundtrip() {
        let mut vault = Vault::new();
        vault
            .add_token(Token::new("GitHub", "a@b.c", "工作", "JBSWY3DPEHPK3PXP"))
            .unwrap();
        let key = generate_key();
        let sealed = encrypt_vault(&vault, &key).unwrap();

        let container: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
        // 容器字段名与 Swift 一致
        assert_eq!(container["version"], 1);
        assert_eq!(container["salt"], "");
        assert_eq!(container["iterations"], 0);
        for f in ["nonce", "ciphertext", "tag"] {
            assert!(container[f].as_str().unwrap().len() > 4);
        }

        let decrypted = decrypt_vault(&sealed, &key).unwrap();
        assert_eq!(decrypted.tokens.len(), 1);
        assert_eq!(decrypted.tokens[0].secret, "JBSWY3DPEHPK3PXP");
        assert_eq!(decrypted.vault_version, vault.vault_version);
    }

    #[test]
    fn tamper_detection() {
        let vault = Vault::new();
        let key = generate_key();
        let mut sealed = encrypt_vault(&vault, &key).unwrap();
        // 篡改密文中部的一个字节
        let mid = sealed.len() / 2;
        sealed[mid] ^= 0xff;
        assert!(decrypt_vault(&sealed, &key).is_err());
    }

    #[test]
    fn wrong_key_fails() {
        let vault = Vault::new();
        let key = generate_key();
        let sealed = encrypt_vault(&vault, &key).unwrap();
        assert!(decrypt_vault(&sealed, &generate_key()).is_err());
    }

    #[test]
    fn garbage_input_fails() {
        let key = generate_key();
        assert!(decrypt_vault(b"not json", &key).is_err());
    }
}
