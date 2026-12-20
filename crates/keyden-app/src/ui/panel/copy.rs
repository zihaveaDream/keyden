//! 整行复制身份校验与一次性成功对勾状态。
//! 对勾状态只保存账户 ID、快照修订号与递增代号，不保存验证码或密钥。

use crate::services::accounts::Accounts;

/// 复制成功对勾的可见状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CopyFeedback {
    pub id: String,
    pub revision: u64,
    pub generation: u64,
}

/// 面板唯一的复制反馈状态机；快速连续复制与快照切换都以代号和修订号隔离。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct CopyState {
    generation: u64,
    current: Option<CopyFeedback>,
}

impl CopyState {
    /// 记录最近一次成功复制，返回本次代号；旧结果不再匹配。
    pub(super) fn begin(&mut self, id: &str, revision: u64) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.current = Some(CopyFeedback {
            id: id.to_owned(),
            revision,
            generation,
        });
        generation
    }

    /// 指定账户与当前快照修订号是否应显示对勾。
    pub(super) fn matches(&self, id: &str, revision: u64) -> bool {
        self.current
            .as_ref()
            .is_some_and(|feedback| feedback.revision == revision && feedback.id == id)
    }

    /// 指定代号是否仍为当前最新反馈；返回 true 时调用方清空并刷新界面。
    pub(super) fn expire(&mut self, generation: u64) -> bool {
        if self
            .current
            .as_ref()
            .is_some_and(|feedback| feedback.generation == generation)
        {
            self.current = None;
            true
        } else {
            false
        }
    }

    /// 快照修订号变化时取消旧反馈；返回是否发生清理。
    pub(super) fn invalidate_revision(&mut self, revision: u64) -> bool {
        if self
            .current
            .as_ref()
            .is_some_and(|feedback| feedback.revision != revision)
        {
            self.generation = self.generation.wrapping_add(1);
            self.current = None;
            true
        } else {
            false
        }
    }

    /// 隐藏面板或清空缓存：取消反馈并递增代号使迟到任务失效。
    pub(super) fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.current = None;
    }

    pub(super) fn current(&self) -> Option<&CopyFeedback> {
        self.current.as_ref()
    }
}

/// 复制失败原因：身份过期或剪贴板/验证码写入失败。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CopyError {
    Stale,
    WriteFailed,
}

/// 按稳定账户 ID 解析当前索引并复制实时验证码；不沿用渲染时的旧行号。
pub(super) fn copy_account_identity(
    accounts: &mut Accounts,
    id: &str,
    clock: impl FnOnce() -> u64,
    write: impl FnOnce(&str) -> Result<(), String>,
) -> Result<(), CopyError> {
    let Some(index) = super::account_index_by_id(accounts, id) else {
        return Err(CopyError::Stale);
    };
    accounts
        .copy(index, clock, write)
        .map_err(|_| CopyError::WriteFailed)
}

