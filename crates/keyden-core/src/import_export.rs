//! 导入导出：粘贴文本解析、文件导入（Vault JSON / 宽松 JSON / TXT otpauth）、
//! 导出（JSON / TXT），行为对齐 AddTokenView 与 SettingsView。

use serde::Deserialize;
use std::collections::HashMap;

use crate::base32;
use crate::migration;
use crate::models::{OTPAuthURL, TOTPAlgorithm, Token, Vault};

/// 粘贴/扫码输入解析出的候选条目
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedEntry {
    pub token: Token,
    /// 来源：otpauth | migration | secret
    pub source: String,
    /// 输入内重复序号（同一批输入中 secret 相同的前一条索引）
    pub duplicate_of: Option<usize>,
}

/// 解析多行粘贴文本：每行依次尝试 otpauth-migration → otpauth → 裸 Base32。
/// 返回解析成功条目与未能解析的行号列表。
pub fn parse_paste_text(text: &str, existing: &Vault) -> (Vec<ParsedEntry>, Vec<usize>) {
    let mut entries: Vec<ParsedEntry> = Vec::new();
    let mut failed = Vec::new();
    let known = existing.secret_index();
    let mut seen = HashMap::new();

    for (idx, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let tokens = parse_single_line(line);
        if tokens.is_empty() {
            failed.push(idx + 1);
            continue;
        }

        for (source, otp) in tokens {
            let token = otp.to_token();
            // to_token 已规范化密钥。索引指向展开后的原条目，不随此前的重复项偏移。
            let duplicate_of = if let Some(&first) = seen.get(token.secret.as_str()) {
                Some(first)
            } else {
                if !known.contains(token.secret.as_str()) {
                    seen.insert(token.secret.clone(), entries.len());
                }
                None
            };
            entries.push(ParsedEntry {
                token,
                source,
                duplicate_of,
            });
        }
    }

    (entries, failed)
}

/// 单行解析：返回 (来源, OTPAuthURL) 列表（migration 一行可展开多条）
fn parse_single_line(line: &str) -> Vec<(String, OTPAuthURL)> {
    let lower = line.to_lowercase();
    if lower.starts_with("otpauth-migration://") {
        if let Some(list) = migration::parse_migration_url(line) {
            return list
                .into_iter()
                .map(|o| ("migration".to_string(), o))
                .collect();
        }
        return Vec::new();
    }
    if lower.starts_with("otpauth://") {
        if let Some(otp) = OTPAuthURL::parse(line) {
            return vec![("otpauth".to_string(), otp)];
        }
        return Vec::new();
    }
    // 裸 Base32 密钥
    if base32::is_valid(line) {
        let mut otp = OTPAuthURL::default();
        otp.secret = base32::normalize(line);
        return vec![("secret".to_string(), otp)];
    }
    Vec::new()
}

/// 宽松导入格式（SimpleImportToken）：除 secret 外全部可空
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimpleImportToken {
    pub secret: String,
    pub account: Option<String>,
    pub label: Option<String>,
    pub is_pinned: Option<bool>,
    pub issuer: Option<String>,
    pub sort_order: Option<i32>,
    pub algorithm: Option<String>,
    pub digits: Option<i32>,
    pub period: Option<i32>,
    #[allow(dead_code)]
    pub id: Option<String>,
    #[allow(dead_code)]
    pub updated_at: Option<f64>,
}

impl SimpleImportToken {
    pub fn to_token(&self) -> Token {
        let mut t = Token::with_options(
            self.issuer.as_deref().unwrap_or(""),
            self.account.as_deref().unwrap_or(""),
            self.label.as_deref().unwrap_or(""),
            &self.secret,
            self.digits.unwrap_or(6),
            self.period.unwrap_or(30),
            self.algorithm
                .as_deref()
                .map(TOTPAlgorithm::parse)
                .unwrap_or_default(),
        );
        t.is_pinned = self.is_pinned.unwrap_or(false);
        if let Some(so) = self.sort_order {
            t.sort_order = so;
        }
        t
    }
}

