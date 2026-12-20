//! 凭据安全存储（Windows 凭据管理器，keyring crate），对齐 KeychainService.swift：
//! service = "com.keyden.app"，账户键 encryption_key / github_token / gist_id。
//! 加密密钥以 hex 存储；GUI 与 CLI 共享同一凭据条目。

#[cfg(feature = "migration-fixture")]
use std::collections::HashMap;
#[cfg(feature = "migration-fixture")]
use std::sync::{LazyLock, Mutex};

#[cfg(not(feature = "migration-fixture"))]
use keyring::Entry;

use crate::crypto;
use crate::models::VaultError;

pub const SERVICE: &str = "com.keyden.app";
pub const KEY_ENCRYPTION: &str = "encryption_key";
pub const KEY_GITHUB_TOKEN: &str = "github_token";
pub const KEY_GIST_ID: &str = "gist_id";

#[cfg(not(feature = "migration-fixture"))]
fn entry(key: &str) -> Result<Entry, VaultError> {
    Entry::new(SERVICE, key).map_err(|_| VaultError::KeyDerivationFailed)
}

/// 读取字符串凭据
#[cfg(not(feature = "migration-fixture"))]
pub fn load_string(key: &str) -> Option<String> {
    entry(key).ok()?.get_password().ok()
}

/// 区分“凭据不存在”和“读取失败”的严格读取
#[cfg(not(feature = "migration-fixture"))]
pub fn load_string_checked(key: &str) -> Result<Option<String>, VaultError> {
    match entry(key)?.get_password() {
        Ok(value) => Ok(Some(value)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(VaultError::KeyDerivationFailed),
    }
}

/// 隔离构建沿用原内存凭据适配
#[cfg(feature = "migration-fixture")]
pub fn load_string_checked(key: &str) -> Result<Option<String>, VaultError> {
    Ok(load_string(key))
}

/// 写入字符串凭据（覆盖）
#[cfg(not(feature = "migration-fixture"))]
pub fn save_string(key: &str, value: &str) -> Result<(), VaultError> {
    entry(key)?
        .set_password(value)
        .map_err(|_| VaultError::KeyDerivationFailed)
}

/// 删除凭据时仅将原本不存在视为成功，其他后端错误交给设置页处理。
#[cfg(not(feature = "migration-fixture"))]
pub fn delete_key_checked(key: &str) -> Result<(), VaultError> {
    match entry(key)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(VaultError::KeyDerivationFailed),
    }
}

#[cfg(feature = "migration-fixture")]
pub fn delete_key_checked(key: &str) -> Result<(), VaultError> {
    let _ = crate::paths::app_dir();
    FIXTURE_STORE
        .lock()
        .map_err(|_| VaultError::KeyDerivationFailed)?
        .remove(key);
    Ok(())
}

/// 删除凭据（不存在视为成功）
#[cfg(not(feature = "migration-fixture"))]
pub fn delete_key(key: &str) {
    match entry(key) {
        Ok(e) => {
            let _ = e.delete_credential();
        }
        Err(_) => {}
    }
}

/// 隔离构建：进程内凭据存储，首次访问前先校验隔离数据目录
#[cfg(feature = "migration-fixture")]
static FIXTURE_STORE: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 读取字符串凭据（隔离构建）
#[cfg(feature = "migration-fixture")]
pub fn load_string(key: &str) -> Option<String> {
    let _ = crate::paths::app_dir();
    FIXTURE_STORE
        .lock()
        .expect("隔离凭据锁已中毒")
        .get(key)
        .cloned()
}

/// 写入字符串凭据（隔离构建，覆盖）
#[cfg(feature = "migration-fixture")]
pub fn save_string(key: &str, value: &str) -> Result<(), VaultError> {
    let _ = crate::paths::app_dir();
    FIXTURE_STORE
        .lock()
        .expect("隔离凭据锁已中毒")
        .insert(key.to_string(), value.to_string());
    Ok(())
}

/// 删除凭据（隔离构建，不存在视为成功）
#[cfg(feature = "migration-fixture")]
pub fn delete_key(key: &str) {
    let _ = crate::paths::app_dir();
    FIXTURE_STORE.lock().expect("隔离凭据锁已中毒").remove(key);
}

