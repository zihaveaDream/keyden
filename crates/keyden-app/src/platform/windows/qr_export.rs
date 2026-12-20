//! 单账户二维码导出：生成 512px PNG，保存到下载目录并在资源管理器中定位。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use keyden_core::models::Token;

/// 安全名称最大字符数（按 Unicode 字符计）。
const MAX_SAFE_NAME_CHARS: usize = 64;
/// 同名序号上限：基础名 + `-2` 至 `-1000`。
const MAX_DUPLICATE_INDEX: u32 = 1000;
/// 二维码图片边长（像素）。
const QR_SIZE: u32 = 512;

/// 生成并保存单个账户二维码，随后在资源管理器中定位文件。
/// 隔离构建（`migration-fixture`）写入固定目录且不启动资源管理器。
pub fn save_and_reveal(token: &Token) -> Result<(), String> {
    let url = token.otpauth_url();
    let display_name = token.display_name();
    let dir = export_dir()?;
    let path = save_qr_png_to_dir(&dir, &display_name, &url)?;

    #[cfg(feature = "migration-fixture")]
    {
        // 隔离模式只落盘，不启动外部程序。
        let _ = path;
        Ok(())
    }
    #[cfg(not(feature = "migration-fixture"))]
    {
        reveal_in_explorer(&path)
    }
}

/// 解析导出目录。
#[cfg(feature = "migration-fixture")]
fn export_dir() -> Result<PathBuf, String> {
    // 隔离构建固定为数据目录下的 downloads，并自动创建。
    let dir = keyden_core::paths::app_dir().join("downloads");
    std::fs::create_dir_all(&dir).map_err(|_| "创建下载目录失败".to_string())?;
    Ok(dir)
}

/// 解析导出目录。
#[cfg(not(feature = "migration-fixture"))]
fn export_dir() -> Result<PathBuf, String> {
    // 普通构建使用系统下载目录；无目录直接报错。
    dirs::download_dir().ok_or_else(|| "未找到下载目录".to_string())
}

/// 在资源管理器中选中目标文件（参数 `/select,` 与路径分开传递）。
#[cfg(not(feature = "migration-fixture"))]
fn reveal_in_explorer(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer")
            .arg("/select,")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|_| "reveal failed".to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("reveal failed".to_string())
    }
}

/// 将显示名清理为文件名安全名称：
/// 仅保留字母数字、`-`、`_`，其余替换为 `_`，去两端 `_`，
/// 空名回退为 `token`，最多保留 64 个字符。
fn sanitize_name(display_name: &str) -> String {
    let mapped: String = display_name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let limited: String = mapped
        .trim_matches('_')
        .chars()
        .take(MAX_SAFE_NAME_CHARS)
        .collect();
    if limited.is_empty() {
        "token".to_string()
    } else {
        limited
    }
}

/// 生成第 `index` 个候选文件名（1 为无后缀，2 至 1000 追加 `-N`）。
fn candidate_file_name(safe_name: &str, index: u32) -> String {
    if index <= 1 {
        format!("keyden_qr_{}.png", safe_name)
    } else {
        format!("keyden_qr_{}-{}.png", safe_name, index)
    }
}

/// 编码二维码 PNG 并写入指定目录（供保存流程与隔离测试复用）。
fn save_qr_png_to_dir(dir: &Path, display_name: &str, url: &str) -> Result<PathBuf, String> {
    let png = keyden_core::qr::encode_qr_png(url, QR_SIZE)?;
    write_png_to_dir(dir, &png, display_name)
}

/// 写入 PNG：同目录 create_new 临时文件 → sync_all → hard_link 原子发布 → 删除本次临时链接。
fn write_png_to_dir(dir: &Path, png: &[u8], display_name: &str) -> Result<PathBuf, String> {
    if !dir.is_dir() {
        return Err("下载目录不可用".to_string());
    }
    let safe_name = sanitize_name(display_name);
    let (temp_path, mut file) = create_unique_temp(dir)?;

    if file.write_all(png).is_err() {
        drop(file);
        return Err(cleanup_and_report("写入二维码失败", &temp_path));
    }
    if file.sync_all().is_err() {
        drop(file);
        return Err(cleanup_and_report("同步二维码文件失败", &temp_path));
    }
    drop(file);

    let mut published: Option<PathBuf> = None;
    for index in 1..=MAX_DUPLICATE_INDEX {
        let target = dir.join(candidate_file_name(&safe_name, index));
        match std::fs::hard_link(&temp_path, &target) {
            Ok(()) => {
                published = Some(target);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(cleanup_and_report("发布二维码文件失败", &temp_path)),
        }
    }

    let Some(target) = published else {
        return Err(cleanup_and_report("同名二维码文件过多", &temp_path));
    };

    // 发布后删除本次临时链接。
    match std::fs::remove_file(&temp_path) {
        Ok(()) => Ok(target),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(target),
        Err(_) => Err("临时文件清理失败".to_string()),
    }
}

/// 在目标目录独占创建唯一临时文件，重试避让极小概率的重名。
fn create_unique_temp(dir: &Path) -> Result<(PathBuf, std::fs::File), String> {
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for _ in 0..128 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = format!(".keyden_qr_{}_{}_{}.tmp", pid, nanos, seq);
        let path = dir.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("创建临时文件失败".to_string()),
        }
    }
    Err("创建临时文件失败".to_string())
}

