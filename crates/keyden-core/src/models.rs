//! 数据模型，逐字段镜像 macOS 版 Token.swift。
//! JSON 字段名与顺序保持一致；`updatedAt` 为 Swift Date 的
//! 2001 纪元双精度秒数，保证 Gist 同步负载跨平台互通。

use crate::base32;
use crate::swift_now;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod edit;
pub use edit::BatchStats;

/// TOTP 哈希算法（serde 大写命名，与 Swift rawValue 一致）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TOTPAlgorithm {
    Sha1,
    Sha256,
    Sha512,
}

impl TOTPAlgorithm {
    pub fn as_str(&self) -> &'static str {
        match self {
            TOTPAlgorithm::Sha1 => "SHA1",
            TOTPAlgorithm::Sha256 => "SHA256",
            TOTPAlgorithm::Sha512 => "SHA512",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.to_uppercase().as_str() {
            "SHA256" => TOTPAlgorithm::Sha256,
            "SHA512" => TOTPAlgorithm::Sha512,
            _ => TOTPAlgorithm::Sha1,
        }
    }
}

impl Default for TOTPAlgorithm {
    fn default() -> Self {
        TOTPAlgorithm::Sha1
    }
}

/// 单个 TOTP 账户
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Token {
    pub id: String,
    pub issuer: String,
    pub account: String,
    pub label: String,
    pub secret: String, // Base32
    pub digits: i32,
    pub period: i32,
    pub algorithm: TOTPAlgorithm,
    pub sort_order: i32,
    #[serde(default)]
    pub is_pinned: bool,
    pub updated_at: f64,
}

impl Token {
    pub fn new(issuer: &str, account: &str, label: &str, secret: &str) -> Self {
        Self::with_options(issuer, account, label, secret, 6, 30, TOTPAlgorithm::Sha1)
    }

    pub fn with_options(
        issuer: &str,
        account: &str,
        label: &str,
        secret: &str,
        digits: i32,
        period: i32,
        algorithm: TOTPAlgorithm,
    ) -> Self {
        Token {
            id: Uuid::new_v4().to_string(),
            issuer: issuer.to_string(),
            account: account.to_string(),
            label: label.to_string(),
            secret: base32::normalize(secret),
            digits,
            period,
            algorithm,
            sort_order: 0,
            is_pinned: false,
            updated_at: swift_now(),
        }
    }

    /// 清理显示字符串中的控制字符——对齐 cleanDisplayString
    fn clean_display(s: &str) -> String {
        s.trim().replace(['\n', '\r'], "")
    }

    /// 显示名：label > "issuer (account)" > issuer > account > "Unknown"
    pub fn display_name(&self) -> String {
        if !self.label.is_empty() {
            return Self::clean_display(&self.label);
        }
        let issuer = Self::clean_display(&self.issuer);
        let account = Self::clean_display(&self.account);

        if !issuer.is_empty() && !account.is_empty() {
            format!("{} ({})", issuer, account)
        } else if !issuer.is_empty() {
            issuer
        } else if !account.is_empty() {
            account
        } else {
            "Unknown".to_string()
        }
    }

    /// CLI 显示名：`issuer:account`，account 为空时只显示 issuer
    pub fn cli_name(&self) -> String {
        let name = if self.account.is_empty() {
            self.issuer.clone()
        } else {
            format!("{}:{}", self.issuer, self.account)
        };
        if name.trim().is_empty() {
            self.display_name()
        } else {
            name
        }
    }

    /// 生成 otpauth:// URL——对齐 Token.otpauthURL（冒号不编码、默认参数省略）
    pub fn otpauth_url(&self) -> String {
        use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};

        // 等价于 Foundation urlPathAllowed 去掉 ':'：允许 ! $ & ' ( ) * + , ; = @ - . _ ~ 与字母数字
        const PATH_SET: &AsciiSet = &CONTROLS
            .add(b' ')
            .add(b'"')
            .add(b'#')
            .add(b'%')
            .add(b'<')
            .add(b'>')
            .add(b'[')
            .add(b']')
            .add(b'^')
            .add(b'`')
            .add(b'{')
            .add(b'}')
            .add(b'|')
            .add(b'\\')
            .add(b'?')
            .add(b'/');

