//! GitHub Gist 同步，对齐 GistSyncService.swift：
//! 私有 Gist 文件 keyden_vault.json，负载为明文 Vault JSON（与 macOS 版互通）。

use serde_json::json;

use crate::models::Vault;

pub const GIST_FILE_NAME: &str = "keyden_vault.json";
pub const GIST_DESCRIPTION: &str = "keyden vault backup";
const API_BASE: &str = "https://api.github.com";

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("未配置 GitHub Token")]
    NoToken,
    #[error("尚未绑定 Gist，请先创建或绑定")]
    NoGist,
    #[error("网络错误: {0}")]
    Network(String),
    #[error("GitHub API 错误（状态 {0}）")]
    Api(u16),
    #[error("GitHub 响应格式异常")]
    InvalidResponse,
    #[error("Gist 中的保管库内容无效")]
    InvalidContent,
    #[error("远端保管库较新，请先拉取")]
    RemoteNewer,
    #[error("远端保管库有变更，请先拉取再推送")]
    RemoteConflict,
    #[error("本地保管库为空但远端有数据，请先拉取")]
    EmptyLocalWouldOverwriteRemote,
    #[error("同步正在进行中")]
    SyncInProgress,
}

/// 同步配置（token 从凭据管理器取；proxy 供 Agent 构建）
pub struct SyncConfig {
    pub token: String,
    pub gist_id: Option<String>,
    /// 形如 http://127.0.0.1:11803；空串表示不走显式代理（仍读环境变量）
    pub proxy: String,
}

fn agent_builder() -> ureq::AgentBuilder {
    ureq::AgentBuilder::new()
        .user_agent("keyden")
        .timeout_connect(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(30))
}

fn build_agent(proxy: &str) -> Result<ureq::Agent, SyncError> {
    // 令牌仅设置在请求上。显式代理限定在单次操作内，避免切换配置时复用旧连接。
    static DIRECT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let explicit = proxy.trim();
    if !explicit.is_empty() {
        let p = ureq::Proxy::new(explicit).map_err(|e| SyncError::Network(e.to_string()))?;
        return Ok(agent_builder().proxy(p).build());
    }
    Ok(DIRECT.get_or_init(|| agent_builder().build()).clone())
}

fn api_get(agent: &ureq::Agent, path: &str, token: &str) -> Result<serde_json::Value, SyncError> {
    let resp = agent
        .get(&format!("{}{}", API_BASE, path))
        .set("Authorization", &format!("Bearer {}", token))
        .set("Accept", "application/vnd.github+json")
        .call();
    let resp = check(resp)?;
    resp.into_json().map_err(|_| SyncError::InvalidResponse)
}

fn check(resp: Result<ureq::Response, ureq::Error>) -> Result<ureq::Response, SyncError> {
    match resp {
        Ok(r) => Ok(r),
        Err(ureq::Error::Status(code, r)) => {
            // 401/404 等带响应体，读出来辅助排错
            let _ = r.into_string();
            Err(SyncError::Api(code))
        }
        Err(e) => Err(SyncError::Network(e.to_string())),
    }
}

/// 校验 PAT（GET /user 返回 200）
pub fn validate_token(token: &str, proxy: &str) -> Result<(), SyncError> {
    let agent = build_agent(proxy)?;
    let resp = agent
        .get(&format!("{}/user", API_BASE))
        .set("Authorization", &format!("Bearer {}", token))
        .set("Accept", "application/vnd.github+json")
        .call();
    match check(resp) {
        Ok(_) => Ok(()),
        Err(SyncError::Api(code)) => Err(SyncError::Api(code)),
        Err(e) => Err(e),
    }
}

/// 创建私有 Gist，返回 gist id
pub fn create_gist(content: &str, cfg: &SyncConfig) -> Result<String, SyncError> {
    let agent = build_agent(&cfg.proxy)?;
    let body = json!({
        "description": GIST_DESCRIPTION,
        "public": false,
        "files": { GIST_FILE_NAME: { "content": content } }
    });
    let resp = agent
        .post(&format!("{}/gists", API_BASE))
        .set("Authorization", &format!("Bearer {}", cfg.token))
        .set("Accept", "application/vnd.github+json")
        .send_json(body);
    let resp = check(resp)?;
    let json: serde_json::Value = resp.into_json().map_err(|_| SyncError::InvalidResponse)?;
    json.get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or(SyncError::InvalidResponse)
}

/// 更新既有 Gist 内容
pub fn update_gist(id: &str, content: &str, cfg: &SyncConfig) -> Result<(), SyncError> {
    let agent = build_agent(&cfg.proxy)?;
    update_with(&agent, id, content, cfg)
}

fn update_with(
    agent: &ureq::Agent,
    id: &str,
    content: &str,
    cfg: &SyncConfig,
) -> Result<(), SyncError> {
    let body = json!({
        "files": { GIST_FILE_NAME: { "content": content } }
    });
    let resp = agent
        .patch(&format!("{}/gists/{}", API_BASE, id))
        .set("Authorization", &format!("Bearer {}", cfg.token))
        .set("Accept", "application/vnd.github+json")
        .send_json(body);
    let response = check(resp)?;
    // 读取有界响应以便复用连接，已确认成功的 PATCH 不因丢弃响应体失败而重发。
    use std::io::Read;
    let _ = std::io::copy(
        &mut response.into_reader().take(2 * 1024 * 1024),
        &mut std::io::sink(),
    );
    Ok(())
}

