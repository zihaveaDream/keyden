//! 扫码与解析服务：人工文本 / 剪贴板 / 图片文件 / 全屏截图 → 核心解析条目。
//!
//! 供后台线程调用，不做任何 GUI 操作或网络访问；所有失败返回固定短英文码：
//!
//! - `cancelled`：取消标志已置位
//! - `text_too_large`：文本超过 1 MiB
//! - `too_many_lines`：非空行超过 4096 条
//! - `too_many_accounts`：迁移展开后的账户数超过单次写入上限
//! - `clipboard_unavailable`：剪贴板无法打开或读取失败
//! - `clipboard_empty`：剪贴板既无图片，也无非空文本
//! - `file_read_failed`：图片文件无法读取
//! - `file_too_large`：图片文件超过 32 MiB
//! - `image_format_unsupported`：图片格式不在 PNG/JPEG/BMP/WebP/GIF 之内
//! - `image_decode_failed`：图片解码失败（含损坏文件、零尺寸）
//! - `image_too_large`：图片宽高超过 16384 像素或总像素超过 32M
//! - `qr_not_found`：未识别到二维码
//! - `screen_unavailable`：无法枚举显示器、没有显示器或存在逐屏捕获失败
//!
//! 文本约束：整体不超过 1 MiB；非空行最多 4096 条（超出返回 `too_many_lines`）；
//! 裸 Base32 等非 otpauth 行超过 4096 字节视为无效行，与核心解析失败行号
//! 合并后按原始行号升序记入 `failed_lines`；`otpauth://` 与
//! `otpauth-migration://` 合法长行在 1 MiB 总上限内允许超过 4096 字节。

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use image::{ImageFormat, ImageReader, Limits};
use keyden_core::import_export::{parse_paste_text, ParsedEntry};
use keyden_core::models::Vault;
use keyden_core::qr;

use super::draft::Draft;
use super::vault::MAX_BATCH_TOKENS;

/// 扫描来源。
#[derive(Clone)]
pub enum Source {
    /// 直接解析多行文本。
    Text(String),
    /// 读取剪贴板：优先图片，明确无图时再读文本。
    Clipboard,
    /// 解析指定图片文件中的二维码。
    Image(PathBuf),
    /// 逐一捕获屏幕（最多 16 屏）并识别二维码。
    Screen,
}

/// 扫描结果：重复标记与账户一一对齐，坏行按原文单独计数。
#[derive(Clone)]
pub struct ScanResult {
    /// 已展开的解析条目，`duplicate_of` 已按输入内首次出现索引重算。
    pub entries: Vec<ParsedEntry>,
    /// 原始 1 起始坏行号（核心解析失败行 + 超长非空行）。
    pub failed_lines: Vec<usize>,
    /// 与 `entries` 等长：各条目 secret 是否已存在于库中。
    pub vault_duplicates: Vec<bool>,
}

/// 文本上限：1 MiB。
const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// 非空行数上限。
const MAX_NON_EMPTY_LINES: usize = 4096;
/// 非 otpauth 单行的字节阈值（超过判坏行）。
const MAX_LINE_BYTES: usize = 4096;
/// 图片文件上限：32 MiB。
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// 图片宽高上限。
const MAX_IMAGE_DIMENSION: u32 = 16384;
/// 图片总像素上限：32M。
const MAX_IMAGE_PIXELS: u64 = 32 * 1024 * 1024;
/// 解码器内存上限：允许 32M 像素 RGBA 输出与解码器开销。
const MAX_ALLOC_BYTES: u64 = MAX_IMAGE_PIXELS * 8;
/// 全屏逐屏捕获上限。
const MAX_SCREENS: usize = 16;
/// 截图宽度超过该值时等比缩放到该宽度。
const MAX_SCREEN_WIDTH: u32 = 1920;

/// 扫描入口，供后台调用。
pub fn scan(source: Source, existing: &Vault, cancel: &AtomicBool) -> Result<ScanResult, String> {
    check_cancel(cancel)?;
    let text = match source {
        Source::Text(text) => text,
        Source::Clipboard => text_from_clipboard(cancel)?,
        Source::Image(path) => text_from_image_file(&path, cancel)?,
        Source::Screen => text_from_screen(cancel)?,
    };
    check_cancel(cancel)?;
    parse_text_result(&text, existing, cancel)
}