/// 导入文件内容（自动识别格式），返回新增的 token 列表（跳过重复 secret）
pub fn import_data(content: &str, existing: &Vault) -> Result<Vec<Token>, String> {
    let trimmed = content.trim();

    // 1) Vault 完整格式
    if let Ok(vault) = serde_json::from_str::<Vault>(trimmed) {
        return Ok(merge_tokens(vault.tokens, existing));
    }

    // 2) 宽松 JSON 数组
    if trimmed.starts_with('[') {
        let items: Vec<SimpleImportToken> =
            serde_json::from_str(trimmed).map_err(|e| format!("JSON 解析失败: {}", e))?;
        return Ok(merge_tokens(
            items.iter().map(|i| i.to_token()).collect(),
            existing,
        ));
    }

    // 3) TXT：每行一个 otpauth URI
    if trimmed.contains("otpauth://") {
        let (entries, failed) = parse_paste_text(trimmed, &Vault::new());
        let known = existing.secret_index();
        if !failed.is_empty() && entries.is_empty() {
            return Err(format!("没有可导入的行（{} 行解析失败）", failed.len()));
        }
        return Ok(entries
            .into_iter()
            .filter(|e| e.duplicate_of.is_none() && !known.contains(e.token.secret.as_str()))
            .map(|e| e.token)
            .collect());
    }

    Err("无法识别的文件格式（支持 Vault JSON、JSON 数组、otpauth 文本）".to_string())
}

/// 合并：跳过与 existing 重复的 secret
fn merge_tokens(new_tokens: Vec<Token>, existing: &Vault) -> Vec<Token> {
    if existing.tokens.is_empty() {
        return new_tokens;
    }
    let known = existing.secret_index();
    new_tokens
        .into_iter()
        .filter(|t| !known.contains(base32::normalize(&t.secret).as_str()))
        .collect()
}

/// 导出 Vault JSON（与 macOS 版互通的格式）
pub fn export_json(vault: &Vault) -> Result<String, serde_json::Error> {
    serde_json::to_string(vault)
}