/// 读取或首次生成 256 位加密密钥——对齐 getOrCreateEncryptionKey（保留旧入口行为）
#[cfg(not(feature = "migration-fixture"))]
pub fn get_or_create_encryption_key() -> Result<[u8; crypto::KEY_LEN], VaultError> {
    if let Some(hex_str) = load_string(KEY_ENCRYPTION) {
        if let Some(key) = decode_hex_32(&hex_str) {
            return Ok(key);
        }
        // 存在但损坏：覆盖为新密钥（旧 vault.enc 将无法解密，但这是最接近原版行为的降级路径）
    }
    let key = crypto::generate_key();
    save_string(KEY_ENCRYPTION, &encode_hex(&key))?;
    Ok(key)
}

/// 隔离构建：初始加密密钥由 KEYDEN_FIXTURE_KEY_HEX 提供（缺失或非法即 panic）
#[cfg(feature = "migration-fixture")]
pub fn get_or_create_encryption_key() -> Result<[u8; crypto::KEY_LEN], VaultError> {
    let hex_str = std::env::var("KEYDEN_FIXTURE_KEY_HEX")
        .unwrap_or_else(|_| panic!("隔离构建缺少有效的 KEYDEN_FIXTURE_KEY_HEX"));
    let key = decode_hex_32(&hex_str).expect("隔离构建 KEYDEN_FIXTURE_KEY_HEX 非法");
    save_string(KEY_ENCRYPTION, &encode_hex(&key))?;
    Ok(key)
}

/// 纯密钥策略：注入读写闭包，非法/缺失旧密钥一律不改写
#[cfg(any(not(feature = "migration-fixture"), test))]
fn resolve_open_key<R, W>(
    existing: bool,
    read: R,
    write: W,
) -> Result<[u8; crypto::KEY_LEN], VaultError>
where
    R: FnOnce(&str) -> Result<Option<String>, VaultError>,
    W: FnOnce(&str, &str) -> Result<(), VaultError>,
{
    match read(KEY_ENCRYPTION)? {
        Some(hex_str) => decode_hex_32(&hex_str).ok_or(VaultError::KeyDerivationFailed),
        None => {
            if existing {
                return Err(VaultError::KeyDerivationFailed);
            }
            let key = crypto::generate_key();
            write(KEY_ENCRYPTION, &encode_hex(&key))?;
            Ok(key)
        }
    }
}

/// 打开保管库时取密钥：已有合法密钥复用；缺失/损坏/读取失败直接报错，不覆盖
#[cfg(not(feature = "migration-fixture"))]
pub fn vault_key_for_open(existing: bool) -> Result<[u8; crypto::KEY_LEN], VaultError> {
    resolve_open_key(existing, load_string_checked, save_string)
}

/// 隔离构建：仅从 KEYDEN_FIXTURE_KEY_HEX 解析密钥，不访问系统凭据
#[cfg(feature = "migration-fixture")]
pub fn vault_key_for_open(existing: bool) -> Result<[u8; crypto::KEY_LEN], VaultError> {
    let _ = existing;
    parse_fixture_key(std::env::var_os("KEYDEN_FIXTURE_KEY_HEX"))
}