/// 失败时尽力删除本次临时文件，并返回带清理结果的错误信息。
fn cleanup_and_report(message: &str, temp_path: &Path) -> String {
    match std::fs::remove_file(temp_path) {
        Ok(()) => message.to_string(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => message.to_string(),
        Err(_) => format!("{}；临时文件清理失败", message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    /// 测试用唯一临时目录。
    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "keyden_qr_test_{}_{}_{}_{}",
                tag,
                std::process::id(),
                nanos,
                seq
            ));
            std::fs::create_dir_all(&path).expect("创建测试目录失败");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    /// 合成测试 URL（secret 由合成字节编码，非真实凭据）。
    fn synthetic_url() -> String {
        let secret = keyden_core::base32::encode(&[0x0f, 0x1e, 0x2d, 0x3c, 0x4b]);
        let token = Token::new("GitHub", "user@example.com", "", &secret);
        token.otpauth_url()
    }

    #[test]
    fn sanitize_name_maps_and_limits() {
        assert_eq!(
            sanitize_name("GitHub (user@example.com)"),
            "GitHub__user_example_com"
        );
        assert_eq!(sanitize_name("__abc--_"), "abc--");
        assert_eq!(sanitize_name("我的 账号-1_2"), "我的_账号-1_2");
        assert_eq!(sanitize_name(""), "token");
        assert_eq!(sanitize_name("///@@"), "token");
        // 长中文名按字符截断到 64 个
        let long_chinese = "中".repeat(80);
        assert_eq!(sanitize_name(&long_chinese), "中".repeat(64));
        // 长 ASCII 名同样截断到 64 个
        let long_ascii = "a".repeat(80);
        assert_eq!(sanitize_name(&long_ascii), "a".repeat(64));
    }

    #[test]
    fn candidate_file_name_formats_suffixes() {
        assert_eq!(candidate_file_name("token", 1), "keyden_qr_token.png");
        assert_eq!(candidate_file_name("token", 2), "keyden_qr_token-2.png");
        assert_eq!(
            candidate_file_name("token", 1000),
            "keyden_qr_token-1000.png"
        );
    }

    #[test]
    fn repeated_export_does_not_overwrite_and_roundtrips() {
        let dir = TempDir::new("repeat");
        let url = synthetic_url();
        let display_name = "GitHub (user@example.com)";
        let safe = sanitize_name(display_name);

        let first = save_qr_png_to_dir(dir.path(), display_name, &url).expect("首次保存失败");
        assert_eq!(first, dir.path().join(format!("keyden_qr_{}.png", safe)));
        let first_bytes = std::fs::read(&first).expect("读取首次导出失败");

        let second = save_qr_png_to_dir(dir.path(), display_name, &url).expect("再次保存失败");
        assert_eq!(second, dir.path().join(format!("keyden_qr_{}-2.png", safe)));
        assert_ne!(first, second);
        // 已有文件保持原样，未被覆盖
        assert!(
            std::fs::read(&first).expect("复读首次导出失败") == first_bytes,
            "已有二维码文件被覆盖"
        );

        let third = save_qr_png_to_dir(dir.path(), display_name, &url).expect("第三次保存失败");
        assert_eq!(third, dir.path().join(format!("keyden_qr_{}-3.png", safe)));

        // 核心解码后得到同一 otpauth URL
        for path in [&first, &second, &third] {
            let bytes = std::fs::read(path).expect("读取导出文件失败");
            let decoded =
                keyden_core::qr::decode_from_image_bytes(&bytes).expect("核心解码二维码失败");
            assert!(decoded == url, "解码结果与原始 URL 不一致");
        }
        // 临时文件已清理，仅剩三个正式文件
        let entries = std::fs::read_dir(dir.path()).expect("列目录失败").count();
        assert_eq!(entries, 3);
    }

    #[test]
    fn invalid_download_dir_errors() {
        let dir = TempDir::new("invalid");
        let url = synthetic_url();

        // 不存在的目录
        let missing = dir.path().join("missing");
        assert!(save_qr_png_to_dir(&missing, "token", &url).is_err());

        // 文件而非目录
        let file_path = dir.path().join("not_a_dir");
        std::fs::write(&file_path, b"x").expect("创建测试文件失败");
        assert!(save_qr_png_to_dir(&file_path, "token", &url).is_err());
    }

    #[test]
    fn long_chinese_display_name_truncates_in_file_name() {
        let dir = TempDir::new("longname");
        let secret = keyden_core::base32::encode(&[0x11, 0x22, 0x33, 0x44]);
        let long_label = "中".repeat(80);
        let token = Token::new("", "", &long_label, &secret);
        let url = token.otpauth_url();
        let expected_safe = "中".repeat(64);

        let path =
            save_qr_png_to_dir(dir.path(), &token.display_name(), &url).expect("长中文名保存失败");
        assert_eq!(
            path,
            dir.path().join(format!("keyden_qr_{}.png", expected_safe))
        );
        assert!(path.is_file());

        let bytes = std::fs::read(&path).expect("读取长中文名导出失败");
        let decoded = keyden_core::qr::decode_from_image_bytes(&bytes).expect("解码失败");
        assert!(decoded == url, "解码结果与原始 URL 不一致");

        // 再次导出走 -2 后缀，且文件名仍受 64 字符限制
        let second = save_qr_png_to_dir(dir.path(), &token.display_name(), &url)
            .expect("长中文名重复保存失败");
        assert_eq!(
            second,
            dir.path()
                .join(format!("keyden_qr_{}-2.png", expected_safe))
        );
    }
}