/// 读取 Gist 文件内容
pub fn fetch_gist(id: &str, cfg: &SyncConfig) -> Result<String, SyncError> {
    let agent = build_agent(&cfg.proxy)?;
    fetch_with(&agent, id, cfg)
}

fn fetch_with(agent: &ureq::Agent, id: &str, cfg: &SyncConfig) -> Result<String, SyncError> {
    let mut json = api_get(agent, &format!("/gists/{}", id), &cfg.token)?;
    match json
        .pointer_mut(&format!("/files/{}/content", GIST_FILE_NAME))
        .map(serde_json::Value::take)
    {
        Some(serde_json::Value::String(text)) => Ok(text),
        _ => Err(SyncError::InvalidResponse),
    }
}

/// 拉取并解析远端 Vault
pub fn fetch_remote_vault(id: &str, cfg: &SyncConfig) -> Result<Vault, SyncError> {
    let content = fetch_gist(id, cfg)?;
    serde_json::from_str::<Vault>(&content).map_err(|_| SyncError::InvalidContent)
}

/// 推送本地 Vault。force=false 时执行远端冲突检查——对齐 push(force:) 逻辑
pub fn push(local: &Vault, cfg: &SyncConfig, force: bool) -> Result<PushOutcome, SyncError> {
    match &cfg.gist_id {
        Some(gist_id) => {
            let agent = build_agent(&cfg.proxy)?;
            if !force {
                let text = fetch_with(&agent, gist_id, cfg)?;
                let remote = serde_json::from_str(&text).map_err(|_| SyncError::InvalidContent)?;
                if !needs_update(local, &remote)? {
                    return Ok(PushOutcome::Updated(gist_id.clone()));
                }
            }
            let content = serde_json::to_string(local).map_err(|_| SyncError::InvalidContent)?;
            update_with(&agent, gist_id, &content, cfg)?;
            Ok(PushOutcome::Updated(gist_id.clone()))
        }
        None => {
            let content = serde_json::to_string(local).map_err(|_| SyncError::InvalidContent)?;
            let id = create_gist(&content, cfg)?;
            Ok(PushOutcome::Created(id))
        }
    }
}

/// 网络超时后前一请求可能已经生效。普通推送始终先读远端，相同内容直接结束。
fn needs_update(local: &Vault, remote: &Vault) -> Result<bool, SyncError> {
    if local.tokens.is_empty() && !remote.tokens.is_empty() {
        return Err(SyncError::EmptyLocalWouldOverwriteRemote);
    }
    if remote.vault_version > local.vault_version {
        return Err(SyncError::RemoteNewer);
    }
    if remote.vault_version == local.vault_version {
        if remote == local {
            return Ok(false);
        }
        return Err(SyncError::RemoteConflict);
    }
    if remote.updated_at > local.updated_at {
        return Err(SyncError::RemoteNewer);
    }
    Ok(true)
}

/// 推送结果：既有 Gist 已同步 / 新建了 Gist（调用方应保存新 id）
#[must_use]
pub enum PushOutcome {
    Updated(String),
    Created(String),
}

impl PushOutcome {
    pub fn gist_id(&self) -> &str {
        match self {
            PushOutcome::Updated(id) | PushOutcome::Created(id) => id,
        }
    }
}

/// 检查远端是否较新（启动提示用）
pub fn check_remote_newer(local: &Vault, cfg: &SyncConfig) -> bool {
    let Some(gist_id) = &cfg.gist_id else {
        return false;
    };
    match fetch_remote_vault(gist_id, cfg) {
        Ok(remote) => {
            remote.vault_version > local.vault_version
                || (remote.updated_at > local.updated_at && remote != *local)
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Token;

    #[test]
    fn retry_skips_identical_remote_but_preserves_all_conflict_guards() {
        let mut local = Vault::new();
        let mut remote = local.clone();
        assert!(!needs_update(&local, &remote).unwrap());
        remote.updated_at += 1.;
        assert!(matches!(
            needs_update(&local, &remote),
            Err(SyncError::RemoteConflict)
        ));
        local.vault_version += 1;
        assert!(matches!(
            needs_update(&local, &remote),
            Err(SyncError::RemoteNewer)
        ));
        local.updated_at = remote.updated_at;
        assert!(needs_update(&local, &remote).unwrap());
        remote
            .tokens
            .push(crate::models::Token::new("fixture", "", "", ""));
        assert!(matches!(
            needs_update(&local, &remote),
            Err(SyncError::EmptyLocalWouldOverwriteRemote)
        ));
    }

    #[test]
    fn gist_payload_is_plain_vault_json() {
        let mut vault = Vault::new();
        vault
            .add_token(Token::new("GitHub", "a@b.c", "", "JBSWY3DP"))
            .unwrap();
        let json = serde_json::to_string(&vault).unwrap();
        // 负载字段名与 Swift 版一致（跨平台互通的关键）
        assert!(json.contains("\"vaultVersion\""));
        assert!(json.contains("\"schemaVersion\""));
        assert!(json.contains("\"sortOrder\""));
        assert!(json.contains("\"isPinned\""));
        assert!(json.contains("\"updatedAt\""));
    }
}
