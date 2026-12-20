//! TOTP 验证码生成（RFC 6238），引擎为 totp-rs，参数语义对齐 TOTPService.swift

use crate::base32;
use crate::models::{TOTPAlgorithm, Token};

/// 生成 TOTP 验证码
///
/// * `time` — Unix 秒数
/// * 非法 secret / 参数返回 None（与 Swift 版返回 nil 一致）
pub fn generate_code(
    secret: &str,
    digits: i32,
    period: i32,
    algorithm: TOTPAlgorithm,
    time: u64,
) -> Option<String> {
    if digits < 1 || digits > 10 || period < 1 {
        return None;
    }
    let secret_bytes = base32::decode(secret)?;
    let algo = match algorithm {
        TOTPAlgorithm::Sha1 => totp_rs::Algorithm::SHA1,
        TOTPAlgorithm::Sha256 => totp_rs::Algorithm::SHA256,
        TOTPAlgorithm::Sha512 => totp_rs::Algorithm::SHA512,
    };
    // 使用 unchecked：totp-rs 的 new() 会强制 RFC 最小 secret 长度（10 字节），
    // 而原版对任意可解码 secret 均可生成——保持宽松行为一致
    let totp = totp_rs::TOTP::new_unchecked(
        algo,
        digits as usize,
        1, // skew 容忍 1 步（仅影响校验窗口，不影响生成）
        period as u64,
        secret_bytes,
    );
    Some(totp.generate(time))
}

/// 为 Token 生成当前验证码
pub fn generate_code_for(token: &Token, time: u64) -> Option<String> {
    generate_code(
        &token.secret,
        token.digits,
        token.period,
        token.algorithm,
        time,
    )
}

/// 距下一次刷新的剩余秒数：period - (now % period)
pub fn remaining_seconds(period: i32, now: u64) -> i32 {
    let period = period.max(1) as u64;
    (period - (now % period)) as i32
}

/// 倒计时进度（0.0 ~ 1.0）
pub fn progress(period: i32, now: u64) -> f64 {
    let p = period.max(1) as f64;
    remaining_seconds(period, now) as f64 / p
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base32::encode;

    /// RFC 6238 附录 B 官方测试向量（8 位码）
    /// SHA1 secret: "12345678901234567890"
    /// SHA256 secret: "12345678901234567890123456789012"（32 字节）
    /// SHA512 secret: 64 字节 "12345678901234567890" ×3 + "1234"
    #[test]
    fn rfc6238_vectors() {
        let sha1_secret = encode(b"12345678901234567890");
        let sha256_secret = encode(b"12345678901234567890123456789012");
        let mut sha512_bytes = Vec::new();
        for _ in 0..3 {
            sha512_bytes.extend_from_slice(b"12345678901234567890");
        }
        sha512_bytes.extend_from_slice(b"1234");
        let sha512_secret = encode(&sha512_bytes);

        let cases: &[(TOTPAlgorithm, &str, u64, &str)] = &[
            (TOTPAlgorithm::Sha1, &sha1_secret, 59, "94287082"),
            (TOTPAlgorithm::Sha1, &sha1_secret, 1111111109, "07081804"),
            (TOTPAlgorithm::Sha1, &sha1_secret, 1111111111, "14050471"),
            (TOTPAlgorithm::Sha1, &sha1_secret, 1234567890, "89005924"),
            (TOTPAlgorithm::Sha1, &sha1_secret, 2000000000, "69279037"),
            (TOTPAlgorithm::Sha1, &sha1_secret, 20000000000, "65353130"),
            (TOTPAlgorithm::Sha256, &sha256_secret, 59, "46119246"),
            (
                TOTPAlgorithm::Sha256,
                &sha256_secret,
                1111111109,
                "68084774",
            ),
            (
                TOTPAlgorithm::Sha256,
                &sha256_secret,
                1111111111,
                "67062674",
            ),
            (
                TOTPAlgorithm::Sha256,
                &sha256_secret,
                1234567890,
                "91819424",
            ),
            (
                TOTPAlgorithm::Sha256,
                &sha256_secret,
                2000000000,
                "90698825",
            ),
            (
                TOTPAlgorithm::Sha256,
                &sha256_secret,
                20000000000,
                "77737706",
            ),
            (TOTPAlgorithm::Sha512, &sha512_secret, 59, "90693936"),
            (
                TOTPAlgorithm::Sha512,
                &sha512_secret,
                1111111109,
                "25091201",
            ),
            (
                TOTPAlgorithm::Sha512,
                &sha512_secret,
                1111111111,
                "99943326",
            ),
            (
                TOTPAlgorithm::Sha512,
                &sha512_secret,
                1234567890,
                "93441116",
            ),
            (
                TOTPAlgorithm::Sha512,
                &sha512_secret,
                2000000000,
                "38618901",
            ),
            (
                TOTPAlgorithm::Sha512,
                &sha512_secret,
                20000000000,
                "47863826",
            ),
        ];

        for (algo, secret, time, expected) in cases {
            let code = generate_code(secret, 8, 30, *algo, *time)
                .unwrap_or_else(|| panic!("生成失败: {:?} @ {}", algo, time));
            assert_eq!(&code, expected, "RFC6238 {:?} @ {}", algo, time);
        }
    }

    #[test]
    fn six_digit_padding() {
        // 自造向量：SHA1/30s，验证 6 位零填充行为
        let secret = encode(b"12345678901234567890");
        let code = generate_code(&secret, 6, 30, TOTPAlgorithm::Sha1, 59).unwrap();
        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn invalid_inputs() {
        assert!(generate_code("not-base32!!", 6, 30, TOTPAlgorithm::Sha1, 0).is_none());
        assert!(generate_code("JBSWY3DP", 0, 30, TOTPAlgorithm::Sha1, 0).is_none());
        assert!(generate_code("JBSWY3DP", 6, 0, TOTPAlgorithm::Sha1, 0).is_none());
    }

    #[test]
    fn remaining_and_progress() {
        assert_eq!(remaining_seconds(30, 59), 1);
        assert_eq!(remaining_seconds(30, 60), 30);
        assert_eq!(remaining_seconds(30, 90), 30);
        assert_eq!(remaining_seconds(30, 75), 15);
        assert!((progress(30, 75) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn same_window_same_code() {
        let secret = encode(b"hello");
        // 窗口边界：33334*30 = 1000020
        let a = generate_code(&secret, 6, 30, TOTPAlgorithm::Sha1, 1_000_001).unwrap();
        let b = generate_code(&secret, 6, 30, TOTPAlgorithm::Sha1, 1_000_019).unwrap();
        assert_eq!(a, b);
        let c = generate_code(&secret, 6, 30, TOTPAlgorithm::Sha1, 1_000_020).unwrap();
        assert_ne!(a, c);
    }
}