        // 查询参数值使用严格编码（保证往返解析无歧义）
        const QUERY_SET: &AsciiSet = &CONTROLS
            .add(b' ')
            .add(b'"')
            .add(b'#')
            .add(b'%')
            .add(b'&')
            .add(b'+')
            .add(b'/')
            .add(b'<')
            .add(b'>')
            .add(b'=')
            .add(b'?')
            .add(b'@')
            .add(b'[')
            .add(b']')
            .add(b'^')
            .add(b'`')
            .add(b'{')
            .add(b'}')
            .add(b'|')
            .add(b'\\')
            .add(b'\'')
            .add(b':')
            .add(b';')
            .add(b',');

        let label_part: String = if !self.issuer.is_empty() && !self.account.is_empty() {
            format!("{}:{}", self.issuer, self.account)
        } else if !self.issuer.is_empty() {
            self.issuer.clone()
        } else if !self.account.is_empty() {
            self.account.clone()
        } else {
            "Unknown".to_string()
        };
        let encoded_label = utf8_percent_encode(&label_part, PATH_SET).to_string();

        let mut parts = vec![format!("secret={}", self.secret)];
        if !self.issuer.is_empty() {
            parts.push(format!(
                "issuer={}",
                utf8_percent_encode(&self.issuer, QUERY_SET)
            ));
        }
        if self.digits != 6 {
            parts.push(format!("digits={}", self.digits));
        }
        if self.period != 30 {
            parts.push(format!("period={}", self.period));
        }
        if self.algorithm != TOTPAlgorithm::Sha1 {
            parts.push(format!("algorithm={}", self.algorithm.as_str()));
        }

        format!("otpauth://totp/{}?{}", encoded_label, parts.join("&"))
    }

    /// 生成 CLI 命令提示——对齐 Token.cliCommand
    pub fn cli_command(&self) -> String {
        let identifier: String = if !self.issuer.is_empty() && !self.account.is_empty() {
            format!("{}:{}", self.issuer, self.account)
        } else if !self.issuer.is_empty() {
            self.issuer.clone()
        } else if !self.account.is_empty() {
            self.account.clone()
        } else {
            self.display_name()
        };

        let needs_quotes =
            identifier.contains(' ') || identifier.contains('"') || identifier.contains('\'');
        let escaped = identifier.replace('"', "\\\"");

        if needs_quotes {
            format!("keyden get \"{}\"", escaped)
        } else {
            format!("keyden get {}", identifier)
        }
    }
}

/// 保管库
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Vault {
    pub tokens: Vec<Token>,
    pub vault_version: i64,
    pub schema_version: i64,
    pub updated_at: f64,
}

impl Vault {
    pub const CURRENT_SCHEMA_VERSION: i64 = 1;

    pub fn new() -> Self {
        Vault {
            tokens: Vec::new(),
            vault_version: 1,
            schema_version: Vault::CURRENT_SCHEMA_VERSION,
            updated_at: swift_now(),
        }
    }

    pub fn increment_version(&mut self) {
        self.vault_version += 1;
        self.updated_at = swift_now();
    }

    /// 规范化 secret 是否已存在（去重判定）
    pub fn is_duplicate(&self, secret: &str) -> bool {
        let normalized = base32::normalize(secret);
        self.tokens.iter().any(|t| t.secret == normalized)
    }

    pub fn add_token(&mut self, token: Token) -> Result<(), VaultError> {
        if self.is_duplicate(&token.secret) {
            return Err(VaultError::DuplicateToken);
        }
        self.append_validated(token);
        Ok(())
    }

    pub fn update_token(&mut self, token: Token) -> Result<(), VaultError> {
        let idx = self
            .tokens
            .iter()
            .position(|t| t.id == token.id)
            .ok_or(VaultError::TokenNotFound)?;
        let mut t = token;
        t.updated_at = swift_now();
        self.tokens[idx] = t;
        Ok(())
    }

    pub fn delete_token(&mut self, id: &str) -> Result<(), VaultError> {
        let before = self.tokens.len();
        self.tokens.retain(|t| t.id != id);
        if self.tokens.len() == before {
            return Err(VaultError::TokenNotFound);
        }
        Ok(())
    }

    pub fn clear_tokens(&mut self) {
        self.tokens.clear();
    }

    /// 移动 token（拖拽重排）并重写全部 sortOrder
    pub fn move_token(&mut self, from: usize, to: usize) {
        if from >= self.tokens.len() || to > self.tokens.len() {
            return;
        }
        let token = self.tokens.remove(from);
        let insert_at = if to > from { to - 1 } else { to };
        self.tokens.insert(insert_at.min(self.tokens.len()), token);
        for (i, t) in self.tokens.iter_mut().enumerate() {
            t.sort_order = i as i32;
        }
    }

