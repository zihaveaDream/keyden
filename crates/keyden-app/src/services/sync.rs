//! 同步 I/O 适配：凭据配置脱敏与远端操作语义映射。
//! 纯调度见 `sync_queue`；本模块不访问界面、不写日志、不输出原始服务端响应、
//! 代理、凭据或 Vault 内容。除正常构建外一律不触网，资源句柄由调用方持有。

use keyden_core::models::Vault;
use keyden_core::secret_store::{self, KEY_GIST_ID, KEY_GITHUB_TOKEN};
use keyden_core::sync::{PushOutcome, SyncConfig, SyncError};

use super::sync_queue::Operation;

/// 固定英文短码：离线构建（迁移夹具或测试）
#[cfg(any(test, feature = "migration-fixture"))]
const ERR_OFFLINE: &str = "offline";
/// 固定英文短码：缺少 Gist 绑定（与 sync_queue 一致）
const ERR_UNBOUND: &str = "unbound";
/// 固定英文短码：缺少 GitHub Token
const ERR_NO_TOKEN: &str = "no_token";
/// 固定英文短码：GitHub 返回 401
const ERR_UNAUTHORIZED: &str = "unauthorized";
/// 固定英文短码：GitHub 返回 404
const ERR_NOT_FOUND: &str = "not_found";
/// 固定英文短码：其他 HTTP 状态
const ERR_API: &str = "api_error";
/// 固定英文短码：请求超时
const ERR_TIMEOUT: &str = "timeout";
/// 固定英文短码：其他网络失败
const ERR_NETWORK: &str = "network";
/// 固定英文短码：远端同版本但内容不同
const ERR_CONFLICT: &str = "conflict";
/// 固定英文短码：远端较新
const ERR_REMOTE_NEWER: &str = "remote_newer";
/// 固定英文短码：本地空库保护
const ERR_EMPTY_LOCAL: &str = "empty_local";
/// 固定英文短码：响应格式异常
const ERR_INVALID_RESPONSE: &str = "invalid_response";
/// 固定英文短码：远端内容无效
const ERR_INVALID_CONTENT: &str = "invalid_content";
/// 固定英文短码：核心同步互斥中
const ERR_BUSY: &str = "busy";
/// 固定英文短码：Gist ID 格式非法
const ERR_INVALID_GIST_ID: &str = "invalid_gist_id";
/// 固定英文短码：凭据存储读写失败
const ERR_SECRET: &str = "secret_failed";
/// 固定英文短码：回读确认与写入不一致
const ERR_SECRET_MISMATCH: &str = "secret_mismatch";

/// Gist ID 允许的最大长度
const GIST_ID_MAX: usize = 64;
/// 令牌尾号保留的字符数
const TOKEN_TAIL_LEN: usize = 4;
/// 短令牌的掩码字符
const MASK: char = '*';

/// 脱敏后的同步配置视图（不含明文令牌，故不实现 Debug）
#[derive(Clone, Default)]
pub struct Config {
    pub token_tail: Option<String>,
    pub gist_id: Option<String>,
}

/// 同步操作结果（含 Vault，故不实现 Debug）
pub enum Reply {
    /// 当前绑定与用户操作所针对的 Gist 不一致，没有发起网络请求。
    BindingChanged(Config),
    Validated,
    Pushed {
        created: Option<String>,
    },
    Pulled(Vault),
    Checked(bool),
}

/// 读取脱敏配置：令牌仅给尾号，Gist ID 必须为合法十六进制
pub fn config() -> Result<Config, String> {
    config_with(&SystemSecrets)
}

/// 保存或清除令牌（空串清除），回读确认后返回最新配置
pub fn set_token(value: &str) -> Result<Config, String> {
    set_token_with(&SystemSecrets, value)
}

/// 绑定或解绑 Gist ID（空串解绑），回读确认后返回最新配置
pub fn bind(value: &str) -> Result<Config, String> {
    bind_with(&SystemSecrets, value)
}

/// 执行一次同步 I/O；仅在正常构建中访问真实网络，其余构建固定返回 offline
pub fn execute(
    operation: Operation,
    vault: &Vault,
    proxy: &str,
    expected_gist: Option<&str>,
    validation_token: Option<&str>,
) -> Result<Reply, String> {
    #[cfg(any(feature = "migration-fixture", test))]
    {
        let _ = (operation, vault, proxy, expected_gist, validation_token);
        Err(ERR_OFFLINE.to_string())
    }
    #[cfg(all(not(feature = "migration-fixture"), not(test)))]
    {
        execute_with(
            &SystemSecrets,
            &SystemBackend,
            operation,
            vault,
            proxy,
            expected_gist,
            validation_token,
        )
    }
}

// ---------- 配置读写（凭据后端可注入，测试不触系统凭据） ----------

/// 凭据读写闭包抽象：键固定为 KEY_GITHUB_TOKEN / KEY_GIST_ID
trait Secrets {
    fn load(&self, key: &str) -> Result<Option<String>, String>;
    fn save(&self, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, key: &str) -> Result<(), String>;
}

/// 生产凭据后端：委托 keyden-core 的 secret_store
struct SystemSecrets;

impl Secrets for SystemSecrets {
    fn load(&self, key: &str) -> Result<Option<String>, String> {
        secret_store::load_string_checked(key).map_err(|_| ERR_SECRET.to_string())
    }

