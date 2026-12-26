//! 编辑草稿与实时预览模型：只做校验与构建，不执行写入或生成持久化 ID。

use keyden_core::base32;
use keyden_core::models::{TOTPAlgorithm, Token};
use keyden_core::otp;

/// 编辑/新建表单草稿。禁止派生 Debug 或打印原文，避免泄露密钥。
pub struct Draft {
    pub issuer: String,
    pub account: String,
    pub label: String,
    pub secret: String,
    pub digits: i32,
    pub period: String,
    pub algorithm: TOTPAlgorithm,
    original: Option<Token>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftError {
    EmptySecret,
    InvalidSecret,
    InvalidDigits,
    InvalidPeriod,
}

/// 校验通过后的可生成参数
struct Validated {
    secret: String,
    digits: i32,
    period: i32,
}

impl Draft {
    /// 新建草稿默认 6 位、30 秒、SHA1；编辑时保留原始 Token。
    pub fn new(source: Option<&Token>) -> Self {
        match source {
            Some(token) => Draft {
                issuer: token.issuer.clone(),
                account: token.account.clone(),
                label: token.label.clone(),
                secret: token.secret.clone(),
                digits: token.digits,
                period: token.period.to_string(),
                algorithm: token.algorithm,
                original: Some(token.clone()),
            },
            None => Draft {
                issuer: String::new(),
                account: String::new(),
                label: String::new(),
                secret: String::new(),
                digits: 6,
                period: "30".to_string(),
                algorithm: TOTPAlgorithm::Sha1,
                original: None,
            },
        }
    }

    /// 仅生成预览验证码，不生成 UUID，也不写入任何状态。
    pub fn preview(&self, now: u64) -> Result<String, DraftError> {
        let validated = self.validate()?;
        otp::generate_code(
            &validated.secret,
            validated.digits,
            validated.period,
            self.algorithm,
            now,
        )
        .ok_or(DraftError::InvalidSecret)
    }

    /// 扫码候选沿用编辑校验，保留核心允许的历史位数和周期，不生成新 ID。
    pub fn validate_import(token: &Token) -> Result<(), DraftError> {
        Self::new(Some(token)).validate().map(|_| ())
    }

    /// 生成待写入的 Token；更新/入库时间由核心写入接口负责。
    pub fn build(&self) -> Result<Token, DraftError> {
        let validated = self.validate()?;
        let mut token = Token::with_options(
            &self.issuer,
            &self.account,
            &self.label,
            &validated.secret,
            validated.digits,
            validated.period,
            self.algorithm,
        );
        if let Some(original) = &self.original {
            // 编辑保留原账号身份、置顶与排序
            token.id = original.id.clone();
            token.is_pinned = original.is_pinned;
            token.sort_order = original.sort_order;
        }
        Ok(token)
    }

    /// 预览与构建共用的严格校验
    fn validate(&self) -> Result<Validated, DraftError> {
        if self.secret.trim().is_empty() {
            return Err(DraftError::EmptySecret);
        }
        let normalized = base32::normalize(&self.secret);
        if base32::decode(&normalized).is_none() {
            return Err(DraftError::InvalidSecret);
        }

        let digits = self.validate_digits()?;
        let period = self.validate_period()?;
        Ok(Validated {
            secret: normalized,
            digits,
            period,
        })
    }

    /// 手工输入只允许 6/7/8 位；历史值仅可在未改动且核心可接受时保留。
    fn validate_digits(&self) -> Result<i32, DraftError> {
        let manual = matches!(self.digits, 6 | 7 | 8);
        let historical = self.original.as_ref().is_some_and(|original| {
            self.digits == original.digits && (1..=9).contains(&self.digits)
        });
        if manual || historical {
            Ok(self.digits)
        } else {
            Err(DraftError::InvalidDigits)
        }
    }