    /// 置顶/取消置顶
    pub fn toggle_pin(&mut self, id: &str) -> Result<(), VaultError> {
        let t = self
            .tokens
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or(VaultError::TokenNotFound)?;
        t.is_pinned = !t.is_pinned;
        t.updated_at = swift_now();
        Ok(())
    }

    /// 排序视图：pinned 优先，组内按 sortOrder
    pub fn sorted_tokens(&self) -> Vec<&Token> {
        let mut tokens: Vec<&Token> = self.tokens.iter().collect();
        tokens.sort_by(|a, b| {
            b.is_pinned
                .cmp(&a.is_pinned)
                .then(a.sort_order.cmp(&b.sort_order))
        });
        tokens
    }
}

impl Default for Vault {
    fn default() -> Self {
        Vault::new()
    }
}

/// 加密保管库文件容器（Data 字段以 base64 字符串存储，同 Swift JSONEncoder）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedVault {
    pub version: i64,
    pub salt: String,
    pub iterations: i64,
    pub nonce: String,
    pub ciphertext: String,
    pub tag: String,
}

impl EncryptedVault {
    pub const CURRENT_VERSION: i64 = 1;
}

/// 解析后的 otpauth URL——对齐 OTPAuthURL.parse
#[derive(Debug, Clone, PartialEq)]
pub struct OTPAuthURL {
    pub kind: String, // "totp" | "hotp"（一律按 TOTP 处理，与原版一致）
    pub issuer: String,
    pub account: String,
    pub secret: String,
    pub digits: i32,
    pub period: i32,
    pub algorithm: TOTPAlgorithm,
}

impl Default for OTPAuthURL {
    fn default() -> Self {
        OTPAuthURL {
            kind: "totp".to_string(),
            issuer: String::new(),
            account: String::new(),
            secret: String::new(),
            digits: 6,
            period: 30,
            algorithm: TOTPAlgorithm::Sha1,
        }
    }
}

impl OTPAuthURL {
    /// 清理控制字符——对齐 cleanString：trim + 去 \n\r、\t→空格
    fn clean_string(s: &str) -> String {
        s.trim().replace(['\n', '\r'], "").replace('\t', " ")
    }

    /// 解析 otpauth:// URL（容忍 hotp scheme），失败返回 None——对齐 OTPAuthURL.parse
    pub fn parse(url: &str) -> Option<OTPAuthURL> {
        use percent_encoding::percent_decode_str;

        let rest = url.strip_prefix("otpauth://")?;
        // scheme 之后的第一个 '/' 分隔 host 与 path
        let (host, path_query) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            // 无路径也可（secret 在查询参数中），但需要 '?'
            None => match rest.find('?') {
                Some(i) => (&rest[..i], &rest[i..]),
                None => return None,
            },
        };
        let host = host.to_lowercase();
        if host != "totp" && host != "hotp" {
            return None;
        }

        let mut result = OTPAuthURL::default();
        result.kind = host;

        let (path, query) = match path_query.find('?') {
            Some(i) => (&path_query[..i], &path_query[i + 1..]),
            None => (path_query, ""),
        };

        // 解析 label 路径（去前导 '/'，按第一个 ':' 拆 issuer/account）
        let path = path.trim_start_matches('/');
        if path.contains(':') {
            let mut parts = path.splitn(2, ':');
            let raw_issuer = parts.next().unwrap_or("");
            let raw_account = parts.next().unwrap_or("");
            let issuer = percent_decode_str(raw_issuer)
                .decode_utf8_lossy()
                .to_string();
            let account = percent_decode_str(raw_account)
                .decode_utf8_lossy()
                .to_string();
            result.issuer = Self::clean_string(&issuer);
            result.account = Self::clean_string(&account);
        } else {
            let account = percent_decode_str(path).decode_utf8_lossy().to_string();
            result.account = Self::clean_string(&account);
        }