    fn save(&self, key: &str, value: &str) -> Result<(), String> {
        secret_store::save_string(key, value).map_err(|_| ERR_SECRET.to_string())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        secret_store::delete_key_checked(key).map_err(|_| ERR_SECRET.to_string())
    }
}

fn config_with(secrets: &dyn Secrets) -> Result<Config, String> {
    let token = read_token(secrets)?;
    let gist_id = read_gist_id(secrets)?;
    Ok(Config {
        token_tail: token.as_deref().and_then(tail_of),
        gist_id,
    })
}

fn set_token_with(secrets: &dyn Secrets, value: &str) -> Result<Config, String> {
    let token = value.trim();
    if token.is_empty() {
        secrets.delete(KEY_GITHUB_TOKEN)?;
        confirm_absent(secrets, KEY_GITHUB_TOKEN)?;
    } else {
        secrets.save(KEY_GITHUB_TOKEN, token)?;
        if secrets.load(KEY_GITHUB_TOKEN)?.as_deref() != Some(token) {
            return Err(ERR_SECRET_MISMATCH.to_string());
        }
    }
    config_with(secrets)
}

fn bind_with(secrets: &dyn Secrets, value: &str) -> Result<Config, String> {
    let id = value.trim();
    if id.is_empty() {
        secrets.delete(KEY_GIST_ID)?;
        confirm_absent(secrets, KEY_GIST_ID)?;
    } else {
        if !valid_gist_id(id) {
            return Err(ERR_INVALID_GIST_ID.to_string());
        }
        secrets.save(KEY_GIST_ID, id)?;
        if secrets.load(KEY_GIST_ID)?.as_deref() != Some(id) {
            return Err(ERR_SECRET_MISMATCH.to_string());
        }
    }
    config_with(secrets)
}

/// 删除后回读确认键已不存在
fn confirm_absent(secrets: &dyn Secrets, key: &str) -> Result<(), String> {
    if secrets.load(key)?.is_some() {
        return Err(ERR_SECRET_MISMATCH.to_string());
    }
    Ok(())
}

/// 读取已保存令牌：去空白后为空视为未配置
fn read_token(secrets: &dyn Secrets) -> Result<Option<String>, String> {
    let raw = secrets.load(KEY_GITHUB_TOKEN)?;
    Ok(raw
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty()))
}

/// 读取已保存 Gist ID：空视为未绑定，非空但非法直接报错（失败关闭）
fn read_gist_id(secrets: &dyn Secrets) -> Result<Option<String>, String> {
    let raw = secrets.load(KEY_GIST_ID)?;
    match raw
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
    {
        Some(id) if valid_gist_id(&id) => Ok(Some(id)),
        Some(_) => Err(ERR_INVALID_GIST_ID.to_string()),
        None => Ok(None),
    }
}

/// Gist ID：非空 ASCII 十六进制，最长 64
pub(crate) fn valid_gist_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= GIST_ID_MAX && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// 令牌尾号：仅最后 4 个字符；不足 5 个字符时只给等长掩码，绝不完整回显
fn tail_of(token: &str) -> Option<String> {
    let count = token.chars().count();
    if count == 0 {
        return None;
    }
    if count <= TOKEN_TAIL_LEN {
        return Some(std::iter::repeat(MASK).take(count).collect());
    }
    Some(token.chars().skip(count - TOKEN_TAIL_LEN).collect())
}

// ---------- 同步执行（网络后端可注入，测试不触网） ----------

/// 远端操作后端：生产实现委托 keyden-core 的 sync，测试注入假实现
trait Backend {
    fn validate_token(&self, token: &str, proxy: &str) -> Result<(), SyncError>;
    fn push(&self, vault: &Vault, cfg: &SyncConfig, force: bool) -> Result<PushOutcome, SyncError>;
    fn fetch(&self, gist_id: &str, cfg: &SyncConfig) -> Result<Vault, SyncError>;
}

/// 正常构建的真实网络后端；夹具与测试构建不定义，避免任何网络调用
#[cfg(all(not(feature = "migration-fixture"), not(test)))]
struct SystemBackend;

#[cfg(all(not(feature = "migration-fixture"), not(test)))]
impl Backend for SystemBackend {
    fn validate_token(&self, token: &str, proxy: &str) -> Result<(), SyncError> {
        keyden_core::sync::validate_token(token, proxy)
    }

    fn push(&self, vault: &Vault, cfg: &SyncConfig, force: bool) -> Result<PushOutcome, SyncError> {
        keyden_core::sync::push(vault, cfg, force)
    }

    fn fetch(&self, gist_id: &str, cfg: &SyncConfig) -> Result<Vault, SyncError> {
        keyden_core::sync::fetch_remote_vault(gist_id, cfg)
    }
}

