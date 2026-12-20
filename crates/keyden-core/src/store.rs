//! 保管库持久化：vault.enc 加载/保存（原子写）+ 明文导出。
//! token 级操作见 models::Vault；本模块只管磁盘与密钥。

use std::io::{BufWriter, Write};
use std::path::PathBuf;

use crate::crypto::{self, CryptoError, KEY_LEN};
use crate::models::{Vault, VaultError};
use crate::paths;
use crate::secret_store;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("key unavailable: {0}")]
    Key(String),
}

pub struct VaultStore {
    path: PathBuf,
}

impl VaultStore {
    /// 默认存储（%APPDATA%\keyden\vault.enc）
    pub fn new() -> Self {
        VaultStore {
            path: paths::vault_file(),
        }
    }

    /// 指定路径（测试用）
    pub fn with_path(path: PathBuf) -> Self {
        VaultStore { path }
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    /// 从凭据管理器取密钥并加载保管库；文件不存在时返回空保管库
    pub fn load(&self) -> Result<Vault, StoreError> {
        let (vault, _key) = self.open_protected()?;
        Ok(vault)
    }

    /// 安全打开：先检查路径类型，再按是否存在取密钥；首次访问不写库文件
    pub fn open_protected(&self) -> Result<(Vault, [u8; KEY_LEN]), StoreError> {
        self.open_with_key_resolver(secret_store::vault_key_for_open)
    }

    fn open_with_key_resolver<F>(
        &self,
        resolve_key: F,
    ) -> Result<(Vault, [u8; KEY_LEN]), StoreError>
    where
        F: FnOnce(bool) -> Result<[u8; KEY_LEN], VaultError>,
    {
        let existing = match std::fs::symlink_metadata(&self.path) {
            Ok(meta) => {
                if !meta.file_type().is_file() {
                    return Err(StoreError::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "vault path is not a regular file",
                    )));
                }
                true
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            Err(err) => return Err(StoreError::Io(err)),
        };
        let key = resolve_key(existing)?;
        if existing {
            // 已存在路径直接读取，避免检查后文件消失被误判为新库
            let bytes = std::fs::read(&self.path)?;
            let vault = crypto::decrypt_vault(&bytes, &key).map_err(StoreError::Crypto)?;
            Ok((vault, key))
        } else {
            Ok((Vault::new(), key))
        }
    }

    pub fn load_with_key(&self, key: &[u8; KEY_LEN]) -> Result<Vault, StoreError> {
        if !self.path.exists() {
            return Ok(Vault::new());
        }
        let bytes = std::fs::read(&self.path)?;
        crypto::decrypt_vault(&bytes, key).map_err(StoreError::Crypto)
    }

    /// 取密钥并保存（默认自增 vaultVersion）；已有库时禁止重建密钥覆盖
    pub fn save(&self, vault: &mut Vault) -> Result<(), StoreError> {
        self.save_with_key_resolver(vault, secret_store::vault_key_for_open)
    }

    fn save_with_key_resolver<F>(&self, vault: &mut Vault, resolve_key: F) -> Result<(), StoreError>
    where
        F: FnOnce(bool) -> Result<[u8; KEY_LEN], VaultError>,
    {
        let existing = self.path.try_exists()?;
        let key = resolve_key(existing)?;
        self.save_with_key(vault, &key, true)
    }

    /// increment=false 用于从远端导入（对齐 importVaultData：不自增、不触发同步）
    pub fn save_with_key(
        &self,
        vault: &mut Vault,
        key: &[u8; KEY_LEN],
        increment: bool,
    ) -> Result<(), StoreError> {
        let previous = (vault.vault_version, vault.updated_at);
        if increment {
            vault.increment_version();
        }
        let result = self.publish(vault, key);
        if result.is_err() {
            (vault.vault_version, vault.updated_at) = previous;
        }
        result
    }