        // 解析查询参数（percent-decode %XX；不把 '+' 当空格，与 URLComponents 一致）
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (name, value) = match pair.find('=') {
                Some(i) => (&pair[..i], &pair[i + 1..]),
                None => (pair, ""),
            };
            let value = percent_decode_str(value).decode_utf8_lossy().to_string();
            match name.to_lowercase().as_str() {
                "secret" => result.secret = base32::normalize(&value),
                "issuer" => {
                    if result.issuer.is_empty() {
                        result.issuer = Self::clean_string(&value);
                    }
                }
                "digits" => result.digits = value.parse().unwrap_or(6),
                "period" => result.period = value.parse().unwrap_or(30),
                "algorithm" => result.algorithm = TOTPAlgorithm::parse(&value),
                _ => {}
            }
        }

        if result.secret.is_empty() {
            return None;
        }
        Some(result)
    }

    pub fn to_token(&self) -> Token {
        Token::with_options(
            &self.issuer,
            &self.account,
            "",
            &self.secret,
            self.digits,
            self.period,
            self.algorithm,
        )
    }
}

/// 保管库业务错误
#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("vault is locked")]
    Locked,
    #[error("failed to create encryption key")]
    KeyDerivationFailed,
    #[error("vault data is corrupted")]
    CorruptedData,
    #[error("token not found")]
    TokenNotFound,
    #[error("vault file not found")]
    NoVaultFile,
    #[error("duplicate account")]
    DuplicateToken,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_serialization_matches_swift_field_names() {
        let token = Token::new("GitHub", "user@example.com", "", "JBSWY3DPEHPK3PXP");
        let json = serde_json::to_value(&token).unwrap();
        let map = json.as_object().unwrap();
        // 字段名必须与 Swift Codable 一致
        let expected = [
            "id",
            "issuer",
            "account",
            "label",
            "secret",
            "digits",
            "period",
            "algorithm",
            "sortOrder",
            "isPinned",
            "updatedAt",
        ];
        let keys: Vec<&str> = map.keys().map(|s| s.as_str()).collect();
        assert_eq!(keys, expected, "JSON 字段名/顺序需与 Swift 一致");
        assert_eq!(map["algorithm"], "SHA1");
    }

    #[test]
    fn token_deserialization_tolerates_missing_is_pinned() {
        // 旧格式文件没有 isPinned 字段
        let json = r#"{
            "id": "2fd0a2a4-3c45-457b-8327-3b8f2f3c9e1d",
            "issuer": "GitHub", "account": "a@b.c", "label": "",
            "secret": "JBSWY3DP", "digits": 6, "period": 30,
            "algorithm": "SHA1", "sortOrder": 0, "updatedAt": 700000000.5
        }"#;
        let token: Token = serde_json::from_str(json).unwrap();
        assert!(!token.is_pinned);
    }

    #[test]
    fn vault_json_shape_matches_swift() {
        let mut vault = Vault::new();
        vault
            .add_token(Token::new("A", "B", "", "JBSWY3DP"))
            .unwrap();
        let json = serde_json::to_value(&vault).unwrap();
        assert!(json.get("tokens").is_some());
        assert_eq!(json["vaultVersion"], 1);
        assert_eq!(json["schemaVersion"], 1);
        assert!(json["updatedAt"].is_f64());
    }

    #[test]
    fn display_name_priority() {
        let mut t = Token::new("GitHub", "user@x.com", "", "JBSWY3DP");
        assert_eq!(t.display_name(), "GitHub (user@x.com)");
        t.label = "我的 GitHub".to_string();
        assert_eq!(t.display_name(), "我的 GitHub");

        let t2 = Token::new("", "user@x.com", "", "JBSWY3DP");
        assert_eq!(t2.display_name(), "user@x.com");
        let t3 = Token::new("", "", "", "JBSWY3DP");
        assert_eq!(t3.display_name(), "Unknown");
    }

    #[test]
    fn otpauth_url_roundtrip() {
        let mut token = Token::new("GitHub", "user@example.com", "", "JBSWY3DP");
        let url = token.otpauth_url();
        assert!(url.starts_with("otpauth://totp/GitHub:user@example.com?"));
        assert!(url.contains("secret=JBSWY3DP"));
        assert!(!url.contains("digits=")); // 默认参数省略
        assert!(!url.contains("period="));
        assert!(!url.contains("algorithm="));

        let parsed = OTPAuthURL::parse(&url).unwrap();
        assert_eq!(parsed.issuer, "GitHub");
        assert_eq!(parsed.account, "user@example.com");
        assert_eq!(parsed.secret, "JBSWY3DP");
        assert_eq!(parsed.digits, 6);
        assert_eq!(parsed.period, 30);

        // 非默认参数完整输出并往返
        token.digits = 8;
        token.period = 60;
        token.algorithm = TOTPAlgorithm::Sha256;
        let url2 = token.otpauth_url();
        assert!(url2.contains("digits=8"));
        assert!(url2.contains("period=60"));
        assert!(url2.contains("algorithm=SHA256"));
        let parsed2 = OTPAuthURL::parse(&url2).unwrap();
        assert_eq!(parsed2.digits, 8);
        assert_eq!(parsed2.period, 60);
        assert_eq!(parsed2.algorithm, TOTPAlgorithm::Sha256);
    }

    #[test]
    fn otpauth_url_encodes_special_chars() {
        let token = Token::new("My Service", "a b@c.d", "", "JBSWY3DP");
        let url = token.otpauth_url();
        assert!(url.contains("My%20Service"));
        let parsed = OTPAuthURL::parse(&url).unwrap();
        assert_eq!(parsed.issuer, "My Service");
        assert_eq!(parsed.account, "a b@c.d");
    }

    #[test]
    fn otpauth_parse_edge_cases() {
        // 非 otpauth scheme
        assert!(OTPAuthURL::parse("https://example.com").is_none());
        // 缺 secret
        assert!(OTPAuthURL::parse("otpauth://totp/GitHub?issuer=x").is_none());
        // hotp 容忍
        let hotp = OTPAuthURL::parse("otpauth://hotp/GitHub:a?secret=JBSWY3DP&counter=1").unwrap();
        assert_eq!(hotp.kind, "hotp");
        assert_eq!(hotp.secret, "JBSWY3DP");
        // 只有 account 无 issuer；issuer 查询参数补充
        let p =
            OTPAuthURL::parse("otpauth://totp/user%40x.com?secret=jbswy3dp&issuer=Gmail").unwrap();
        assert_eq!(p.account, "user@x.com");
        assert_eq!(p.issuer, "Gmail");
        // issuer 已在路径时查询 issuer 不覆盖
        let p2 = OTPAuthURL::parse("otpauth://totp/A:b?secret=JBSWY3DP&issuer=IGNORED").unwrap();
        assert_eq!(p2.issuer, "A");
        // 大小写与空格规范化
        let p3 = OTPAuthURL::parse("otpauth://totp/X:Y?secret=jb%20sw%20y3dp").unwrap();
        assert_eq!(p3.secret, "JBSWY3DP");
        // issuer: 后为空
        let p4 = OTPAuthURL::parse("otpauth://totp/GitHub:?secret=JBSWY3DP").unwrap();
        assert_eq!(p4.issuer, "GitHub");
        assert_eq!(p4.account, "");
    }

    #[test]
    fn duplicate_detection_uses_normalized_secret() {
        let mut vault = Vault::new();
        vault
            .add_token(Token::new("A", "B", "", "JBSWY3DP"))
            .unwrap();
        assert!(vault.is_duplicate("jbsw y3dp"));
        assert!(vault
            .add_token(Token::new("C", "D", "", "jbsw y3dp"))
            .is_err());
    }

    #[test]
    fn move_token_rewrites_sort_order() {
        let mut vault = Vault::new();
        for i in 0..4 {
            let mut t = Token::new(&format!("t{}", i), "", "", "JBSWY3DP");
            t.secret = format!("SECRET{}", i);
            vault.add_token(t).unwrap();
        }
        // 把第 3 个移到最前
        vault.move_token(3, 0);
        let order: Vec<&str> = vault.tokens.iter().map(|t| t.secret.as_str()).collect();
        // move(from=3,to=0)：remove idx3 → insert 0
        assert_eq!(order, vec!["SECRET3", "SECRET0", "SECRET1", "SECRET2"]);
        for (i, t) in vault.tokens.iter().enumerate() {
            assert_eq!(t.sort_order, i as i32);
        }
    }

    #[test]
    fn sorted_tokens_pinned_first() {
        let mut vault = Vault::new();
        for i in 0..3 {
            let mut t = Token::new(&format!("t{}", i), "", "", "JBSWY3DP");
            t.secret = format!("SECRET{}", i);
            vault.add_token(t).unwrap();
        }
        vault.tokens[1].is_pinned = true;
        let sorted = vault.sorted_tokens();
        assert_eq!(sorted[0].secret, "SECRET1");
    }

    #[test]
    fn cli_command_format() {
        let t = Token::new("GitHub", "user@example.com", "", "JBSWY3DP");
        assert_eq!(t.cli_command(), "keyden get GitHub:user@example.com");
        let t2 = Token::new("My Service", "", "", "JBSWY3DP");
        assert_eq!(t2.cli_command(), "keyden get \"My Service\"");
    }
}
