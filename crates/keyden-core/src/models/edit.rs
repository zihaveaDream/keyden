//! 从只读快照准备写入候选。所有校验在复制旧账户之前执行，版本由存储提交方管理。
use std::collections::HashSet;

use super::{Token, Vault, VaultError};
use crate::{base32, swift_now};

/// 每个下标均指向传入批次，分类按原始顺序排列。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchStats {
    pub added: Vec<usize>,
    pub duplicates: Vec<usize>,
    pub failed: Vec<usize>,
}

fn validate_secret(token: &mut Token) -> Result<(), VaultError> {
    if !token.secret.is_ascii()
        || token
            .secret
            .bytes()
            .any(|b| b == b' ' || b.is_ascii_lowercase())
    {
        token.secret = base32::normalize(&token.secret);
    }
    base32::decode(&token.secret)
        .map(|_| ())
        .ok_or(VaultError::CorruptedData)
}

impl Vault {
    /// 当前快照的规范化密钥索引，仅借用原记录，适用于同一批次内的重复查找。
    pub fn secret_index(&self) -> HashSet<&str> {
        self.tokens.iter().map(|t| t.secret.as_str()).collect()
    }

    fn candidate(&self, capacity: usize) -> Self {
        Self {
            tokens: Vec::with_capacity(capacity),
            ..*self
        }
    }

    pub(super) fn append_validated(&mut self, mut token: Token) {
        token.sort_order = self.tokens.len() as i32;
        token.updated_at = swift_now();
        self.tokens.push(token);
    }

    /// 新增一项，旧快照不变。对规范化密钥查重，预留一次追加所需的空间。
    pub fn stage_add(&self, mut token: Token) -> Result<Self, VaultError> {
        validate_secret(&mut token)?;
        if self.tokens.iter().any(|row| row.secret == token.secret) {
            return Err(VaultError::DuplicateToken);
        }
        let mut draft = self.candidate(self.tokens.len() + 1);
        draft.tokens.extend_from_slice(&self.tokens);
        draft.append_validated(token);
        Ok(draft)
    }

    /// 编辑账户时沿用其位置与置顶状态，直接移入新记录，跳过被替换的旧记录。
    pub fn stage_update(&self, mut token: Token) -> Result<Self, VaultError> {
        validate_secret(&mut token)?;
        let index = self
            .tokens
            .iter()
            .position(|row| row.id == token.id)
            .ok_or(VaultError::TokenNotFound)?;
        if self
            .tokens
            .iter()
            .any(|row| row.id != token.id && row.secret == token.secret)
        {
            return Err(VaultError::DuplicateToken);
        }
        token.sort_order = self.tokens[index].sort_order;
        token.is_pinned = self.tokens[index].is_pinned;
        token.updated_at = swift_now();
        let mut draft = self.candidate(self.tokens.len());
        draft.tokens.extend_from_slice(&self.tokens[..index]);
        draft.tokens.push(token);
        draft.tokens.extend_from_slice(&self.tokens[index + 1..]);
        Ok(draft)
    }

    /// 删除时只复制保留项，与 delete_token 一致地移除所有相同 ID。
    pub fn stage_delete(&self, id: &str) -> Result<Self, VaultError> {
        let index = self
            .tokens
            .iter()
            .position(|row| row.id == id)
            .ok_or(VaultError::TokenNotFound)?;
        let mut draft = self.candidate(self.tokens.len() - 1);
        draft.tokens.extend_from_slice(&self.tokens[..index]);
        draft.tokens.extend(
            self.tokens[index + 1..]
                .iter()
                .filter(|row| row.id != id)
                .cloned(),
        );
        Ok(draft)
    }