/// 导出 TXT：每行一个 otpauth URI
pub fn export_txt(vault: &Vault) -> String {
    vault
        .tokens
        .iter()
        .map(|t| t.otpauth_url())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_vault() -> Vault {
        Vault::new()
    }

    #[test]
    fn parse_paste_mixed_lines() {
        let text = "\
otpauth://totp/GitHub:user@x.com?secret=JBSWY3DP&issuer=GitHub
JBSWY3DPEHPK3PXP
otpauth://invalid-no-secret
not a valid line
";
        let (entries, failed) = parse_paste_text(text, &empty_vault());
        // 注意：与原版一致，"not a valid line" 去空格后全为 Base32 字母 → 也被当作 secret
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].source, "otpauth");
        assert_eq!(entries[0].token.issuer, "GitHub");
        assert_eq!(entries[1].source, "secret");
        assert_eq!(entries[1].token.secret, "JBSWY3DPEHPK3PXP");
        assert_eq!(entries[2].token.secret, "NOTAVALIDLINE");
        assert_eq!(failed, vec![3]); // 仅 otpauth://invalid-no-secret 失败
    }

    #[test]
    fn repeated_entries_keep_the_first_expanded_index() {
        let (entries, failed) =
            parse_paste_text("JBSWY3DP\njbsw y3dp\nMFRGGZDF\nmfrg gzdf", &Vault::new());
        assert!(failed.is_empty());
        assert_eq!(entries[1].duplicate_of, Some(0));
        assert_eq!(entries[3].duplicate_of, Some(2));
    }

    #[test]
    fn parse_paste_detects_duplicates_in_batch_and_vault() {
        let text = "JBSWY3DP\njbsw y3dp\nMFRGGZDF\n";
        let (entries, _) = parse_paste_text(text, &empty_vault());
        assert!(entries[1].duplicate_of.is_some());
        assert!(entries[2].duplicate_of.is_none());

        let mut vault = empty_vault();
        vault
            .add_token(Token::new("X", "", "", "MFRGGZDF"))
            .unwrap();
        let (entries2, _) = parse_paste_text(text, &vault);
        // 与保管库重复的不占用 seen 索引
        assert!(entries2[2].duplicate_of.is_none());
        assert!(vault.is_duplicate(&entries2[2].token.secret));
    }

    #[test]
    fn import_vault_json_and_merge_skips_duplicates() {
        let mut source = Vault::new();
        source
            .add_token(Token::new("A", "a", "", "JBSWY3DP"))
            .unwrap();
        source
            .add_token(Token::new("B", "b", "", "MFRGGZDF"))
            .unwrap();
        let json = serde_json::to_string(&source).unwrap();

        let mut existing = Vault::new();
        existing
            .add_token(Token::new("Z", "z", "", "jbswy3dp"))
            .unwrap();

        let added = import_data(&json, &existing).unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].issuer, "B");
    }

    #[test]
    fn import_simple_json_array() {
        let json = r#"[
            {"secret": "JBSWY3DP", "issuer": "GitHub", "account": "a@b.c"},
            {"secret": "MFRGGZDF", "issuer": "Okta", "digits": 8, "algorithm": "SHA256", "isPinned": true}
        ]"#;
        let added = import_data(json, &empty_vault()).unwrap();
        assert_eq!(added.len(), 2);
        assert_eq!(added[0].issuer, "GitHub");
        assert_eq!(added[1].digits, 8);
        assert_eq!(added[1].algorithm, TOTPAlgorithm::Sha256);
        assert!(added[1].is_pinned);
    }

    #[test]
    fn import_txt_otpauth_lines() {
        let txt = "otpauth://totp/A:a?secret=JBSWY3DP\notpauth://totp/B:b?secret=MFRGGZDF\n";
        let added = import_data(txt, &empty_vault()).unwrap();
        assert_eq!(added.len(), 2);
        assert_eq!(added[1].issuer, "B");
    }

    #[test]
    fn import_rejects_unknown_format() {
        assert!(import_data("hello world", &empty_vault()).is_err());
        assert!(import_data("{\"foo\": 1}", &empty_vault()).is_err());
    }

    #[test]
    fn export_roundtrip() {
        let mut vault = empty_vault();
        vault
            .add_token(Token::new("GitHub", "user@x.com", "", "JBSWY3DPEHPK3PXP"))
            .unwrap();
        let json = export_json(&vault).unwrap();
        let reparsed: Vault = serde_json::from_str(&json).unwrap();
        assert_eq!(reparsed.tokens.len(), 1);

        let txt = export_txt(&vault);
        assert!(txt.starts_with("otpauth://totp/GitHub:user@x.com?"));
        assert!(txt.ends_with('\n'));
        // 导出的 TXT 可再导入
        let reimported = import_data(&txt, &empty_vault()).unwrap();
        assert_eq!(reimported.len(), 1);
        assert_eq!(reimported[0].secret, "JBSWY3DPEHPK3PXP");
    }

    #[test]
    fn swift_compat_sample_json() {
        // 模拟 macOS 版导出的 JSON（Swift 字段名 + 2001 纪元时间）
        let swift_json = r#"{
          "tokens": [{
            "id": "1B2A9E6C-8E5D-4F3A-9C2B-7D8E1F0A2B3C",
            "issuer": "GitHub",
            "account": "dev@example.com",
            "label": "",
            "secret": "JBSWY3DPEHPK3PXP",
            "digits": 6,
            "period": 30,
            "algorithm": "SHA1",
            "sortOrder": 0,
            "isPinned": false,
            "updatedAt": 809000000.123
          }],
          "vaultVersion": 5,
          "schemaVersion": 1,
          "updatedAt": 809000000.5
        }"#;
        let vault: Vault = serde_json::from_str(swift_json).unwrap();
        assert_eq!(vault.tokens[0].secret, "JBSWY3DPEHPK3PXP");
        assert_eq!(vault.vault_version, 5);
        let added = import_data(swift_json, &empty_vault()).unwrap();
        assert_eq!(added.len(), 1);
    }
}
