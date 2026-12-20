//! 数据目录与文件路径解析（Windows: %APPDATA%\keyden）

use std::path::PathBuf;

/// 应用数据目录（等价 macOS 的 ~/Library/Application Support/Keyden）
pub fn app_dir() -> PathBuf {
    #[cfg(feature = "migration-fixture")]
    {
        return fixture_app_dir();
    }
    #[cfg(not(feature = "migration-fixture"))]
    {
        if let Ok(custom) = std::env::var("KEYDEN_DATA_DIR") {
            return PathBuf::from(custom);
        }
        dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("keyden")
    }
}

/// 隔离构建：数据目录必须真实存在且严格位于仓库 .tmp/gpui-migration 内
#[cfg(feature = "migration-fixture")]
fn fixture_app_dir() -> PathBuf {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("无法由 CARGO_MANIFEST_DIR 推导仓库根目录");
    let base = repo_root
        .join(".tmp")
        .join("gpui-migration")
        .canonicalize()
        .expect("隔离基准目录 .tmp/gpui-migration 不存在");
    let raw = std::env::var("KEYDEN_DATA_DIR").expect("隔离构建缺少 KEYDEN_DATA_DIR");
    let dir = PathBuf::from(raw)
        .canonicalize()
        .expect("KEYDEN_DATA_DIR 不存在");
    if dir == base || !dir.starts_with(&base) || !dir.is_dir() {
        panic!("KEYDEN_DATA_DIR 必须严格位于隔离目录 .tmp/gpui-migration 内");
    }
    dir
}

/// 加密保管库文件
pub fn vault_file() -> PathBuf {
    app_dir().join("vault.enc")
}

/// 设置文件
pub fn settings_file() -> PathBuf {
    app_dir().join("settings.json")
}

/// 确保数据目录存在
pub fn ensure_app_dir() -> std::io::Result<()> {
    std::fs::create_dir_all(app_dir())
}