    /// 批次内及库内共同去重，无成功项时返回 None，避免复制整库。
    pub fn stage_batch(&self, mut tokens: Vec<Token>) -> (Option<Self>, BatchStats) {
        let mut stats = BatchStats::default();
        if tokens.is_empty() {
            return (None, stats);
        }
        let capacity = self.tokens.len() + tokens.len();
        let mut secrets = HashSet::with_capacity(capacity);
        let mut ids = HashSet::with_capacity(capacity);
        for item in &self.tokens {
            secrets.insert(item.secret.as_str());
            ids.insert(item.id.as_str());
        }
        for (index, token) in tokens.iter_mut().enumerate() {
            if token.period <= 0
                || !(1..=9).contains(&token.digits)
                || token.id.is_empty()
                || validate_secret(token).is_err()
            {
                stats.failed.push(index);
            } else if secrets.contains(token.secret.as_str()) {
                stats.duplicates.push(index);
            } else if !ids.insert(token.id.as_str()) {
                stats.failed.push(index);
            } else {
                secrets.insert(token.secret.as_str());
                stats.added.push(index);
            }
        }
        drop((ids, secrets));
        if stats.added.is_empty() {
            return (None, stats);
        }
        let mut draft = self.candidate(self.tokens.len() + stats.added.len());
        draft.tokens.extend_from_slice(&self.tokens);
        let mut accepted = stats.added.iter().copied().peekable();
        for (index, token) in tokens.into_iter().enumerate() {
            if accepted.next_if_eq(&index).is_some() {
                draft.append_validated(token);
            }
        }
        (Some(draft), stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str) -> Token {
        Token::new(name, "", "", &base32::encode(name.as_bytes()))
    }

    #[test]
    fn staged_changes_match_original_operations_except_the_clock() {
        let first = sample("first");
        let second = sample("second");
        let third = sample("third");
        let original = Vault::new();
        let mut legacy = original.clone();
        let mut staged = original.clone();
        for token in [&first, &second, &third] {
            legacy.add_token(token.clone()).unwrap();
            staged = staged.stage_add(token.clone()).unwrap();
        }
        let (batch, stats) =
            original.stage_batch(vec![first.clone(), second.clone(), third.clone()]);
        assert_eq!(stats.added, vec![0, 1, 2]);
        let mut batch = batch.unwrap();
        for (i, row) in legacy.tokens.iter().enumerate() {
            staged.tokens[i].updated_at = row.updated_at;
            batch.tokens[i].updated_at = row.updated_at;
        }
        assert_eq!(batch, legacy);
        assert_eq!(staged, legacy);
        let mut updated = staged.tokens[1].clone();
        updated.label = "edited".to_owned();
        legacy.update_token(updated.clone()).unwrap();
        updated.is_pinned = true;
        updated.sort_order = 999;
        let mut edited = staged.stage_update(updated).unwrap();
        edited.tokens[1].updated_at = legacy.tokens[1].updated_at;
        assert_eq!(edited, legacy);
        legacy.delete_token(&second.id).unwrap();
        assert_eq!(edited.stage_delete(&second.id).unwrap(), legacy);
        assert_eq!(staged.tokens[1].label, "");
        assert_eq!(original.vault_version, legacy.vault_version);
    }

    #[test]
    fn staging_rejects_duplicates_and_preserves_the_previous_snapshot() {
        let first = sample("first");
        let mut duplicate = first.clone();
        duplicate.secret = format!(" {} ", first.secret.to_lowercase());
        let original = Vault::new().stage_add(first).unwrap();
        assert!(matches!(
            original.stage_add(duplicate.clone()),
            Err(VaultError::DuplicateToken)
        ));
        let (none, stats) = original.stage_batch(vec![duplicate]);
        assert!(none.is_none());
        assert_eq!(stats.duplicates, vec![0]);
        assert!(matches!(
            original.stage_delete("missing"),
            Err(VaultError::TokenNotFound)
        ));
        assert!(matches!(
            original.stage_update(sample("missing")),
            Err(VaultError::TokenNotFound)
        ));
        assert_eq!(original.tokens.len(), 1);
    }
}
