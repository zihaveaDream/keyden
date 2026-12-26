//! 验证码缓存、复制与分组格式化。

use std::collections::HashMap;

use keyden_core::models::Token;
use keyden_core::otp;

/// 与实际生成验证码共用一次时钟读取；回执不持有验证码或密钥。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CodeMoment {
    pub step: u64,
    pub period: u64,
    pub remaining: u64,
}

impl CodeMoment {
    pub fn at(now: u64, period: i32) -> Option<Self> {
        let period = u64::try_from(period).ok()?;
        Some(Self {
            step: now.checked_div(period)?,
            period,
            remaining: period - now % period,
        })
    }

    pub fn current(self, now: u64) -> bool {
        now / self.period == self.step
    }
}

/// 单个验证码缓存项
struct Entry {
    revision: u64,
    step: u64,
    code: String,
}

/// 按 token id 缓存当前周期的验证码
#[derive(Default)]
pub struct Codes {
    entries: HashMap<String, Entry>,
}

impl Codes {
    /// 取验证码：周期非法时移除缓存；同修订同周期命中缓存；
    /// 否则重新生成，失败不缓存。
    pub fn code(&mut self, token: &Token, revision: u64, now: u64) -> Option<&str> {
        if token.period <= 0 {
            self.entries.remove(&token.id);
            return None;
        }
        let step = now / token.period as u64;
        let hit = match self.entries.get(&token.id) {
            Some(entry) => entry.revision == revision && entry.step == step,
            None => false,
        };
        if hit {
            return self.entries.get(&token.id).map(|entry| entry.code.as_str());
        }
        self.entries.remove(&token.id);
        let code = otp::generate_code_for(token, now)?;
        self.entries.insert(
            token.id.clone(),
            Entry {
                revision,
                step,
                code,
            },
        );
        self.entries.get(&token.id).map(|entry| entry.code.as_str())
    }

    /// 只保留可见 ID 的缓存
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.entries.retain(|id, _| keep(id));
    }

    /// 清空全部缓存
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// 复制最新验证码：点击时读取时钟，原样写入并透传写入错误
    pub fn copy(
        &mut self,
        token: &Token,
        revision: u64,
        clock: impl FnOnce() -> u64,
        write: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<CodeMoment, String> {
        let now = clock();
        let code = self
            .code(token, revision, now)
            .ok_or_else(|| "invalid code".to_owned())?;
        write(code)?;
        Ok(CodeMoment::at(now, token.period).expect("code validates the period"))
    }
}