    fn publish(&self, vault: &Vault, key: &[u8; KEY_LEN]) -> Result<(), StoreError> {
        let sealed = crypto::seal_vault(vault, key)?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self
            .path
            .with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let result = (|| -> Result<(), StoreError> {
            let mut writer = BufWriter::new(file);
            serde_json::to_writer(&mut writer, &sealed).map_err(CryptoError::Serialization)?;
            writer.flush()?;
            writer.get_ref().sync_all()?;
            drop(writer);
            std::fs::rename(&tmp, &self.path)?;
            Ok(())
        })();
        if let Err(error) = result {
            if let Err(cleanup) = std::fs::remove_file(&tmp) {
                if cleanup.kind() != std::io::ErrorKind::NotFound {
                    return Err(StoreError::Io(std::io::Error::other(format!(
                        "{error}; cleanup: {cleanup}"
                    ))));
                }
            }
            return Err(error);
        }
        Ok(())
    }
}

impl Default for VaultStore {
    fn default() -> Self {
        VaultStore::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Token;

    fn temp_store() -> (VaultStore, [u8; KEY_LEN]) {
        let dir = std::env::temp_dir().join(format!("keyden-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = crypto::generate_key();
        (VaultStore::with_path(dir.join("vault.enc")), key)
    }

    #[test]
    fn failed_publish_keeps_version_date_and_existing_files() {
        let (store, key) = temp_store();
        std::fs::create_dir_all(store.path()).unwrap();
        let mut vault = Vault::new();
        let before = (vault.vault_version, vault.updated_at);
        assert!(store.save_with_key(&mut vault, &key, true).is_err());
        assert_eq!((vault.vault_version, vault.updated_at), before);
        assert!(store.path().is_dir());
        let files = std::fs::read_dir(store.path().parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(files, vec![store.path().clone()]);
    }

    #[test]
    fn save_load_roundtrip() {
        let (store, key) = temp_store();
        let mut vault = Vault::new();
        vault
            .add_token(Token::new("GitHub", "a@b.c", "", "JBSWY3DPEHPK3PXP"))
            .unwrap();

        store.save_with_key(&mut vault, &key, true).unwrap();
        assert!(store.path().exists());

        let loaded = store.load_with_key(&key).unwrap();
        assert_eq!(loaded.tokens.len(), 1);
        assert_eq!(loaded.vault_version, 2); // 保存时自增
        assert_eq!(loaded.tokens[0].issuer, "GitHub");
        assert!(!store.path().with_extension("tmp").exists()); // 无残留临时文件
    }

    #[test]
    fn load_missing_file_returns_empty() {
        let (store, key) = temp_store();
        let vault = store.load_with_key(&key).unwrap();
        assert!(vault.tokens.is_empty());
        assert_eq!(vault.vault_version, 1);
    }

    #[test]
    fn save_without_increment() {
        let (store, key) = temp_store();
        let mut vault = Vault::new();
        store.save_with_key(&mut vault, &key, false).unwrap();
        assert_eq!(vault.vault_version, 1);
        let loaded = store.load_with_key(&key).unwrap();
        assert_eq!(loaded.vault_version, 1);
    }

    #[test]
    fn open_missing_vault_returns_empty_without_creating_file() {
        let (store, key) = temp_store();
        let mut seen_existing = None;
        let (vault, opened_key) = store
            .open_with_key_resolver(|existing| {
                seen_existing = Some(existing);
                Ok(key)
            })
            .unwrap();
        assert_eq!(seen_existing, Some(false));
        assert!(vault.tokens.is_empty());
        assert_eq!(vault.vault_version, 1);
        assert!(opened_key == key, "打开应返回注入密钥");
        assert!(!store.path().exists()); // 首次打开不写库文件
    }

    #[test]
    fn open_existing_vault_passes_existing_and_decrypts() {
        let (store, key) = temp_store();
        let mut vault = Vault::new();
        vault
            .add_token(Token::new("GitHub", "a@b.c", "", "JBSWY3DPEHPK3PXP"))
            .unwrap();
        store.save_with_key(&mut vault, &key, false).unwrap();
        let mut seen_existing = None;
        let (loaded, opened_key) = store
            .open_with_key_resolver(|existing| {
                seen_existing = Some(existing);
                Ok(key)
            })
            .unwrap();
        assert_eq!(seen_existing, Some(true));
        assert!(opened_key == key, "已有库应复用注入密钥");
        assert_eq!(loaded.tokens.len(), 1);
        assert_eq!(loaded.tokens[0].issuer, "GitHub");
    }

    #[test]
    fn open_non_regular_path_is_rejected_without_key_lookup() {
        let (store, key) = temp_store();
        std::fs::create_dir_all(store.path()).unwrap();
        let mut called = false;
        let result = store.open_with_key_resolver(|_| {
            called = true;
            Ok(key)
        });
        assert!(!called);
        match result {
            Err(StoreError::Io(err)) => assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput),
            _ => panic!("应拒绝非普通文件"),
        }
    }

    #[test]
    fn open_corrupt_vault_returns_error_without_modifying_file() {
        let (store, key) = temp_store();
        let original = b"not-a-valid-vault".to_vec();
        std::fs::write(store.path(), &original).unwrap();
        let result = store.open_with_key_resolver(|existing| {
            assert!(existing);
            Ok(key)
        });
        assert!(matches!(result, Err(StoreError::Crypto(_))));
        assert!(
            std::fs::read(store.path()).unwrap() == original,
            "损坏读取不得改写库文件"
        );
    }

    #[test]
    fn open_existing_vault_with_wrong_key_returns_error_without_modifying_file() {
        let (store, key) = temp_store();
        let mut vault = Vault::new();
        store.save_with_key(&mut vault, &key, false).unwrap();
        let original = std::fs::read(store.path()).unwrap();
        let wrong_key = crypto::generate_key();
        let result = store.open_with_key_resolver(|existing| {
            assert!(existing);
            Ok(wrong_key)
        });
        assert!(matches!(result, Err(StoreError::Crypto(_))));
        assert!(
            std::fs::read(store.path()).unwrap() == original,
            "错密钥读取不得改写库文件"
        );
    }

    #[test]
    fn save_missing_vault_passes_existing_false() {
        let (store, key) = temp_store();
        let mut seen_existing = None;
        let mut vault = Vault::new();
        store
            .save_with_key_resolver(&mut vault, |existing| {
                seen_existing = Some(existing);
                Ok(key)
            })
            .unwrap();
        assert_eq!(seen_existing, Some(false));
        assert!(store.path().exists());
        assert_eq!(vault.vault_version, 2);
    }

    #[test]
    fn save_existing_vault_passes_existing_true() {
        let (store, key) = temp_store();
        let mut first = Vault::new();
        store.save_with_key(&mut first, &key, false).unwrap();
        let mut seen_existing = None;
        let mut second = Vault::new();
        store
            .save_with_key_resolver(&mut second, |existing| {
                seen_existing = Some(existing);
                Ok(key)
            })
            .unwrap();
        assert_eq!(seen_existing, Some(true));
        assert_eq!(second.vault_version, 2);
    }

    #[test]
    fn save_key_error_keeps_existing_vault_untouched() {
        let (store, _key) = temp_store();
        let original = b"existing-vault-bytes".to_vec();
        std::fs::write(store.path(), &original).unwrap();
        let mut vault = Vault::new();
        let result = store.save_with_key_resolver(&mut vault, |existing| {
            assert!(existing);
            Err(VaultError::KeyDerivationFailed)
        });
        assert!(matches!(
            result,
            Err(StoreError::Vault(VaultError::KeyDerivationFailed))
        ));
        assert_eq!(vault.vault_version, 1);
        assert!(
            std::fs::read(store.path()).unwrap() == original,
            "取密钥失败不得覆盖已有库文件"
        );
    }
}