/// 隔离构建的纯解析入口：错误不携带环境值
#[cfg(feature = "migration-fixture")]
fn parse_fixture_key(raw: Option<std::ffi::OsString>) -> Result<[u8; crypto::KEY_LEN], VaultError> {
    let raw = raw.ok_or(VaultError::KeyDerivationFailed)?;
    let text = raw.to_str().ok_or(VaultError::KeyDerivationFailed)?;
    decode_hex_32(text).ok_or(VaultError::KeyDerivationFailed)
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn decode_hex_32(s: &str) -> Option<[u8; crypto::KEY_LEN]> {
    if s.len() != crypto::KEY_LEN * 2 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut key = [0u8; crypto::KEY_LEN];
    for (i, chunk) in s.as_bytes().chunks(2).enumerate() {
        let hi = (chunk[0] as char).to_digit(16)?;
        let lo = (chunk[1] as char).to_digit(16)?;
        key[i] = (hi * 16 + lo) as u8;
    }
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        let key = crypto::generate_key();
        let hex = encode_hex(&key);
        assert_eq!(hex.len(), 64);
        assert_eq!(decode_hex_32(&hex).unwrap(), key);
        assert!(decode_hex_32("zz").is_none());
        assert!(decode_hex_32("abcd").is_none()); // 长度不足
    }

    #[test]
    fn policy_reuses_valid_existing_key_without_write() {
        let key = crypto::generate_key();
        let hex = encode_hex(&key);
        for existing in [true, false] {
            let mut saves = 0usize;
            let result = resolve_open_key(
                existing,
                |name| {
                    assert_eq!(name, KEY_ENCRYPTION);
                    Ok(Some(hex.clone()))
                },
                |_, _| {
                    saves += 1;
                    Ok(())
                },
            );
            assert!(result.unwrap() == key, "应复用已保存密钥");
            assert_eq!(saves, 0);
        }
    }

    #[test]
    fn policy_rejects_missing_key_when_vault_exists_without_write() {
        let mut saves = 0usize;
        let result = resolve_open_key(
            true,
            |name| {
                assert_eq!(name, KEY_ENCRYPTION);
                Ok(None)
            },
            |_, _| {
                saves += 1;
                Ok(())
            },
        );
        assert!(matches!(result, Err(VaultError::KeyDerivationFailed)));
        assert_eq!(saves, 0);
    }

    #[test]
    fn policy_rejects_invalid_or_empty_key_without_overwrite() {
        let bad_values = [
            String::new(),
            "zz".to_string(),
            "abcd".to_string(),
            "g".repeat(crypto::KEY_LEN * 2),
        ];
        for bad in bad_values {
            for existing in [true, false] {
                let mut saves = 0usize;
                let hex = bad.clone();
                let result = resolve_open_key(
                    existing,
                    move |_| Ok(Some(hex.clone())),
                    |_, _| {
                        saves += 1;
                        Ok(())
                    },
                );
                assert!(matches!(result, Err(VaultError::KeyDerivationFailed)));
                assert_eq!(saves, 0);
            }
        }
    }

    #[test]
    fn policy_propagates_read_failure_without_write() {
        let mut saves = 0usize;
        let result = resolve_open_key(
            false,
            |_| Err(VaultError::CorruptedData),
            |_, _| {
                saves += 1;
                Ok(())
            },
        );
        assert!(matches!(result, Err(VaultError::CorruptedData)));
        assert_eq!(saves, 0);
    }

    #[test]
    fn policy_creates_and_saves_only_when_missing_and_no_vault() {
        let mut saves = 0usize;
        let mut saved: Option<(String, String)> = None;
        let key = resolve_open_key(
            false,
            |name| {
                assert_eq!(name, KEY_ENCRYPTION);
                Ok(None)
            },
            |name, value| {
                saves += 1;
                saved = Some((name.to_string(), value.to_string()));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(saves, 1);
        let (name, value) = saved.unwrap();
        assert_eq!(name, KEY_ENCRYPTION);
        assert!(
            decode_hex_32(&value) == Some(key),
            "保存的十六进制应还原同一密钥"
        );
    }

    #[test]
    fn policy_propagates_save_failure() {
        let mut saves = 0usize;
        let result = resolve_open_key(
            false,
            |_| Ok(None),
            |_, _| {
                saves += 1;
                Err(VaultError::KeyDerivationFailed)
            },
        );
        assert!(matches!(result, Err(VaultError::KeyDerivationFailed)));
        assert_eq!(saves, 1);
    }

    /// 隔离构建专用的内存凭据读写删除验证
    #[cfg(feature = "migration-fixture")]
    #[test]
    fn fixture_store_read_write_delete() {
        const TEST_KEY: &str = "migration_fixture_test_key";
        save_string(TEST_KEY, "value-1").unwrap();
        assert_eq!(load_string(TEST_KEY).as_deref(), Some("value-1"));
        save_string(TEST_KEY, "value-2").unwrap();
        assert_eq!(load_string(TEST_KEY).as_deref(), Some("value-2"));
        delete_key(TEST_KEY);
        assert_eq!(load_string(TEST_KEY), None);
    }

    #[cfg(feature = "migration-fixture")]
    #[test]
    fn fixture_key_parses_valid_hex_and_rejects_invalid() {
        let key = crypto::generate_key();
        let hex = encode_hex(&key);
        assert!(
            parse_fixture_key(Some(std::ffi::OsString::from(hex))).unwrap() == key,
            "隔离密钥应解析一致"
        );
        let invalid = [
            None,
            Some(std::ffi::OsString::from("")),
            Some(std::ffi::OsString::from("zz")),
            Some(std::ffi::OsString::from("abcd")),
        ];
        for raw in invalid {
            assert!(matches!(
                parse_fixture_key(raw),
                Err(VaultError::KeyDerivationFailed)
            ));
        }
    }
}