fn execute_with(
    secrets: &dyn Secrets,
    backend: &dyn Backend,
    operation: Operation,
    vault: &Vault,
    proxy: &str,
    expected_gist: Option<&str>,
    validation_token: Option<&str>,
) -> Result<Reply, String> {
    let token = read_token(secrets)?;
    let gist_id = read_gist_id(secrets)?;

    // 用户确认创建（无 ID）和更新（已有 ID）是不同操作，不能因后台凭据改变而互换。
    if operation != Operation::Validate && gist_id.as_deref() != expected_gist {
        return Ok(Reply::BindingChanged(Config {
            token_tail: token.as_deref().and_then(tail_of),
            gist_id,
        }));
    }

    match operation {
        Operation::Validate => {
            // 优先使用非空临时令牌，否则回退到已保存令牌
            let temporary = validation_token
                .map(str::trim)
                .filter(|value| !value.is_empty());
            let candidate = match temporary {
                Some(value) => value.to_string(),
                None => token.ok_or_else(|| ERR_NO_TOKEN.to_string())?,
            };
            backend
                .validate_token(&candidate, proxy)
                .map_err(map_error)?;
            Ok(Reply::Validated)
        }
        Operation::Push | Operation::ForcePush => {
            // 仅确认过的新建操作允许缺少绑定；强制推送绝不退化为创建备份。
            let token = token.ok_or_else(|| ERR_NO_TOKEN.to_string())?;
            if operation == Operation::ForcePush && gist_id.is_none() {
                return Err(ERR_UNBOUND.to_owned());
            }
            let cfg = SyncConfig {
                token,
                gist_id,
                proxy: proxy.to_string(),
            };
            let outcome = backend
                .push(vault, &cfg, operation == Operation::ForcePush)
                .map_err(map_error)?;
            Ok(pushed(outcome))
        }
        Operation::AutoPush => {
            // 自动推送必须已绑定，绝不新建 Gist
            let gist_id = gist_id.ok_or_else(|| ERR_UNBOUND.to_string())?;
            let token = token.ok_or_else(|| ERR_NO_TOKEN.to_string())?;
            let cfg = SyncConfig {
                token,
                gist_id: Some(gist_id),
                proxy: proxy.to_string(),
            };
            let outcome = backend
                .push(vault, &cfg, false)
                .map_err(|error| match error {
                    SyncError::Api(408 | 500 | 502 | 503 | 504) => "temporary".to_owned(),
                    other => map_error(other),
                })?;
            Ok(pushed(outcome))
        }
        Operation::Pull => {
            let gist_id = gist_id.ok_or_else(|| ERR_UNBOUND.to_string())?;
            let token = token.ok_or_else(|| ERR_NO_TOKEN.to_string())?;
            let cfg = SyncConfig {
                token,
                gist_id: Some(gist_id.clone()),
                proxy: proxy.to_string(),
            };
            let remote = backend.fetch(&gist_id, &cfg).map_err(map_error)?;
            Ok(Reply::Pulled(remote))
        }
        Operation::Check => {
            let gist_id = gist_id.ok_or_else(|| ERR_UNBOUND.to_string())?;
            let token = token.ok_or_else(|| ERR_NO_TOKEN.to_string())?;
            let cfg = SyncConfig {
                token,
                gist_id: Some(gist_id.clone()),
                proxy: proxy.to_string(),
            };
            let remote = backend.fetch(&gist_id, &cfg).map_err(map_error)?;
            // 先报告普通推送会触发的保护，避免把同版本的不同内容说成已同步。
            if vault.tokens.is_empty() && !remote.tokens.is_empty() {
                return Err(ERR_EMPTY_LOCAL.to_owned());
            }
            if remote.vault_version == vault.vault_version && remote != *vault {
                return Err(ERR_CONFLICT.to_owned());
            }
            Ok(Reply::Checked(
                remote.vault_version > vault.vault_version || remote.updated_at > vault.updated_at,
            ))
        }
    }
}

fn pushed(outcome: PushOutcome) -> Reply {
    match outcome {
        PushOutcome::Created(id) => Reply::Pushed { created: Some(id) },
        PushOutcome::Updated(_) => Reply::Pushed { created: None },
    }
}

/// 核心错误映射为固定英文短码，绝不透传原始消息
fn map_error(err: SyncError) -> String {
    match err {
        SyncError::NoToken => ERR_NO_TOKEN,
        SyncError::NoGist => ERR_UNBOUND,
        SyncError::Api(401) => ERR_UNAUTHORIZED,
        SyncError::Api(403) => "forbidden",
        SyncError::Api(404) => ERR_NOT_FOUND,
        SyncError::Api(_) => ERR_API,
        SyncError::Network(message) => {
            if is_timeout(&message) {
                ERR_TIMEOUT
            } else {
                ERR_NETWORK
            }
        }
        SyncError::InvalidResponse => ERR_INVALID_RESPONSE,
        SyncError::InvalidContent => ERR_INVALID_CONTENT,
        SyncError::RemoteNewer => ERR_REMOTE_NEWER,
        SyncError::RemoteConflict => ERR_CONFLICT,
        SyncError::EmptyLocalWouldOverwriteRemote => ERR_EMPTY_LOCAL,
        SyncError::SyncInProgress => ERR_BUSY,
    }
    .to_string()
}