/// 整行复制保护：弹层、输入法组合或保存中禁止误复制。
pub(super) fn can_copy_row(overlay_open: bool, composing: bool, saving: bool) -> bool {
    !overlay_open && !composing && !saving
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyden_core::base32;
    use keyden_core::models::{TOTPAlgorithm, Token, Vault};
    use std::sync::Arc;

    const SYNTHETIC_SECRET: &[u8] = b"0123456789abcdef";

    fn token(id: &str, issuer: &str, account: &str, sort_order: i32) -> Token {
        Token {
            id: id.to_owned(),
            issuer: issuer.to_owned(),
            account: account.to_owned(),
            label: String::new(),
            secret: base32::encode(SYNTHETIC_SECRET),
            digits: 6,
            period: 30,
            algorithm: TOTPAlgorithm::Sha1,
            sort_order,
            is_pinned: false,
            updated_at: 0.,
        }
    }

    fn accounts_with(tokens: Vec<Token>, revision: u64) -> Accounts {
        let vault = Vault {
            tokens,
            vault_version: 1,
            schema_version: Vault::CURRENT_SCHEMA_VERSION,
            updated_at: 0.,
        };
        Accounts::from_snapshot(Arc::new(vault), revision)
    }

    #[test]
    fn state_keeps_latest_success_and_expires_only_matching_generation() {
        let mut state = CopyState::default();
        let first = state.begin("id-a", 3);
        assert!(state.matches("id-a", 3));
        assert!(!state.matches("id-b", 3));
        assert!(!state.matches("id-a", 4));

        // 快速连续复制只保留最近一次成功的反馈，旧任务不能清掉新反馈。
        let second = state.begin("id-b", 3);
        assert_ne!(first, second);
        assert!(state.matches("id-b", 3));
        assert!(!state.matches("id-a", 3));
        assert!(!state.expire(first));
        assert!(state.matches("id-b", 3));
        assert!(state.expire(second));
        assert!(!state.matches("id-b", 3));
        assert!(!state.expire(second));
    }

    #[test]
    fn state_invalidates_old_feedback_on_snapshot_change_and_clear() {
        let mut state = CopyState::default();
        let generation = state.begin("id-a", 7);
        assert!(state.matches("id-a", 7));
        // 同一修订号不清理，发布新快照后取消旧反馈并让旧任务失效。
        assert!(!state.invalidate_revision(7));
        assert!(state.invalidate_revision(8));
        assert!(!state.matches("id-a", 7));
        assert!(!state.expire(generation));

        let generation = state.begin("id-b", 8);
        assert!(state.current().is_some());
        state.clear();
        assert!(state.current().is_none());
        assert!(!state.expire(generation));
        assert!(!state.matches("id-b", 8));
    }

    #[test]
    fn copy_by_identity_uses_current_revision_clock_and_fake_writer() {
        let mut accounts = accounts_with(
            vec![
                token("id-a", "Alpha", "a@example.com", 0),
                token("id-b", "Beta", "b@example.com", 1),
            ],
            7,
        );
        let expected_b = keyden_core::otp::generate_code_for(&accounts.token("id-b").unwrap(), 60)
            .expect("合成密钥应生成验证码");
        let mut clock_calls = 0;
        let mut written: Option<String> = None;
        let result = copy_account_identity(
            &mut accounts,
            "id-b",
            || {
                clock_calls += 1;
                60
            },
            |code| {
                written = Some(code.to_owned());
                Ok(())
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(clock_calls, 1);
        assert_eq!(written.as_deref(), Some(expected_b.as_str()));

        // 快照重排并升修订号后，旧行号已指向别的账户，但按 ID 仍复制正确账户。
        let reordered = accounts_with(
            vec![
                token("id-b", "Beta", "b@example.com", 0),
                token("id-a", "Alpha", "a@example.com", 1),
            ],
            8,
        );
        assert!(accounts.publish(reordered.snapshot(), reordered.revision()));
        let fresh_b = accounts.token("id-b").unwrap();
        let expected_b = keyden_core::otp::generate_code_for(&fresh_b, 61).unwrap();
        let mut written = None;
        let result = copy_account_identity(
            &mut accounts,
            "id-b",
            || 61,
            |code| {
                written = Some(code.to_owned());
                Ok(())
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(written.as_deref(), Some(expected_b.as_str()));
    }

    #[test]
    fn boundary_click_at_59_then_60_writes_latest_code_each_time() {
        let mut accounts = accounts_with(vec![token("id-a", "Alpha", "a@example.com", 0)], 3);
        let token_copy = accounts.token("id-a").unwrap();
        let code_59 = keyden_core::otp::generate_code_for(&token_copy, 59).unwrap();
        let code_60 = keyden_core::otp::generate_code_for(&token_copy, 60).unwrap();
        assert_ne!(code_59, code_60);

        let mut written: Vec<String> = Vec::new();
        for (clock, expected) in [(59u64, &code_59), (60u64, &code_60)] {
            let result = copy_account_identity(
                &mut accounts,
                "id-a",
                || clock,
                |code| {
                    written.push(code.to_owned());
                    Ok(())
                },
            );
            assert_eq!(result, Ok(()));
            assert_eq!(written.last(), Some(expected));
        }
        assert_eq!(written, vec![code_59, code_60]);
    }

    #[test]
    fn copy_by_identity_reports_stale_and_write_failure() {
        let mut accounts = accounts_with(vec![token("id-a", "Alpha", "a@example.com", 0)], 3);
        let mut clock_called = false;
        let result = copy_account_identity(
            &mut accounts,
            "missing",
            || {
                clock_called = true;
                60
            },
            |_| Ok(()),
        );
        assert_eq!(result, Err(CopyError::Stale));
        assert!(!clock_called);

        let result = copy_account_identity(
            &mut accounts,
            "id-a",
            || 60,
            |_code| Err("clipboard unavailable".to_owned()),
        );
        assert_eq!(result, Err(CopyError::WriteFailed));

        // 非法周期不写入剪贴板。
        let mut invalid_token = token("id-a", "Alpha", "a@example.com", 0);
        invalid_token.period = 0;
        let mut invalid = accounts_with(vec![invalid_token], 3);
        let mut write_called = false;
        let result = copy_account_identity(
            &mut invalid,
            "id-a",
            || 60,
            |_code| {
                write_called = true;
                Ok(())
            },
        );
        assert_eq!(result, Err(CopyError::WriteFailed));
        assert!(!write_called);
    }

    #[test]
    fn row_copy_guard_blocks_overlay_ime_and_saving() {
        assert!(can_copy_row(false, false, false));
        assert!(!can_copy_row(true, false, false));
        assert!(!can_copy_row(false, true, false));
        assert!(!can_copy_row(false, false, true));
        assert!(!can_copy_row(true, false, true));
    }
}