/// 6/7/8 位 ASCII 数字按 3+3 / 4+3 / 4+4 空格分隔，其余原样返回
pub fn grouped(code: &str) -> String {
    let bytes = code.as_bytes();
    let len = bytes.len();
    if !(6..=8).contains(&len) || !bytes.iter().all(|byte| byte.is_ascii_digit()) {
        return code.to_owned();
    }
    let split = if len == 6 { 3 } else { 4 };
    format!("{} {}", &code[..split], &code[split..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyden_core::base32;
    use keyden_core::models::TOTPAlgorithm;
    use std::collections::HashSet;

    const SYNTHETIC_SECRET: &[u8] = b"0123456789abcdef";
    const SYNTHETIC_SECRET_B: &[u8] = b"fedcba9876543210";

    fn token_with(id: &str, digits: i32, period: i32, secret: &[u8]) -> Token {
        Token {
            id: id.to_string(),
            issuer: String::new(),
            account: String::new(),
            label: String::new(),
            secret: base32::encode(secret),
            digits,
            period,
            algorithm: TOTPAlgorithm::Sha1,
            sort_order: 0,
            is_pinned: false,
            updated_at: 0.0,
        }
    }

    fn token(id: &str, digits: i32, period: i32) -> Token {
        token_with(id, digits, period, SYNTHETIC_SECRET)
    }

    fn current(codes: &mut Codes, token: &Token, revision: u64, now: u64) -> Option<String> {
        codes.code(token, revision, now).map(|code| code.to_owned())
    }

    #[test]
    fn periods_generate_and_refresh() {
        for period in [1i32, 15, 30, 60, 3600] {
            let token = token("periodic", 6, period);
            let mut codes = Codes::default();
            let now = period as u64 * 7;
            let expected = otp::generate_code_for(&token, now);
            assert!(expected.is_some());
            let first = current(&mut codes, &token, 1, now);
            assert!(first.is_some());
            assert!(first == expected);
            // 同周期内返回缓存
            let same_probe = if period > 1 { now + 1 } else { now };
            let cached = current(&mut codes, &token, 1, same_probe);
            assert!(cached == first);
            // 跨周期重新生成
            let next_now = now + period as u64;
            let next_expected = otp::generate_code_for(&token, next_now);
            assert!(next_expected.is_some());
            let next = current(&mut codes, &token, 1, next_now);
            assert!(next.is_some());
            assert!(next == next_expected);
        }
    }

    #[test]
    fn copy_at_59_then_60_writes_latest_and_propagates_error() {
        let token = token("click", 6, 30);
        let mut codes = Codes::default();
        let expected_59 = otp::generate_code_for(&token, 59);
        let expected_60 = otp::generate_code_for(&token, 60);
        assert!(expected_59.is_some());
        assert!(expected_60.is_some());

        // 59 秒点击：读取时钟并写入当前验证码
        let mut clock_called = false;
        let mut written_59: Option<String> = None;
        let result = codes.copy(
            &token,
            1,
            || {
                clock_called = true;
                59
            },
            |code| {
                written_59 = Some(code.to_owned());
                Ok(())
            },
        );
        assert!(result.is_ok());
        assert!(clock_called);
        assert!(written_59.as_deref() == expected_59.as_deref());

        // 59 → 60 跨周期点击：写入最新验证码
        let mut written_60: Option<String> = None;
        let result = codes.copy(
            &token,
            1,
            || 60,
            |code| {
                written_60 = Some(code.to_owned());
                Ok(())
            },
        );
        assert!(result.is_ok());
        assert!(written_60.as_deref() == expected_60.as_deref());

        // 写入失败原样透传
        let mut write_attempted = false;
        let err = codes.copy(
            &token,
            1,
            || 60,
            |_code| {
                write_attempted = true;
                Err("clipboard write failed".to_owned())
            },
        );
        assert!(write_attempted);
        assert!(err == Err("clipboard write failed".to_owned()));
    }

    #[test]
    fn copy_invalid_returns_invalid_code() {
        let mut codes = Codes::default();

        let bad_period = token("invalid-period", 6, 0);
        let mut write_called = false;
        let err = codes.copy(
            &bad_period,
            1,
            || 30,
            |_code| {
                write_called = true;
                Ok(())
            },
        );
        assert!(err == Err("invalid code".to_owned()));
        assert!(!write_called);

        let mut bad_secret = token("invalid-secret", 6, 30);
        bad_secret.secret = "not-base32!!".to_string();
        let mut write_called = false;
        let err = codes.copy(
            &bad_secret,
            1,
            || 30,
            |_code| {
                write_called = true;
                Ok(())
            },
        );
        assert!(err == Err("invalid code".to_owned()));
        assert!(!write_called);
    }

    #[test]
    fn clock_rollback_regenerates_earlier_step() {
        let token = token("rollback", 6, 30);
        let mut codes = Codes::default();
        let expected_90 = otp::generate_code_for(&token, 90);
        let expected_60 = otp::generate_code_for(&token, 60);
        let expected_59 = otp::generate_code_for(&token, 59);
        assert!(expected_90.is_some());
        assert!(expected_60.is_some());
        assert!(expected_59.is_some());

        let first = current(&mut codes, &token, 1, 90);
        assert!(first == expected_90);

        // 回拨到 60 秒：重新生成而不是保留未来周期缓存
        let rolled = current(&mut codes, &token, 1, 60);
        assert!(rolled.is_some());
        assert!(rolled == expected_60);
        // 回拨后的同一周期内命中缓存
        let cached = current(&mut codes, &token, 1, 61);
        assert!(cached == rolled);
        // 再回到 90 秒同样重新生成
        let forward = current(&mut codes, &token, 1, 90);
        assert!(forward == expected_90);
        // 回拨到 59 秒周期
        let back_edge = current(&mut codes, &token, 1, 59);
        assert!(back_edge == expected_59);
    }

    #[test]
    fn leading_zeros_are_preserved_in_code_and_grouped() {
        let token = token("leading-zero", 6, 30);
        let mut found: Option<(u64, String)> = None;
        for step in 0..4000u64 {
            let now = step * 30;
            if let Some(code) = otp::generate_code_for(&token, now) {
                if code.starts_with('0') {
                    found = Some((now, code));
                    break;
                }
            }
        }
        let (now, expected) = found.expect("合成密钥应能生成前导零验证码");
        assert!(expected.len() == 6);
        let mut codes = Codes::default();
        let got = current(&mut codes, &token, 1, now);
        assert!(got.as_deref() == Some(expected.as_str()));
        let cached = current(&mut codes, &token, 1, now + 1);
        assert!(cached == got);
        assert!(grouped(&expected) == format!("{} {}", &expected[..3], &expected[3..]));
    }

    #[test]
    fn same_period_revision_change_invalidates_cache() {
        let old = token_with("rev", 6, 30, SYNTHETIC_SECRET);
        let new = token_with("rev", 8, 30, SYNTHETIC_SECRET_B);
        let mut codes = Codes::default();
        let old_expected = otp::generate_code_for(&old, 90);
        let new_expected = otp::generate_code_for(&new, 90);
        assert!(old_expected.is_some());
        assert!(new_expected.is_some());

        let first = current(&mut codes, &old, 1, 90);
        assert!(first == old_expected);
        // 同周期内修订号变化：旧缓存失效，按新修订重新生成
        let after_bump = current(&mut codes, &new, 2, 90);
        assert!(after_bump == new_expected);
        let bumped_len = after_bump.as_ref().map(|code| code.len());
        assert!(bumped_len == Some(8));
    }

    #[test]
    fn invalid_period_removes_entry_and_returns_none() {
        let valid = token("period-check", 6, 30);
        let mut codes = Codes::default();
        let old = current(&mut codes, &valid, 1, 60);
        assert!(old.is_some());

        let mut zero = valid.clone();
        zero.period = 0;
        assert!(current(&mut codes, &zero, 1, 60).is_none());

        // 同 id 换密钥与位数：旧缓存已移除，必须重新生成
        let mut replaced = valid.clone();
        replaced.secret = base32::encode(SYNTHETIC_SECRET_B);
        replaced.digits = 8;
        let expected = otp::generate_code_for(&replaced, 60);
        assert!(expected.is_some());
        let got = current(&mut codes, &replaced, 1, 60);
        assert!(got == expected);

        let mut negative = valid.clone();
        negative.period = -30;
        assert!(current(&mut codes, &negative, 1, 60).is_none());
    }

    #[test]
    fn failed_generation_removes_stale_entry_and_is_not_cached() {
        let valid = token("failure", 6, 30);
        let mut codes = Codes::default();
        let old = current(&mut codes, &valid, 1, 60);
        assert!(old.is_some());

        // 密钥内容变更时约定由调用端递增修订号：旧码仍留在修订 1
        let mut broken = valid.clone();
        broken.secret = "not-base32!!".to_string();
        assert!(current(&mut codes, &broken, 2, 60).is_none());
        // 生成失败不得写入或残留该 id 的缓存项
        assert!(!codes.entries.contains_key(&broken.id));

        // 恢复有效密钥后沿用修订 2：失败未污染该修订，必须重新生成并缓存修订 2
        let mut recovered = valid.clone();
        recovered.digits = 8;
        let expected = otp::generate_code_for(&recovered, 60);
        assert!(expected.is_some());
        let got = current(&mut codes, &recovered, 2, 60);
        assert!(got == expected);
        let cached_revision = codes.entries.get(&recovered.id).map(|entry| entry.revision);
        assert!(cached_revision == Some(2));
    }

    #[test]
    fn retain_keeps_visible_ids_only() {
        let a_old = token("id-a", 6, 30);
        let b_old = token("id-b", 6, 30);
        let c_old = token("id-c", 6, 30);
        let mut codes = Codes::default();
        let a_expected = current(&mut codes, &a_old, 1, 60);
        let b_expected = current(&mut codes, &b_old, 1, 60);
        let c_expected = current(&mut codes, &c_old, 1, 60);
        assert!(a_expected.is_some());
        assert!(b_expected.is_some());
        assert!(c_expected.is_some());

        let ids: HashSet<String> = ["id-a".to_string(), "id-c".to_string()]
            .into_iter()
            .collect();
        codes.retain(|id| ids.contains(id));

        // 保留可见项：同修订同周期命中旧缓存
        let mut a_changed = a_old.clone();
        a_changed.digits = 8;
        assert!(current(&mut codes, &a_changed, 1, 60) == a_expected);

        let mut c_changed = c_old.clone();
        c_changed.digits = 8;
        assert!(current(&mut codes, &c_changed, 1, 60) == c_expected);

        // 被移除项：同修订同周期重新生成
        let mut b_changed = b_old.clone();
        b_changed.digits = 8;
        let b_new_expected = otp::generate_code_for(&b_changed, 60);
        assert!(b_new_expected.is_some());
        let b_got = current(&mut codes, &b_changed, 1, 60);
        assert!(b_got == b_new_expected);
    }

    #[test]
    fn clear_drops_all_entries() {
        let token_a = token("clear-a", 6, 30);
        let mut codes = Codes::default();
        let old = current(&mut codes, &token_a, 1, 60);
        assert!(old.is_some());
        codes.clear();
        let mut changed = token_a.clone();
        changed.digits = 8;
        let expected = otp::generate_code_for(&changed, 60);
        assert!(expected.is_some());
        assert!(current(&mut codes, &changed, 1, 60) == expected);
    }

    #[test]
    fn grouped_formats_only_six_to_eight_ascii_digits() {
        assert!(grouped("123456") == "123 456");
        assert!(grouped("1234567") == "1234 567");
        assert!(grouped("12345678") == "1234 5678");
        assert!(grouped("012345") == "012 345");
        assert!(grouped("0000000") == "0000 000");
        assert!(grouped("01234567") == "0123 4567");
        assert!(grouped("12345") == "12345");
        assert!(grouped("123456789") == "123456789");
        assert!(grouped("12345a") == "12345a");
        assert!(grouped("１２３４５６") == "１２３４５６");
        assert!(grouped("") == "");
        assert!(grouped("123 456") == "123 456");
    }
}