/// 取消检查：统一返回 `cancelled`。
fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("cancelled".to_string())
    } else {
        Ok(())
    }
}

/// 剪贴板：先图片，明确无图（ContentNotAvailable）时再读文本。
fn text_from_clipboard(cancel: &AtomicBool) -> Result<String, String> {
    check_cancel(cancel)?;
    let mut clipboard =
        arboard::Clipboard::new().map_err(|_| "clipboard_unavailable".to_string())?;
    check_cancel(cancel)?;

    match clipboard.get_image() {
        Ok(image) => {
            check_cancel(cancel)?;
            let width = u32::try_from(image.width).map_err(|_| "image_too_large".to_string())?;
            let height = u32::try_from(image.height).map_err(|_| "image_too_large".to_string())?;
            check_dimensions(width, height)?;
            let text = qr::decode_from_rgba(&image.bytes, width, height)
                .ok_or_else(|| "qr_not_found".to_string())?;
            check_cancel(cancel)?;
            return Ok(text);
        }
        // 明确没有图片才回退到文本；其他剪贴板错误直接返回固定码。
        Err(arboard::Error::ContentNotAvailable) => {}
        Err(_) => return Err("clipboard_unavailable".to_string()),
    }

    check_cancel(cancel)?;
    let text = match clipboard.get_text() {
        Ok(text) => text,
        Err(arboard::Error::ContentNotAvailable) => return Err("clipboard_empty".to_string()),
        Err(_) => return Err("clipboard_unavailable".to_string()),
    };
    check_cancel(cancel)?;
    if text.trim().is_empty() {
        return Err("clipboard_empty".to_string());
    }
    Ok(text)
}

/// 读取图片文件（先查元数据，再带硬上限读取），解码二维码。
fn text_from_image_file(path: &Path, cancel: &AtomicBool) -> Result<String, String> {
    check_cancel(cancel)?;
    let file = std::fs::File::open(path).map_err(|_| "file_read_failed".to_string())?;
    let metadata = file
        .metadata()
        .map_err(|_| "file_read_failed".to_string())?;
    if !metadata.is_file() {
        return Err("file_read_failed".to_string());
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err("file_too_large".to_string());
    }

    let mut bytes = Vec::new();
    let mut limited = file.take(MAX_FILE_BYTES + 1);
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| "file_read_failed".to_string())?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("file_too_large".to_string());
    }
    check_cancel(cancel)?;
    decode_qr_from_image_bytes(&bytes, cancel)
}

/// 严格限制格式、尺寸与像素后解码图片字节并识别二维码。
fn decode_qr_from_image_bytes(bytes: &[u8], cancel: &AtomicBool) -> Result<String, String> {
    check_cancel(cancel)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("file_too_large".to_string());
    }

    // 先只读头部判定格式与尺寸，避免超大图片进入完整解码。
    let probe = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "image_decode_failed".to_string())?;
    let format = probe
        .format()
        .ok_or_else(|| "image_format_unsupported".to_string())?;
    if !matches!(
        format,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::Bmp
            | ImageFormat::WebP
            | ImageFormat::Gif
    ) {
        return Err("image_format_unsupported".to_string());
    }
    let (width, height) = probe
        .into_dimensions()
        .map_err(|_| "image_decode_failed".to_string())?;
    check_dimensions(width, height)?;
    check_cancel(cancel)?;

    // 带解码限制的正式解码。
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "image_decode_failed".to_string())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_ALLOC_BYTES);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|_| "image_decode_failed".to_string())?;
    check_cancel(cancel)?;

    qr::decode_from_dynamic_image(&image).ok_or_else(|| "qr_not_found".to_string())
}

/// 图片尺寸/像素校验：零尺寸视为解码失败，越界视为过大。
fn check_dimensions(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("image_decode_failed".to_string());
    }
    if width > MAX_IMAGE_DIMENSION
        || height > MAX_IMAGE_DIMENSION
        || width as u64 * height as u64 > MAX_IMAGE_PIXELS
    {
        return Err("image_too_large".to_string());
    }
    Ok(())
}

