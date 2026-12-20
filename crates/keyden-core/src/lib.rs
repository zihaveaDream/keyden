//! keyden 核心库：TOTP 生成、加密保管库、otpauth 解析、Google 迁移、
//! 导入导出与 GitHub Gist 同步。GPUI 桌面应用与 CLI 共用，保证行为一致。
//!
//! 数据格式与 macOS 版 keyden（Swift）保持兼容：
//! - Vault / Token 的 JSON 字段名与顺序一致
//! - `updatedAt` 使用 Swift Date 的序列化约定（2001-01-01 起的双精度秒数）
//! - Gist 同步负载为明文 Vault JSON，可跨平台互通

pub mod base32;
pub mod crypto;
pub mod import_export;
pub mod migration;
pub mod models;
pub mod otp;
pub mod paths;
pub mod qr;
pub mod secret_store;
pub mod settings;
pub mod store;
pub mod sync;

/// Swift 参考纪元（2001-01-01 00:00:00 UTC）与 Unix 纪元的秒数差
pub const SWIFT_REFERENCE_DATE_DELTA: f64 = 978_307_200.0;

/// 当前时间的 Swift Date 表示（2001 纪元秒数，双精度）
pub fn swift_now() -> f64 {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    unix - SWIFT_REFERENCE_DATE_DELTA
}

/// 当前 Unix 秒数（整秒）
pub fn unix_now() -> u64 {
    // 迁移夹具：仅在该 feature 下生效，固定时间前先解析应用目录以强制隔离
    #[cfg(feature = "migration-fixture")]
    if let Some(raw) = std::env::var_os("KEYDEN_FIXTURE_UNIX") {
        let _ = paths::app_dir();
        // 严格转 Unicode 并解析；非法值直接 panic，不回显原始内容
        let text = raw
            .into_string()
            .unwrap_or_else(|_| panic!("KEYDEN_FIXTURE_UNIX 不是合法 Unicode"));
        return text
            .parse::<u64>()
            .unwrap_or_else(|_| panic!("KEYDEN_FIXTURE_UNIX 不是合法 Unix 秒数"));
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