    /// 手工周期为 trim 后 ASCII 十进制 1..3600；历史正值原样保留。
    fn validate_period(&self) -> Result<i32, DraftError> {
        let trimmed = self.period.trim();
        if trimmed.is_empty() {
            return Err(DraftError::InvalidPeriod);
        }
        let mut value: i32 = 0;
        for byte in trimmed.bytes() {
            if !byte.is_ascii_digit() {
                return Err(DraftError::InvalidPeriod);
            }
            value = value
                .checked_mul(10)
                .and_then(|v| v.checked_add(i32::from(byte - b'0')))
                .ok_or(DraftError::InvalidPeriod)?;
        }
        let manual = (1..=3600).contains(&value);
        let historical = self
            .original
            .as_ref()
            .is_some_and(|original| value == original.period && original.period > 0);
        if manual || historical {
            Ok(value)
        } else {
            Err(DraftError::InvalidPeriod)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_secret(data: &[u8]) -> String {
        base32::encode(data)
    }

    fn preview_ok(draft: &Draft, now: u64) -> String {
        match draft.preview(now) {
            Ok(code) => code,
            Err(err) => panic!("预览失败: {:?}", err),
        }
    }

    fn build_ok(draft: &Draft) -> Token {
        match draft.build() {
            Ok(token) => token,
            Err(err) => panic!("构建失败: {:?}", err),
        }
    }

    #[test]
    fn new_defaults_and_no_original() {
        let draft = Draft::new(None);
        assert!(draft.issuer.is_empty());
        assert!(draft.account.is_empty());
        assert!(draft.label.is_empty());
        assert!(draft.secret.is_empty());
        assert_eq!(draft.digits, 6);
        assert_eq!(draft.period, "30");
        assert_eq!(draft.algorithm, TOTPAlgorithm::Sha1);
        assert!(draft.original.is_none());
    }

    #[test]
    fn preview_matches_core_for_all_algorithms_and_digits() {
        let secret = synthetic_secret(b"draft-preview-key");
        let now = 1_234_567_u64;
        for algorithm in [
            TOTPAlgorithm::Sha1,
            TOTPAlgorithm::Sha256,
            TOTPAlgorithm::Sha512,
        ] {
            for digits in [6, 7, 8] {
                let mut draft = Draft::new(None);
                draft.secret = secret.clone();
                draft.digits = digits;
                draft.period = "30".to_string();
                draft.algorithm = algorithm;
                let expected = otp::generate_code(&secret, digits, 30, algorithm, now)
                    .expect("核心应能生成验证码");
                let actual = preview_ok(&draft, now);
                assert!(actual == expected, "预览结果应与核心一致");
                assert!(actual.len() == digits as usize, "验证码位数应匹配");
                assert!(
                    actual.bytes().all(|b| b.is_ascii_digit()),
                    "验证码应为十进制数字"
                );
                let built = build_ok(&draft);
                assert!(built.digits == digits);
                assert!(built.period == 30);
                assert!(built.algorithm == algorithm);
            }
        }
    }

    #[test]
    fn period_bounds_trim_and_invalid_inputs() {
        let secret = synthetic_secret(b"draft-period-key");
        for valid in ["1", "30", "3600", " 45 ", "\t60\n"] {
            let mut draft = Draft::new(None);
            draft.secret = secret.clone();
            draft.period = valid.to_string();
            let built = build_ok(&draft);
            assert!(built.period >= 1 && built.period <= 3600);
            assert!(draft.preview(1234).is_ok());
        }
        let invalid = [
            "",
            "   ",
            "0",
            "3601",
            "-1",
            "+30",
            "1.5",
            "12a",
            "abc",
            "2147483648",
            "999999999999999999999999",
            "１２",
        ];
        for raw in invalid {
            let mut draft = Draft::new(None);
            draft.secret = secret.clone();
            draft.period = raw.to_string();
            assert_eq!(
                draft.build().err(),
                Some(DraftError::InvalidPeriod),
                "非法周期应被拒绝"
            );
            assert_eq!(
                draft.preview(1234).err(),
                Some(DraftError::InvalidPeriod),
                "预览应复用周期校验"
            );
        }
    }

    #[test]
    fn secret_validation_and_raw_text_preserved() {
        let encoded = synthetic_secret(b"draft-secret-key");
        let mut spaced = String::new();
        for (i, ch) in encoded.to_ascii_lowercase().chars().enumerate() {
            if i > 0 && i % 4 == 0 {
                spaced.push(' ');
            }
            spaced.push(ch);
        }
        let mut draft = Draft::new(None);
        draft.issuer = " My Issuer ".to_string();
        draft.account = " User@Example.COM ".to_string();
        draft.label = " My Label ".to_string();
        draft.secret = format!("  {}  ", spaced);
        let built = build_ok(&draft);
        assert!(built.secret == encoded, "密钥应按核心规则规范化");
        assert!(built.issuer == " My Issuer ");
        assert!(built.account == " User@Example.COM ");
        assert!(built.label == " My Label ");

        for blank in ["", "   ", "\t\n"] {
            let mut empty = Draft::new(None);
            empty.secret = blank.to_string();
            assert_eq!(empty.build().err(), Some(DraftError::EmptySecret));
            assert_eq!(empty.preview(1).err(), Some(DraftError::EmptySecret));
        }
        for bad in ["not-base32!!", "123", "====", "\tJBSWY3DP\t"] {
            let mut invalid = Draft::new(None);
            invalid.secret = bad.to_string();
            assert_eq!(invalid.build().err(), Some(DraftError::InvalidSecret));
            assert_eq!(invalid.preview(1).err(), Some(DraftError::InvalidSecret));
        }
    }

    #[test]
    fn new_digits_only_allow_6_7_8() {
        let secret = synthetic_secret(b"draft-digits-key");
        for digits in [6, 7, 8] {
            let mut draft = Draft::new(None);
            draft.secret = secret.clone();
            draft.digits = digits;
            assert!(build_ok(&draft).digits == digits);
            assert!(draft.preview(10).is_ok());
        }
        for digits in [0, 1, 2, 5, 9, 10, -1] {
            let mut draft = Draft::new(None);
            draft.secret = secret.clone();
            draft.digits = digits;
            assert_eq!(
                draft.build().err(),
                Some(DraftError::InvalidDigits),
                "新建不得使用表单外位数"
            );
            assert_eq!(draft.preview(10).err(), Some(DraftError::InvalidDigits));
        }
    }

    #[test]
    fn edit_preserves_id_pin_sort_and_applies_changes() {
        let old_secret = synthetic_secret(b"draft-edit-old");
        let new_secret = synthetic_secret(b"draft-edit-new");
        let mut original = Token::with_options(
            "Old",
            "old@example.com",
            "Old Label",
            &old_secret,
            6,
            30,
            TOTPAlgorithm::Sha1,
        );
        original.sort_order = 42;
        original.is_pinned = true;
        let original_id = original.id.clone();

        let mut draft = Draft::new(Some(&original));
        assert!(draft.issuer == "Old");
        assert!(draft.account == "old@example.com");
        assert!(draft.label == "Old Label");
        assert!(draft.secret == old_secret);
        assert_eq!(draft.digits, 6);
        assert_eq!(draft.period, "30");
        assert_eq!(draft.algorithm, TOTPAlgorithm::Sha1);
        assert!(draft
            .original
            .as_ref()
            .is_some_and(|token| token.id == original_id));

        draft.issuer = "New Issuer".to_string();
        draft.account = "new@example.com".to_string();
        draft.label = "New Label".to_string();
        draft.secret = new_secret.clone();
        draft.digits = 8;
        draft.period = "60".to_string();
        draft.algorithm = TOTPAlgorithm::Sha512;
        let built = build_ok(&draft);
        assert!(built.id == original_id, "编辑应保留原 ID");
        assert!(built.is_pinned, "编辑应保留置顶状态");
        assert!(built.sort_order == 42, "编辑应保留排序");
        assert!(built.issuer == "New Issuer");
        assert!(built.account == "new@example.com");
        assert!(built.label == "New Label");
        assert!(built.secret == new_secret);
        assert!(built.digits == 8);
        assert!(built.period == 60);
        assert!(built.algorithm == TOTPAlgorithm::Sha512);
        assert!(draft.preview(500).is_ok());
    }

    #[test]
    fn historical_digits_and_period_preserved_only_when_unchanged() {
        let secret = synthetic_secret(b"draft-history-key");
        let now = 987_654_u64;
        let mut original = Token::with_options(
            "Legacy",
            "legacy@example.com",
            "",
            &secret,
            5,
            86_400,
            TOTPAlgorithm::Sha256,
        );
        original.sort_order = 9;
        original.is_pinned = true;
        let original_id = original.id.clone();

        let mut draft = Draft::new(Some(&original));
        assert_eq!(draft.digits, 5);
        assert_eq!(draft.period, "86400");
        let expected = otp::generate_code(&secret, 5, 86_400, TOTPAlgorithm::Sha256, now)
            .expect("核心应能生成历史参数验证码");
        assert!(preview_ok(&draft, now) == expected);
        let built = build_ok(&draft);
        assert!(built.id == original_id);
        assert!(built.digits == 5);
        assert!(built.period == 86_400);
        assert!(built.sort_order == 9);
        assert!(built.is_pinned);

        // 历史异常值不能作为新值写入
        draft.digits = 4;
        assert_eq!(draft.build().err(), Some(DraftError::InvalidDigits));
        draft.digits = 9;
        assert_eq!(draft.build().err(), Some(DraftError::InvalidDigits));
        draft.digits = 6;
        assert!(draft.build().is_ok());
        draft.digits = 5;
        draft.period = " 86400 ".to_string();
        assert!(draft.preview(now).is_ok());
        draft.period = "7200".to_string();
        assert_eq!(draft.build().err(), Some(DraftError::InvalidPeriod));
        draft.period = "60".to_string();
        assert!(draft.build().is_ok());

        // 历史位数 1..=9 未改动可保留，0/10 不接受
        for digits in [1, 9] {
            let historical =
                Token::with_options("Legacy", "", "", &secret, digits, 30, TOTPAlgorithm::Sha1);
            let retained = Draft::new(Some(&historical));
            assert!(build_ok(&retained).digits == digits);
        }
        for digits in [0, 10] {
            let historical =
                Token::with_options("Legacy", "", "", &secret, digits, 30, TOTPAlgorithm::Sha1);
            let retained = Draft::new(Some(&historical));
            assert_eq!(retained.build().err(), Some(DraftError::InvalidDigits));
        }

        // 历史周期正值可原样保留，0 或负数不接受
        let boundary = Token::with_options("Legacy", "", "", &secret, 6, 3601, TOTPAlgorithm::Sha1);
        let retained = Draft::new(Some(&boundary));
        assert!(build_ok(&retained).period == 3601);
        let mut changed = retained;
        changed.period = "3602".to_string();
        assert_eq!(changed.build().err(), Some(DraftError::InvalidPeriod));
        for period in [0, -5] {
            let invalid_history =
                Token::with_options("Legacy", "", "", &secret, 6, period, TOTPAlgorithm::Sha1);
            let retained = Draft::new(Some(&invalid_history));
            assert_eq!(retained.build().err(), Some(DraftError::InvalidPeriod));
        }
    }

    #[test]
    fn new_account_build_produces_unique_ids() {
        let secret = synthetic_secret(b"draft-unique-key");
        let make_draft = || {
            let mut draft = Draft::new(None);
            draft.issuer = "Service".to_string();
            draft.account = "user@example.com".to_string();
            draft.secret = secret.clone();
            draft
        };
        let first = build_ok(&make_draft());
        let second = build_ok(&make_draft());
        assert!(!first.id.is_empty());
        assert!(!second.id.is_empty());
        assert!(first.id != second.id, "新建账号应生成唯一 ID");
        let same_draft = make_draft();
        let third = build_ok(&same_draft);
        let fourth = build_ok(&same_draft);
        assert!(third.id != fourth.id, "重复构建不应复用 UUID");
    }
}