/// 全屏截图：最多 16 屏逐一捕获，宽于 1920 时等比缩至 1920，命中即停。
fn text_from_screen(cancel: &AtomicBool) -> Result<String, String> {
    check_cancel(cancel)?;
    let monitors = xcap::Monitor::all().map_err(|_| "screen_unavailable".to_string())?;
    if monitors.is_empty() {
        return Err("screen_unavailable".to_string());
    }

    let mut capture_failed = false;
    for monitor in monitors.into_iter().take(MAX_SCREENS) {
        check_cancel(cancel)?;
        let shot = match monitor.capture_image() {
            Ok(shot) => shot,
            Err(_) => {
                capture_failed = true;
                continue;
            }
        };
        check_cancel(cancel)?;

        let shot = if shot.width() > MAX_SCREEN_WIDTH {
            let ratio = MAX_SCREEN_WIDTH as f64 / shot.width() as f64;
            let height = ((shot.height() as f64 * ratio).round() as u32).max(1);
            image::imageops::resize(
                &shot,
                MAX_SCREEN_WIDTH,
                height,
                image::imageops::FilterType::Triangle,
            )
        } else {
            shot
        };
        check_cancel(cancel)?;

        let decoded = qr::decode_from_rgba(shot.as_raw(), shot.width(), shot.height());
        check_cancel(cancel)?;
        if let Some(text) = decoded {
            return Ok(text);
        }
    }

    if capture_failed {
        Err("screen_unavailable".to_string())
    } else {
        Err("qr_not_found".to_string())
    }
}

/// 按原行交给核心解析。先校验再分配候选序号，避免无效的首项挡住后面的有效账户。
fn parse_text_result(
    text: &str,
    existing: &Vault,
    cancel: &AtomicBool,
) -> Result<ScanResult, String> {
    check_cancel(cancel)?;
    if text.len() > MAX_TEXT_BYTES {
        return Err("text_too_large".to_string());
    }

    let non_empty_lines = text
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .count();
    if non_empty_lines > MAX_NON_EMPTY_LINES {
        return Err("too_many_lines".to_string());
    }

    let empty = Vault::new();
    let mut entries = Vec::with_capacity(non_empty_lines);
    let mut failed_lines = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        check_cancel(cancel)?;
        if line.trim().is_empty() {
            continue;
        }
        if line.len() > MAX_LINE_BYTES && !is_long_otpauth_line(line) {
            failed_lines.push(idx + 1);
            continue;
        }
        let (parsed, _) = parse_paste_text(line, &empty);
        if entries.len() + parsed.len() > MAX_BATCH_TOKENS {
            return Err("too_many_accounts".to_owned());
        }
        let mut invalid = parsed.is_empty();
        for item in parsed {
            check_cancel(cancel)?;
            if Draft::validate_import(&item.token).is_ok() {
                entries.push(item);
            } else {
                invalid = true;
            }
        }
        if invalid {
            failed_lines.push(idx + 1);
        }
    }

    let mut first = HashMap::with_capacity(entries.len());
    let known = existing.secret_index();
    let mut vault_duplicates = Vec::with_capacity(entries.len());
    for (index, item) in entries.iter_mut().enumerate() {
        let secret = item.token.secret.as_str();
        let original = *first.entry(secret).or_insert(index);
        item.duplicate_of = (original != index).then_some(original);
        vault_duplicates.push(known.contains(secret));
    }

    check_cancel(cancel)?;
    Ok(ScanResult {
        entries,
        failed_lines,
        vault_duplicates,
    })
}