/// 核心只保留网络错误文本，按超时关键字归类
fn is_timeout(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("timed out") || lower.contains("timeout")
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    /// 内存凭据假实现：不触任何系统凭据
    struct FakeSecrets {
        values: RefCell<HashMap<String, String>>,
        fail_load: Cell<bool>,
        fail_save: Cell<bool>,
        drop_saves: Cell<bool>,
        sticky_delete: Cell<bool>,
    }

    impl FakeSecrets {
        fn new() -> Self {
            Self {
                values: RefCell::new(HashMap::new()),
                fail_load: Cell::new(false),
                fail_save: Cell::new(false),
                drop_saves: Cell::new(false),
                sticky_delete: Cell::new(false),
            }
        }

        fn with(pairs: &[(&str, &str)]) -> Self {
            let fake = Self::new();
            for (key, value) in pairs {
                fake.values
                    .borrow_mut()
                    .insert((*key).to_string(), (*value).to_string());
            }
            fake
        }

        fn get(&self, key: &str) -> Option<String> {
            self.values.borrow().get(key).cloned()
        }
    }

    impl Secrets for FakeSecrets {
        fn load(&self, key: &str) -> Result<Option<String>, String> {
            if self.fail_load.get() {
                return Err(ERR_SECRET.to_string());
            }
            Ok(self.get(key))
        }

        fn save(&self, key: &str, value: &str) -> Result<(), String> {
            if self.fail_save.get() {
                return Err(ERR_SECRET.to_string());
            }
            if !self.drop_saves.get() {
                self.values
                    .borrow_mut()
                    .insert(key.to_string(), value.to_string());
            }
            Ok(())
        }

        fn delete(&self, key: &str) -> Result<(), String> {
            if !self.sticky_delete.get() {
                self.values.borrow_mut().remove(key);
            }
            Ok(())
        }
    }

    /// 假远端：记录调用参数并返回预设结果
    struct FakeBackend {
        validate: RefCell<Option<Result<(), SyncError>>>,
        push: RefCell<Option<Result<PushOutcome, SyncError>>>,
        fetch: RefCell<Option<Result<Vault, SyncError>>>,
        validate_token_seen: RefCell<Option<String>>,
        push_calls: RefCell<Vec<(bool, Option<String>, String)>>,
        fetch_calls: RefCell<Vec<(String, String)>>,
    }

    impl FakeBackend {
        fn new() -> Self {
            Self {
                validate: RefCell::new(None),
                push: RefCell::new(None),
                fetch: RefCell::new(None),
                validate_token_seen: RefCell::new(None),
                push_calls: RefCell::new(Vec::new()),
                fetch_calls: RefCell::new(Vec::new()),
            }
        }

        fn validating(self, result: Result<(), SyncError>) -> Self {
            *self.validate.borrow_mut() = Some(result);
            self
        }

        fn pushing(self, result: Result<PushOutcome, SyncError>) -> Self {
            *self.push.borrow_mut() = Some(result);
            self
        }

        fn fetching(self, result: Result<Vault, SyncError>) -> Self {
            *self.fetch.borrow_mut() = Some(result);
            self
        }

        fn unexpected() -> SyncError {
            SyncError::Network("unexpected call".to_string())
        }
    }

    impl Backend for FakeBackend {
        fn validate_token(&self, token: &str, _proxy: &str) -> Result<(), SyncError> {
            *self.validate_token_seen.borrow_mut() = Some(token.to_string());
            self.validate
                .borrow_mut()
                .take()
                .unwrap_or_else(|| Err(Self::unexpected()))
        }

        fn push(
            &self,
            _vault: &Vault,
            cfg: &SyncConfig,
            force: bool,
        ) -> Result<PushOutcome, SyncError> {
            self.push_calls
                .borrow_mut()
                .push((force, cfg.gist_id.clone(), cfg.token.clone()));
            self.push
                .borrow_mut()
                .take()
                .unwrap_or_else(|| Err(Self::unexpected()))
        }

        fn fetch(&self, gist_id: &str, cfg: &SyncConfig) -> Result<Vault, SyncError> {
            self.fetch_calls
                .borrow_mut()
                .push((gist_id.to_string(), cfg.token.clone()));
            self.fetch
                .borrow_mut()
                .take()
                .unwrap_or_else(|| Err(Self::unexpected()))
        }
    }

    const TOKEN: &str = "ghp_token_9876";
    const GIST: &str = "abcdef123456";

    fn bound_secrets() -> FakeSecrets {
        FakeSecrets::with(&[(KEY_GITHUB_TOKEN, TOKEN), (KEY_GIST_ID, GIST)])
    }

    fn vault(version: i64, updated_at: f64) -> Vault {
        let mut value = Vault::new();
        value.vault_version = version;
        value.updated_at = updated_at;
        value
    }

    #[test]
    fn config_shows_only_last_four_chars() {
        let secrets = FakeSecrets::with(&[(KEY_GITHUB_TOKEN, "ghp_abcdefgh1234")]);
        let cfg = config_with(&secrets).unwrap();
        assert_eq!(cfg.token_tail.as_deref(), Some("1234"));
        assert_eq!(cfg.gist_id, None);

        let secrets = FakeSecrets::with(&[(KEY_GITHUB_TOKEN, "abcde")]);
        let cfg = config_with(&secrets).unwrap();
        assert_eq!(cfg.token_tail.as_deref(), Some("bcde"));

        let cfg = config_with(&FakeSecrets::new()).unwrap();
        assert_eq!(cfg.token_tail, None);
    }

    #[test]
    fn short_tokens_are_never_echoed_in_full() {
        for token in ["a", "ab", "abc", "abcd"] {
            let secrets = FakeSecrets::with(&[(KEY_GITHUB_TOKEN, token)]);
            let tail = config_with(&secrets)
                .unwrap()
                .token_tail
                .expect("短令牌仍应标记已配置");
            assert_ne!(tail, token, "短令牌不得完整返回");
            assert_eq!(tail.chars().count(), token.chars().count());
        }
    }

    #[test]
    fn stored_invalid_gist_id_is_rejected() {
        let secrets = FakeSecrets::with(&[(KEY_GIST_ID, "not-hex!")]);
        assert_eq!(
            config_with(&secrets).err(),
            Some("invalid_gist_id".to_string())
        );
    }

    #[test]
    fn set_token_saves_trimmed_value_and_confirms() {
        let secrets = FakeSecrets::new();
        let cfg = set_token_with(&secrets, "  ghp_token_9876  ").unwrap();
        assert_eq!(cfg.token_tail.as_deref(), Some("9876"));
        assert_eq!(secrets.get(KEY_GITHUB_TOKEN).as_deref(), Some(TOKEN));
    }

    #[test]
    fn set_token_empty_clears_and_confirms_readback() {
        let secrets = FakeSecrets::with(&[(KEY_GITHUB_TOKEN, TOKEN)]);
        let cfg = set_token_with(&secrets, "").unwrap();
        assert_eq!(cfg.token_tail, None);
        assert_eq!(secrets.get(KEY_GITHUB_TOKEN), None);

        let secrets = FakeSecrets::with(&[(KEY_GITHUB_TOKEN, TOKEN)]);
        let cfg = set_token_with(&secrets, "   ").unwrap();
        assert_eq!(cfg.token_tail, None);
        assert_eq!(secrets.get(KEY_GITHUB_TOKEN), None);
    }

    #[test]
    fn set_token_reports_readback_mismatch() {
        let secrets = FakeSecrets::new();
        secrets.drop_saves.set(true);
        assert_eq!(
            set_token_with(&secrets, TOKEN).err(),
            Some("secret_mismatch".to_string())
        );
    }

    #[test]
    fn clearing_reports_readback_mismatch() {
        let secrets = FakeSecrets::with(&[(KEY_GITHUB_TOKEN, TOKEN)]);
        secrets.sticky_delete.set(true);
        assert_eq!(
            set_token_with(&secrets, "").err(),
            Some("secret_mismatch".to_string())
        );

        let secrets = FakeSecrets::with(&[(KEY_GIST_ID, GIST)]);
        secrets.sticky_delete.set(true);
        assert_eq!(
            bind_with(&secrets, "").err(),
            Some("secret_mismatch".to_string())
        );
    }

    #[test]
    fn secret_store_failures_map_to_fixed_code() {
        let secrets = FakeSecrets::new();
        secrets.fail_load.set(true);
        assert_eq!(
            config_with(&secrets).err(),
            Some("secret_failed".to_string())
        );
        assert_eq!(
            set_token_with(&secrets, TOKEN).err(),
            Some("secret_failed".to_string())
        );
        assert_eq!(
            bind_with(&secrets, GIST).err(),
            Some("secret_failed".to_string())
        );

        let secrets = FakeSecrets::new();
        secrets.fail_save.set(true);
        assert_eq!(
            set_token_with(&secrets, TOKEN).err(),
            Some("secret_failed".to_string())
        );
    }

    #[test]
    fn bind_accepts_hex_up_to_64_and_rejects_others() {
        let secrets = FakeSecrets::new();
        let id32 = "a".repeat(32);
        let cfg = bind_with(&secrets, &format!("  {}  ", id32)).unwrap();
        assert_eq!(cfg.gist_id.as_deref(), Some(id32.as_str()));
        assert_eq!(secrets.get(KEY_GIST_ID).as_deref(), Some(id32.as_str()));
        assert!(secrets.get(KEY_GITHUB_TOKEN).is_none());

        let id64 = "0123456789abcdefABCDEF".repeat(3)[..64].to_string();
        let secrets = FakeSecrets::new();
        let cfg = bind_with(&secrets, &id64).unwrap();
        assert_eq!(cfg.gist_id.as_deref(), Some(id64.as_str()));

        let long = "a".repeat(65);
        for bad in ["xyz", "0x1234", "abc def", "é12", long.as_str()] {
            let secrets = FakeSecrets::new();
            assert_eq!(
                bind_with(&secrets, bad).err(),
                Some("invalid_gist_id".to_string()),
                "非法 ID 必须拒绝且不写入凭据"
            );
            assert_eq!(secrets.get(KEY_GIST_ID), None);
        }
    }

    #[test]
    fn bind_empty_clears_binding_and_confirms() {
        let secrets = FakeSecrets::with(&[(KEY_GIST_ID, GIST)]);
        let cfg = bind_with(&secrets, "").unwrap();
        assert_eq!(cfg.gist_id, None);
        assert_eq!(secrets.get(KEY_GIST_ID), None);

        let secrets = FakeSecrets::with(&[(KEY_GIST_ID, GIST)]);
        let cfg = bind_with(&secrets, "   ").unwrap();
        assert_eq!(cfg.gist_id, None);
        assert_eq!(secrets.get(KEY_GIST_ID), None);
    }

    #[test]
    fn bind_does_not_overwrite_on_invalid_id() {
        let secrets = FakeSecrets::with(&[(KEY_GIST_ID, GIST)]);
        assert_eq!(
            bind_with(&secrets, "zz").err(),
            Some("invalid_gist_id".to_string())
        );
        assert_eq!(secrets.get(KEY_GIST_ID).as_deref(), Some(GIST));
    }

    #[test]
    fn missing_binding_is_rejected_before_backend_call() {
        let secrets = FakeSecrets::with(&[(KEY_GITHUB_TOKEN, TOKEN)]);
        let backend = FakeBackend::new();
        let local = vault(1, 10.0);
        for operation in [
            Operation::AutoPush,
            Operation::ForcePush,
            Operation::Pull,
            Operation::Check,
        ] {
            assert_eq!(
                execute_with(&secrets, &backend, operation, &local, "", None, None).err(),
                Some("unbound".to_string()),
                "{:?} 缺绑定应返回 unbound",
                operation
            );
        }
        assert!(backend.push_calls.borrow().is_empty());
        assert!(backend.fetch_calls.borrow().is_empty());
    }

    #[test]
    fn missing_token_returns_fixed_code() {
        let backend = FakeBackend::new();
        let local = vault(1, 10.0);
        let empty = FakeSecrets::new();
        for operation in [Operation::Push, Operation::ForcePush, Operation::Validate] {
            assert_eq!(
                execute_with(&empty, &backend, operation, &local, "", None, None).err(),
                Some("no_token".to_string())
            );
        }
        let bound = FakeSecrets::with(&[(KEY_GIST_ID, GIST)]);
        for operation in [Operation::AutoPush, Operation::Pull, Operation::Check] {
            assert_eq!(
                execute_with(&bound, &backend, operation, &local, "", Some(GIST), None).err(),
                Some("no_token".to_string())
            );
        }
        assert!(backend.push_calls.borrow().is_empty());
        assert!(backend.fetch_calls.borrow().is_empty());
    }

    #[test]
    fn changed_binding_stops_all_gist_operations_before_any_request() {
        let unbound = FakeSecrets::with(&[(KEY_GITHUB_TOKEN, TOKEN)]);
        let bound = bound_secrets();
        let backend = FakeBackend::new();
        let local = vault(1, 10.);
        for operation in [
            Operation::Push,
            Operation::AutoPush,
            Operation::ForcePush,
            Operation::Check,
            Operation::Pull,
        ] {
            for (secrets, expected, actual) in [
                (&unbound, Some(GIST), None),
                (&bound, None, Some(GIST)),
                (&bound, Some("abc123"), Some(GIST)),
            ] {
                let result =
                    execute_with(secrets, &backend, operation, &local, "", expected, None).unwrap();
                let Reply::BindingChanged(config) = result else {
                    panic!("外部绑定变化应撤销本次操作")
                };
                assert_eq!(config.gist_id.as_deref(), actual);
                assert_eq!(config.token_tail.as_deref(), Some("9876"));
            }
        }
        assert!(backend.push_calls.borrow().is_empty());
        assert!(backend.fetch_calls.borrow().is_empty());
        assert!(backend.validate_token_seen.borrow().is_none());
    }

    #[test]
    fn manual_push_without_binding_creates_and_never_saves_id() {
        let secrets = FakeSecrets::with(&[(KEY_GITHUB_TOKEN, TOKEN)]);
        let backend = FakeBackend::new().pushing(Ok(PushOutcome::Created("abc123".to_string())));
        let local = vault(2, 10.0);
        let reply =
            execute_with(&secrets, &backend, Operation::Push, &local, "", None, None).unwrap();
        match reply {
            Reply::Pushed { created: Some(id) } => assert_eq!(id, "abc123"),
            _ => panic!("手动推送新建应返回 created"),
        }
        assert_eq!(secrets.get(KEY_GIST_ID), None, "execute 不得保存新 ID");
        let calls = backend.push_calls.borrow();
        assert_eq!(calls.len(), 1);
        assert!(!calls[0].0, "普通推送 force 为 false");
        assert_eq!(calls[0].1, None, "无绑定推送 gist_id 为空");
        assert_eq!(calls[0].2, TOKEN);
    }

    #[test]
    fn push_and_force_push_pass_expected_flags() {
        let secrets = bound_secrets();
        let local = vault(3, 10.0);

        let backend = FakeBackend::new().pushing(Ok(PushOutcome::Updated(GIST.to_string())));
        let reply = execute_with(
            &secrets,
            &backend,
            Operation::Push,
            &local,
            "",
            Some(GIST),
            None,
        )
        .unwrap();
        assert!(matches!(reply, Reply::Pushed { created: None }));
        let calls = backend.push_calls.borrow();
        assert_eq!(calls.len(), 1);
        assert!(!calls[0].0, "普通推送不强制");
        assert_eq!(calls[0].1.as_deref(), Some(GIST));

        let backend = FakeBackend::new().pushing(Ok(PushOutcome::Updated(GIST.to_string())));
        let reply = execute_with(
            &secrets,
            &backend,
            Operation::ForcePush,
            &local,
            "",
            Some(GIST),
            None,
        )
        .unwrap();
        assert!(matches!(reply, Reply::Pushed { created: None }));
        assert!(backend.push_calls.borrow()[0].0, "仅 ForcePush 强制");
    }

    #[test]
    fn auto_only_retries_temporary_server_failures() {
        for (status, expected) in [
            (408, "temporary"),
            (503, "temporary"),
            (401, "unauthorized"),
            (403, "forbidden"),
            (404, "not_found"),
        ] {
            let backend = FakeBackend::new().pushing(Err(SyncError::Api(status)));
            let result = execute_with(
                &bound_secrets(),
                &backend,
                Operation::AutoPush,
                &vault(1, 0.),
                "",
                Some(GIST),
                None,
            );
            assert_eq!(result.err().as_deref(), Some(expected));
        }
    }

    #[test]
    fn auto_push_requires_binding_and_never_creates() {
        let bound = bound_secrets();
        let local = vault(4, 10.0);
        let backend = FakeBackend::new().pushing(Ok(PushOutcome::Updated(GIST.to_string())));
        let reply = execute_with(
            &bound,
            &backend,
            Operation::AutoPush,
            &local,
            "",
            Some(GIST),
            None,
        )
        .unwrap();
        assert!(matches!(reply, Reply::Pushed { created: None }));
        let calls = backend.push_calls.borrow();
        assert_eq!(calls.len(), 1);
        assert!(!calls[0].0);
        assert_eq!(
            calls[0].1.as_deref(),
            Some(GIST),
            "自动推送必须携带绑定 ID，核心不会新建"
        );

        let unbound = FakeSecrets::with(&[(KEY_GITHUB_TOKEN, TOKEN)]);
        let backend = FakeBackend::new();
        assert_eq!(
            execute_with(
                &unbound,
                &backend,
                Operation::AutoPush,
                &local,
                "",
                None,
                None
            )
            .err(),
            Some("unbound".to_string())
        );
        assert!(backend.push_calls.borrow().is_empty());
    }

    #[test]
    fn unauthorized_maps_to_fixed_code() {
        let secrets = bound_secrets();
        let local = vault(1, 10.0);

        let backend = FakeBackend::new().validating(Err(SyncError::Api(401)));
        assert_eq!(
            execute_with(
                &secrets,
                &backend,
                Operation::Validate,
                &local,
                "",
                None,
                None
            )
            .err(),
            Some("unauthorized".to_string())
        );

        let backend = FakeBackend::new().pushing(Err(SyncError::Api(401)));
        assert_eq!(
            execute_with(
                &secrets,
                &backend,
                Operation::Push,
                &local,
                "",
                Some(GIST),
                None
            )
            .err(),
            Some("unauthorized".to_string())
        );

        let backend = FakeBackend::new().fetching(Err(SyncError::Api(401)));
        assert_eq!(
            execute_with(
                &secrets,
                &backend,
                Operation::Pull,
                &local,
                "",
                Some(GIST),
                None
            )
            .err(),
            Some("unauthorized".to_string())
        );
    }

    #[test]
    fn timeout_and_network_failures_map_to_fixed_codes() {
        let secrets = bound_secrets();
        let local = vault(1, 10.0);

        let backend = FakeBackend::new().validating(Err(SyncError::Network(
            "timed out reading response".to_string(),
        )));
        assert_eq!(
            execute_with(
                &secrets,
                &backend,
                Operation::Validate,
                &local,
                "",
                None,
                None
            )
            .err(),
            Some("timeout".to_string())
        );

        let backend =
            FakeBackend::new().fetching(Err(SyncError::Network("operation timeout".to_string())));
        assert_eq!(
            execute_with(
                &secrets,
                &backend,
                Operation::Pull,
                &local,
                "",
                Some(GIST),
                None
            )
            .err(),
            Some("timeout".to_string())
        );

        let backend = FakeBackend::new().pushing(Err(SyncError::Network(
            "connection refused via http://127.0.0.1:1080".to_string(),
        )));
        let error = execute_with(
            &secrets,
            &backend,
            Operation::Push,
            &local,
            "",
            Some(GIST),
            None,
        )
        .err()
        .unwrap();
        assert_eq!(error, "network");
        assert!(!error.contains("127.0.0.1"), "错误不得泄漏代理地址");
    }

    #[test]
    fn push_conflicts_map_to_fixed_codes() {
        let secrets = bound_secrets();
        let local = vault(1, 10.0);
        for (error, code) in [
            (SyncError::RemoteConflict, "conflict"),
            (SyncError::RemoteNewer, "remote_newer"),
            (SyncError::EmptyLocalWouldOverwriteRemote, "empty_local"),
            (SyncError::SyncInProgress, "busy"),
            (SyncError::InvalidContent, "invalid_content"),
            (SyncError::InvalidResponse, "invalid_response"),
            (SyncError::Api(500), "api_error"),
            (SyncError::Api(404), "not_found"),
            (SyncError::NoToken, "no_token"),
            (SyncError::NoGist, "unbound"),
        ] {
            let backend = FakeBackend::new().pushing(Err(error));
            assert_eq!(
                execute_with(
                    &secrets,
                    &backend,
                    Operation::Push,
                    &local,
                    "",
                    Some(GIST),
                    None
                )
                .err(),
                Some(code.to_string()),
                "错误 {code} 映射不符"
            );
        }
    }

    #[test]
    fn pull_returns_remote_vault_and_check_compares_version_or_time() {
        let secrets = bound_secrets();
        let local = vault(5, 100.0);

        let remote_new = vault(6, 90.0);
        let backend = FakeBackend::new().fetching(Ok(remote_new.clone()));
        let reply = execute_with(
            &secrets,
            &backend,
            Operation::Pull,
            &local,
            "",
            Some(GIST),
            None,
        )
        .unwrap();
        match reply {
            Reply::Pulled(remote) => assert_eq!(remote, remote_new),
            _ => panic!("拉取应返回远端 Vault"),
        }
        let calls = backend.fetch_calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, GIST);
        assert_eq!(calls[0].1, TOKEN);
        drop(calls);

        // 版本更高
        let backend = FakeBackend::new().fetching(Ok(vault(6, 90.0)));
        let reply = execute_with(
            &secrets,
            &backend,
            Operation::Check,
            &local,
            "",
            Some(GIST),
            None,
        )
        .unwrap();
        assert!(matches!(reply, Reply::Checked(true)));

        // 版本较低但远端更新时间更晚
        let backend = FakeBackend::new().fetching(Ok(vault(4, 101.0)));
        let reply = execute_with(
            &secrets,
            &backend,
            Operation::Check,
            &local,
            "",
            Some(GIST),
            None,
        )
        .unwrap();
        assert!(matches!(reply, Reply::Checked(true)));

        // 同版本内容出现差异时，优先报告冲突。
        for time in [99., 101.] {
            let backend = FakeBackend::new().fetching(Ok(vault(5, time)));
            assert_eq!(
                execute_with(
                    &secrets,
                    &backend,
                    Operation::Check,
                    &local,
                    "",
                    Some(GIST),
                    None
                )
                .err(),
                Some(ERR_CONFLICT.to_owned())
            );
        }
        let mut nonempty = vault(6, 101.);
        nonempty
            .tokens
            .push(keyden_core::models::Token::new("fixture", "", "", ""));
        let backend = FakeBackend::new().fetching(Ok(nonempty));
        assert_eq!(
            execute_with(
                &secrets,
                &backend,
                Operation::Check,
                &local,
                "",
                Some(GIST),
                None
            )
            .err(),
            Some(ERR_EMPTY_LOCAL.to_owned())
        );

        // 内容一致
        let backend = FakeBackend::new().fetching(Ok(local.clone()));
        let reply = execute_with(
            &secrets,
            &backend,
            Operation::Check,
            &local,
            "",
            Some(GIST),
            None,
        )
        .unwrap();
        assert!(matches!(reply, Reply::Checked(false)));

        // 检查失败必须返回固定码而非静默 false
        let backend = FakeBackend::new().fetching(Err(SyncError::Api(500)));
        assert_eq!(
            execute_with(
                &secrets,
                &backend,
                Operation::Check,
                &local,
                "",
                Some(GIST),
                None
            )
            .err(),
            Some("api_error".to_string())
        );
    }

    #[test]
    fn validate_prefers_temporary_token_then_saved() {
        let local = vault(1, 10.0);
        let secrets = FakeSecrets::with(&[(KEY_GITHUB_TOKEN, "ghp_saved_1111")]);

        let backend = FakeBackend::new().validating(Ok(()));
        let reply = execute_with(
            &secrets,
            &backend,
            Operation::Validate,
            &local,
            "",
            None,
            Some("  ghp_temp_2222  "),
        )
        .unwrap();
        assert!(matches!(reply, Reply::Validated));
        assert_eq!(
            backend.validate_token_seen.borrow().as_deref(),
            Some("ghp_temp_2222")
        );

        let backend = FakeBackend::new().validating(Ok(()));
        let reply = execute_with(
            &secrets,
            &backend,
            Operation::Validate,
            &local,
            "",
            None,
            Some("   "),
        )
        .unwrap();
        assert!(matches!(reply, Reply::Validated));
        assert_eq!(
            backend.validate_token_seen.borrow().as_deref(),
            Some("ghp_saved_1111"),
            "空白临时令牌应回退到已保存值"
        );

        let backend = FakeBackend::new().validating(Ok(()));
        let reply = execute_with(
            &secrets,
            &backend,
            Operation::Validate,
            &local,
            "",
            None,
            None,
        )
        .unwrap();
        assert!(matches!(reply, Reply::Validated));
        assert_eq!(
            backend.validate_token_seen.borrow().as_deref(),
            Some("ghp_saved_1111")
        );

        // 没有已保存令牌时仅凭临时令牌校验
        let empty = FakeSecrets::new();
        let backend = FakeBackend::new().validating(Ok(()));
        let reply = execute_with(
            &empty,
            &backend,
            Operation::Validate,
            &local,
            "",
            None,
            Some("ghp_temp_2222"),
        )
        .unwrap();
        assert!(matches!(reply, Reply::Validated));
        assert_eq!(
            backend.validate_token_seen.borrow().as_deref(),
            Some("ghp_temp_2222")
        );
    }

    #[test]
    fn validate_failure_passes_through_fixed_code() {
        let secrets = FakeSecrets::with(&[(KEY_GITHUB_TOKEN, TOKEN)]);
        let local = vault(1, 10.0);
        let backend = FakeBackend::new().validating(Err(SyncError::Api(500)));
        assert_eq!(
            execute_with(
                &secrets,
                &backend,
                Operation::Validate,
                &local,
                "",
                None,
                None
            )
            .err(),
            Some("api_error".to_string())
        );
    }

    #[test]
    fn execute_is_offline_in_test_build() {
        let local = vault(1, 10.0);
        for operation in [
            Operation::AutoPush,
            Operation::Push,
            Operation::ForcePush,
            Operation::Pull,
            Operation::Validate,
            Operation::Check,
        ] {
            assert_eq!(
                execute(operation, &local, "http://127.0.0.1:1080", None, None).err(),
                Some("offline".to_string()),
                "{:?} 在非正常构建下必须返回 offline",
                operation
            );
        }
        assert_eq!(
            execute(Operation::Validate, &local, "", None, Some("ghp_temp_2222"),).err(),
            Some("offline".to_string())
        );
    }
}