/// 判断超长行是否为合法的 otpauth / otpauth-migration 长链接（大小写不敏感）。
fn is_long_otpauth_line(line: &str) -> bool {
    let lower = line.trim().to_lowercase();
    lower.starts_with("otpauth://") || lower.starts_with("otpauth-migration://")
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use keyden_core::models::Token;
    use std::sync::atomic::AtomicBool;

    const QOTPAUTH: &str =
        "otpauth://totp/GitHub:user%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=GitHub";

    /// 构造 MigrationPayload 中的一个 OtpParameters（secret/name/type）。
    fn otp_parameters(secret: &[u8], name: &str, otp_type: u64) -> Vec<u8> {
        let mut otp = Vec::new();
        otp.push(0x0a);
        otp.push(secret.len() as u8);
        otp.extend_from_slice(secret);
        otp.push(0x12);
        otp.push(name.len() as u8);
        otp.extend_from_slice(name.as_bytes());
        otp.push(0x30);
        otp.push(otp_type as u8);
        otp
    }

    fn migration_url(items: &[Vec<u8>]) -> String {
        let mut payload = Vec::new();
        for item in items {
            assert!(item.len() < 128);
            payload.push(0x0a);
            payload.push(item.len() as u8);
            payload.extend_from_slice(item);
        }
        format!(
            "otpauth-migration://offline?data={}",
            STANDARD.encode(&payload)
        )
    }

    #[test]
    fn invalid_and_overlong_lines_keep_original_numbers() {
        let long_line = "A".repeat(MAX_LINE_BYTES + 1);
        let text = format!(
            "JBSWY3DP\n\nhttps://example.com\n{}\notpauth://invalid-no-secret\nMFRGGZDF\n",
            long_line
        );
        let cancel = AtomicBool::new(false);
        let result = scan(Source::Text(text), &Vault::new(), &cancel).expect("扫描应成功");

        assert_eq!(result.entries.len(), 2);
        assert!(result.entries[0].token.secret == "JBSWY3DP");
        assert!(result.entries[1].token.secret == "MFRGGZDF");
        assert_eq!(result.failed_lines, vec![3, 4, 5]);
        assert_eq!(result.vault_duplicates, vec![false, false]);
    }

    #[test]
    fn invalid_parameters_keep_source_numbers_and_do_not_reserve_keys() {
        let text = concat!(
            "otpauth://totp/Bad?secret=JBSWY3DP&period=0\r\n\n",
            "otpauth://totp/Bad?secret=JBSWY3DP&digits=10\n",
            "otpauth://totp/Bad?secret=!\n",
            "JBSWY3DP\nJBSWY3DP\n",
        );
        let result = parse_text_result(text, &Vault::new(), &AtomicBool::new(false)).unwrap();
        assert_eq!(result.failed_lines, [1, 3, 4]);
        assert_eq!(result.entries.len(), 2);
        assert_eq!(result.entries[0].duplicate_of, None);
        assert_eq!(result.entries[1].duplicate_of, Some(0));
    }

    #[test]
    fn expanded_migration_respects_single_write_limit() {
        let two = migration_url(&[
            otp_parameters(b"one", "Issuer:one", 2),
            otp_parameters(b"two", "Issuer:two", 2),
        ]);
        let text = format!("{two}\n").repeat(MAX_BATCH_TOKENS / 2 + 1);
        assert_eq!(
            parse_text_result(&text, &Vault::new(), &AtomicBool::new(false))
                .err()
                .as_deref(),
            Some("too_many_accounts")
        );
    }

    #[test]
    fn mixed_migration_counts_accounts_and_bad_input_lines_separately() {
        let params: Vec<_> = (0_u64..12)
            .map(|index| {
                let key = if index == 11 { 3 } else { index };
                otp_parameters(&key.to_le_bytes(), &format!("Issuer:account{index}"), 2)
            })
            .collect();
        let mut vault = Vault::new();
        let existing = keyden_core::base32::encode(&5_u64.to_le_bytes());
        vault
            .add_token(Token::new("Issuer", "existing", "", &existing))
            .unwrap();
        let text = format!("{}\n\ninvalid!!!\n", migration_url(&params));
        let result = parse_text_result(&text, &vault, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.entries.len(), 12);
        assert_eq!(result.failed_lines, [3]);
        assert_eq!(result.entries[11].duplicate_of, Some(3));
        assert!(result.vault_duplicates[5]);
        let available = result
            .entries
            .iter()
            .zip(&result.vault_duplicates)
            .filter(|(entry, known)| entry.duplicate_of.is_none() && !**known)
            .count();
        assert_eq!(available, 10);
    }

    #[test]
    fn duplicates_recompute_to_first_input_index_and_record_vault_duplicates() {
        let mut vault = Vault::new();
        vault
            .add_token(Token::new("Vault", "v", "", "JBSWY3DP"))
            .expect("加入测试令牌失败");

        let text = "JBSWY3DP\nMFRGGZDF\njbsw y3dp\notpauth://totp/A:a?secret=MFRGGZDF\n";
        let cancel = AtomicBool::new(false);
        let result = scan(Source::Text(text.to_string()), &vault, &cancel).expect("扫描应成功");

        assert_eq!(result.entries.len(), 4);
        // 库内重复不影响输入内首次索引；重复项指向全部展开条目中的第一条。
        assert_eq!(result.entries[0].duplicate_of, None);
        assert_eq!(result.entries[1].duplicate_of, None);
        assert_eq!(result.entries[2].duplicate_of, Some(0));
        assert_eq!(result.entries[3].duplicate_of, Some(1));
        assert_eq!(result.vault_duplicates, vec![true, false, true, false]);
    }

    #[test]
    fn hotp_entries_are_skipped_and_only_hotp_line_fails() {
        let totp = otp_parameters(b"hello", "GitHub:user@x.com", 2);
        let hotp = otp_parameters(b"world", "Bad:hotp", 1);
        let mixed = migration_url(&[totp, hotp]);
        let only_hotp = migration_url(&[otp_parameters(b"world", "Bad:hotp", 1)]);
        let text = format!("{}\n{}\nJBSWY3DP\n", mixed, only_hotp);

        let cancel = AtomicBool::new(false);
        let result = scan(Source::Text(text), &Vault::new(), &cancel).expect("扫描应成功");

        assert_eq!(result.entries.len(), 2);
        assert_eq!(result.entries[0].source, "migration");
        assert_eq!(result.entries[0].token.issuer, "GitHub");
        assert_eq!(result.entries[0].token.account, "user@x.com");
        assert!(result.entries[0].token.secret == "NBSWY3DP");
        // 仅含 HOTP 的迁移行没有任何可展开条目，按坏行保留原始行号 2。
        assert_eq!(result.failed_lines, vec![2]);
        assert!(result.entries[1].token.secret == "JBSWY3DP");
    }

    #[test]
    fn cancelled_scan_returns_cancelled() {
        let cancel = AtomicBool::new(true);
        let err = scan(
            Source::Text("JBSWY3DP\n".to_string()),
            &Vault::new(),
            &cancel,
        )
        .err()
        .expect("取消后应失败");
        assert_eq!(err, "cancelled");
    }

    #[test]
    fn cancelled_before_image_decode_returns_cancelled() {
        let cancel = AtomicBool::new(true);
        let err = decode_qr_from_image_bytes(b"any-bytes", &cancel)
            .err()
            .expect("取消后应失败");
        assert_eq!(err, "cancelled");
    }

    #[test]
    fn text_over_limit_returns_text_too_large() {
        let cancel = AtomicBool::new(false);
        let text = "A".repeat(MAX_TEXT_BYTES + 1);
        let err = scan(Source::Text(text), &Vault::new(), &cancel)
            .err()
            .expect("超限应失败");
        assert_eq!(err, "text_too_large");
    }

    #[test]
    fn corrupt_image_and_missing_file_return_fixed_codes() {
        let cancel = AtomicBool::new(false);
        let mut corrupt = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        corrupt.extend_from_slice(b"broken-payload");
        assert_eq!(
            decode_qr_from_image_bytes(&corrupt, &cancel)
                .err()
                .expect("损坏图片应失败"),
            "image_decode_failed"
        );

        let err = decode_qr_from_image_bytes(b"not an image", &cancel)
            .err()
            .expect("未知格式应失败");
        assert_eq!(err, "image_format_unsupported");

        let missing = PathBuf::from("keyden-scan-test-nonexistent-qr.png");
        let err = scan(Source::Image(missing), &Vault::new(), &cancel)
            .err()
            .expect("缺文件应失败");
        assert_eq!(err, "file_read_failed");
    }

    #[test]
    fn decodes_all_five_image_formats() {
        let cancel = AtomicBool::new(false);
        let png = qr::encode_qr_png(QOTPAUTH, 512).expect("生成合成二维码失败");
        let base = image::load_from_memory(&png).expect("加载合成二维码失败");

        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::Bmp,
            ImageFormat::WebP,
            ImageFormat::Gif,
        ] {
            let mut cursor = Cursor::new(Vec::new());
            base.write_to(&mut cursor, format)
                .unwrap_or_else(|e| panic!("{:?} 编码失败: {}", format, e));
            let bytes = cursor.into_inner();

            let decoded = decode_qr_from_image_bytes(&bytes, &cancel)
                .unwrap_or_else(|e| panic!("{:?} 解码失败: {}", format, e));
            assert!(decoded == QOTPAUTH, "{:?} 二维码内容不一致", format);

            let result = parse_text_result(&decoded, &Vault::new(), &cancel)
                .unwrap_or_else(|e| panic!("{:?} 解析失败: {}", format, e));
            assert_eq!(result.entries.len(), 1);
            assert!(result.entries[0].token.secret == "JBSWY3DPEHPK3PXP");
            assert_eq!(result.entries[0].source, "otpauth");
            assert!(result.failed_lines.is_empty());
            assert_eq!(result.vault_duplicates, vec![false]);
        }
    }

    #[test]
    fn too_many_non_empty_lines_returns_too_many_lines() {
        let mut lines: Vec<String> = Vec::new();
        // 4097 个非空行，穿插空行验证空行不计入上限。
        for idx in 0..=MAX_NON_EMPTY_LINES {
            if idx % 512 == 0 {
                lines.push(String::new());
            }
            lines.push("JBSWY3DP".to_string());
        }
        lines.push(String::new());
        let text = lines.join("\n");
        assert!(text.len() < MAX_TEXT_BYTES);

        let cancel = AtomicBool::new(false);
        let err = scan(Source::Text(text), &Vault::new(), &cancel)
            .err()
            .expect("超过行数上限应失败");
        assert_eq!(err, "too_many_lines");
    }

    #[test]
    fn max_non_empty_lines_with_blank_lines_passes() {
        let mut lines: Vec<String> = Vec::new();
        for idx in 0..MAX_NON_EMPTY_LINES {
            if idx % 256 == 0 {
                lines.push(String::new());
            }
            lines.push("JBSWY3DP".to_string());
        }
        lines.push(String::new());
        let text = lines.join("\n");

        let cancel = AtomicBool::new(false);
        let result = scan(Source::Text(text), &Vault::new(), &cancel).expect("4096 行应通过");
        assert_eq!(result.entries.len(), MAX_NON_EMPTY_LINES);
        assert!(result.failed_lines.is_empty());
        assert!(result.vault_duplicates.iter().all(|dup| !*dup));
        assert_eq!(result.entries[0].duplicate_of, None);
        assert_eq!(
            result.entries[MAX_NON_EMPTY_LINES - 1].duplicate_of,
            Some(0)
        );
    }

    #[test]
    fn long_otpauth_and_migration_lines_over_4096_bytes_are_valid() {
        let padding = "a".repeat(MAX_LINE_BYTES);
        let long_otpauth = format!(
            "otpauth://totp/Long:user?secret=JBSWY3DP&issuer=Long&pad={}",
            padding
        );
        assert!(long_otpauth.len() > MAX_LINE_BYTES);

        let migration_items: Vec<Vec<u8>> = (0..120)
            .map(|idx| otp_parameters(b"hello", &format!("Issuer:user{:03}@example.com", idx), 2))
            .collect();
        let long_migration = migration_url(&migration_items);
        assert!(long_migration.len() > MAX_LINE_BYTES);

        let text = format!("{}\n{}\n", long_otpauth, long_migration);
        assert!(text.len() < MAX_TEXT_BYTES);

        let cancel = AtomicBool::new(false);
        let result = scan(Source::Text(text), &Vault::new(), &cancel).expect("长合法行应通过");
        assert_eq!(result.entries.len(), 121);
        assert!(result.failed_lines.is_empty());
        assert_eq!(result.entries[0].source, "otpauth");
        assert!(result.entries[0].token.secret == "JBSWY3DP");
        assert_eq!(result.entries[1].source, "migration");
        assert!(result.entries[1].token.secret == "NBSWY3DP");
        assert_eq!(result.entries[1].duplicate_of, None);
        assert_eq!(result.entries[2].duplicate_of, Some(1));
        assert!(result
            .entries
            .iter()
            .all(|entry| entry.duplicate_of.is_none() || entry.duplicate_of == Some(1)));
    }
}
