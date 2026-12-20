//! 数据导入导出服务：JSON/TXT 原子导出与有界导入解析。
//!
//! 所有失败仅返回固定英文错误码，不携带路径、输入或密钥内容。

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use keyden_core::base32;
use keyden_core::import_export;
use keyden_core::models::{Token, Vault};

/// 导出格式。
#[derive(Clone, Copy)]
pub enum Format {
    Json,
    Txt,
}

/// 导入解析结果：仅含待添加项与统计。
pub struct Import {
    pub tokens: Vec<Token>,
    pub failed_lines: Vec<usize>,
    pub duplicates: usize,
}

/// 导入文件大小上限：16 MiB。
const MAX_IMPORT_BYTES: u64 = 16 * 1024 * 1024;
/// 待添加令牌数量上限。
const MAX_IMPORT_TOKENS: usize = 4096;
/// 同级临时文件独占创建的最大重试次数。
const MAX_TEMP_ATTEMPTS: u32 = 32;

const ERR_INVALID_PATH: &str = "invalid_path";
const ERR_EXPORT_FAILED: &str = "export_failed";
const ERR_TEMP_CREATE_FAILED: &str = "temp_create_failed";
const ERR_WRITE_FAILED: &str = "write_failed";
const ERR_SYNC_FAILED: &str = "sync_failed";
const ERR_RENAME_FAILED: &str = "rename_failed";
const ERR_TEMP_CLEANUP_FAILED: &str = "temp_cleanup_failed";
const ERR_FILE_READ_FAILED: &str = "file_read_failed";
const ERR_FILE_TOO_LARGE: &str = "file_too_large";
const ERR_INVALID_UTF8: &str = "invalid_utf8";
const ERR_INVALID_JSON: &str = "invalid_json";
const ERR_UNSUPPORTED_FORMAT: &str = "unsupported_format";
const ERR_NO_VALID_LINES: &str = "no_valid_lines";
const ERR_TOO_MANY_TOKENS: &str = "too_many_tokens";

/// 将保管库导出到指定路径：同级临时文件写入、同步、关闭后原子重命名。
/// 覆盖已有普通文件由调用方完成对话框确认后触发。
pub fn export(path: &Path, vault: &Vault, format: Format) -> Result<(), String> {
    let content = match format {
        Format::Json => {
            import_export::export_json(vault).map_err(|_| ERR_EXPORT_FAILED.to_owned())?
        }
        Format::Txt => import_export::export_txt(vault),
    };
    let dir = validate_export_target(path)?;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    for _ in 0..MAX_TEMP_ATTEMPTS {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!(".keyden-export-{pid}-{seq}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => return write_and_publish(file, &temp, path, content.as_bytes()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(ERR_TEMP_CREATE_FAILED.to_owned()),
        }
    }
    Err(ERR_TEMP_CREATE_FAILED.to_owned())
}

/// 校验目标不是符号链接或目录，且其父目录是真实目录；返回同级目录路径。
fn validate_export_target(path: &Path) -> Result<PathBuf, String> {
    if path.file_name().is_none() {
        return Err(ERR_INVALID_PATH.to_owned());
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(ERR_INVALID_PATH.to_owned());
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(ERR_INVALID_PATH.to_owned()),
    }

    let parent = path.parent().ok_or_else(|| ERR_INVALID_PATH.to_owned())?;
    let dir = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let metadata = fs::symlink_metadata(dir).map_err(|_| ERR_INVALID_PATH.to_owned())?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(ERR_INVALID_PATH.to_owned());
    }
    Ok(dir.to_path_buf())
}

/// 写入并同步临时文件，关闭后再次校验目标并原子重命名；失败只回收本次临时文件。
fn write_and_publish(
    mut file: File,
    temp: &Path,
    target: &Path,
    bytes: &[u8],
) -> Result<(), String> {
    if file.write_all(bytes).is_err() {
        drop(file);
        return Err(cleanup_temp(temp, ERR_WRITE_FAILED));
    }
    if file.sync_all().is_err() {
        drop(file);
        return Err(cleanup_temp(temp, ERR_SYNC_FAILED));
    }
    drop(file);

    if validate_export_target(target).is_err() {
        return Err(cleanup_temp(temp, ERR_INVALID_PATH));
    }
    if fs::rename(temp, target).is_err() {
        return Err(cleanup_temp(temp, ERR_RENAME_FAILED));
    }
    Ok(())
}

/// 仅删除本次创建的临时文件；清理失败时返回固定清理错误码。
fn cleanup_temp(temp: &Path, original: &str) -> String {
    match fs::remove_file(temp) {
        Ok(()) => original.to_owned(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => original.to_owned(),
        Err(_) => ERR_TEMP_CLEANUP_FAILED.to_owned(),
    }
}

/// 读取导入文件并按格式解析；仅返回待添加令牌、坏行号与重复数量。
pub fn read_import(path: &Path, existing: &Vault) -> Result<Import, String> {
    let bytes = read_limited(path)?;
    let bytes = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &bytes[3..]
    } else {
        &bytes[..]
    };
    let content = std::str::from_utf8(bytes).map_err(|_| ERR_INVALID_UTF8.to_owned())?;
    let trimmed = content.trim();

    // 完整库与宽松数组均先以空库取得全量，再统一去重与限数。
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        let all = import_export::import_data(trimmed, &Vault::new())
            .map_err(|_| ERR_INVALID_JSON.to_owned())?;
        let (tokens, duplicates) = deduplicate(all, existing)?;
        return Ok(Import {
            tokens,
            failed_lines: Vec::new(),
            duplicates,
        });
    }

    // TXT 使用未裁剪原文解析，保留原始 1 起始坏行号。
    if content.contains("otpauth://") {
        let (entries, failed_lines) = import_export::parse_paste_text(content, &Vault::new());
        if entries.is_empty() {
            return Err(ERR_NO_VALID_LINES.to_owned());
        }
        let all = entries.into_iter().map(|entry| entry.token).collect();
        let (tokens, duplicates) = deduplicate(all, existing)?;
        return Ok(Import {
            tokens,
            failed_lines,
            duplicates,
        });
    }

    Err(ERR_UNSUPPORTED_FORMAT.to_owned())
}

/// 有界读取导入文件；拒绝符号链接、目录与超过 16 MiB 的文件。
fn read_limited(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => return Err(ERR_FILE_READ_FAILED.to_owned()),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(ERR_INVALID_PATH.to_owned());
    }
    if metadata.len() > MAX_IMPORT_BYTES {
        return Err(ERR_FILE_TOO_LARGE.to_owned());
    }

    let file = File::open(path).map_err(|_| ERR_FILE_READ_FAILED.to_owned())?;
    let metadata = file
        .metadata()
        .map_err(|_| ERR_FILE_READ_FAILED.to_owned())?;
    if !metadata.is_file() {
        return Err(ERR_INVALID_PATH.to_owned());
    }
    if metadata.len() > MAX_IMPORT_BYTES {
        return Err(ERR_FILE_TOO_LARGE.to_owned());
    }

    let mut bytes = Vec::new();
    file.take(MAX_IMPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ERR_FILE_READ_FAILED.to_owned())?;
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err(ERR_FILE_TOO_LARGE.to_owned());
    }
    Ok(bytes)
}

/// 按规范化密钥对库内及同批首次出现去重，保持首次出现顺序并限制输出数量。
fn deduplicate(all: Vec<Token>, existing: &Vault) -> Result<(Vec<Token>, usize), String> {
    let known = existing.secret_index();
    let mut seen: HashSet<String> = HashSet::new();
    let mut tokens: Vec<Token> = Vec::new();
    let mut duplicates = 0usize;

    for token in all {
        let normalized = base32::normalize(&token.secret);
        if known.contains(normalized.as_str()) || !seen.insert(normalized) {
            duplicates += 1;
            continue;
        }
        tokens.push(token);
        if tokens.len() > MAX_IMPORT_TOKENS {
            return Err(ERR_TOO_MANY_TOKENS.to_owned());
        }
    }
    Ok((tokens, duplicates))
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyden_core::base32;
    use keyden_core::models::TOTPAlgorithm;
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// 仅位于系统临时目录下的唯一测试目录，不做递归清理。
    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let random = RandomState::new().build_hasher().finish();
            let path = std::env::temp_dir().join(format!(
                "keyden-data-{tag}-{}-{nanos}-{sequence}-{random:x}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("创建测试目录失败");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn join(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    /// 由合成标签生成 Base32 密钥，不使用硬编码或真实密钥。
    fn synth_secret(label: &str) -> String {
        base32::encode(label.as_bytes())
    }

    fn token(id: &str, issuer: &str, account: &str, secret: &str) -> Token {
        let mut value =
            Token::with_options(issuer, account, "", secret, 6, 30, TOTPAlgorithm::Sha1);
        value.id = id.to_owned();
        value
    }

    fn otpauth_line(issuer: &str, account: &str, secret: &str) -> String {
        token("unused", issuer, account, secret).otpauth_url()
    }

    fn read_err(path: &Path, existing: &Vault) -> String {
        match read_import(path, existing) {
            Ok(_) => panic!("预期导入失败"),
            Err(code) => code,
        }
    }

    #[test]
    fn five_to_seven_adds_two_through_json_roundtrip() {
        let dir = TestDir::new("five-to-seven");
        let mut existing = Vault::new();
        for index in 0..5usize {
            let secret = synth_secret(&format!("existing-seed-{index}"));
            existing
                .add_token(token(
                    &format!("existing-{index}"),
                    &format!("Issuer{index}"),
                    &format!("user{index}@example.test"),
                    &secret,
                ))
                .expect("加入已有合成令牌失败");
        }

        let mut source = existing.clone();
        let new_one = synth_secret("new-seed-one");
        let new_two = synth_secret("new-seed-two");
        source
            .add_token(token("new-1", "NewIssuer", "new1@example.test", &new_one))
            .expect("加入新增合成令牌失败");
        source
            .add_token(token("new-2", "NewIssuer", "new2@example.test", &new_two))
            .expect("加入新增合成令牌失败");

        let path = dir.join("backup.json");
        export(&path, &source, Format::Json).expect("导出完整库失败");
        let imported = read_import(&path, &existing).expect("导入完整库失败");

        assert_eq!(imported.tokens.len(), 2);
        assert_eq!(imported.duplicates, 5);
        assert!(imported.failed_lines.is_empty());

        let mut merged = existing.clone();
        for item in imported.tokens {
            merged.add_token(item).expect("追加待添加令牌失败");
        }
        assert_eq!(merged.tokens.len(), 7);
        assert!(
            merged.tokens[..5] == existing.tokens[..],
            "原有令牌应保持不变"
        );
        assert!(
            merged.tokens[5].secret == new_one && merged.tokens[6].secret == new_two,
            "新增令牌应保持导出顺序"
        );
    }

    #[test]
    fn json_full_vault_preserves_order_and_fields() {
        let dir = TestDir::new("json-full");
        let mut source = Vault::new();
        source.vault_version = 7;
        source.schema_version = Vault::CURRENT_SCHEMA_VERSION;
        source.updated_at = 123.5;

        let secret_one = synth_secret("full-fields-one");
        let mut first = Token::with_options(
            "FullIssuer",
            "first@example.test",
            "First Label",
            &secret_one,
            8,
            45,
            TOTPAlgorithm::Sha256,
        );
        first.id = "synthetic-id-one".to_owned();
        first.sort_order = 3;
        first.is_pinned = true;
        first.updated_at = 456.25;

        let secret_two = synth_secret("full-fields-two");
        let mut second = Token::with_options(
            "SecondIssuer",
            "second@example.test",
            "",
            &secret_two,
            7,
            60,
            TOTPAlgorithm::Sha512,
        );
        second.id = "synthetic-id-two".to_owned();
        second.sort_order = 9;
        second.updated_at = 789.125;

        source.tokens.push(first.clone());
        source.tokens.push(second.clone());

        let json = import_export::export_json(&source).expect("序列化完整库失败");
        let path = dir.join("full.json");
        fs::write(&path, json.as_bytes()).expect("写入完整库测试文件失败");

        let imported = read_import(&path, &Vault::new()).expect("导入完整库失败");
        assert_eq!(imported.tokens.len(), 2);
        assert_eq!(imported.duplicates, 0);
        assert!(imported.failed_lines.is_empty());
        assert!(imported.tokens[0] == first, "完整库首条字段或顺序不一致");
        assert!(imported.tokens[1] == second, "完整库次条字段或顺序不一致");
    }

    #[test]
    fn json_array_imports_with_defaults_and_overrides() {
        let dir = TestDir::new("json-array");
        let secret_one = synth_secret("array-fields-one");
        let secret_two = synth_secret("array-fields-two");
        let content = format!(
            "[
              {{\"secret\":\"{secret_one}\",\"issuer\":\"ArrayOne\",\"account\":\"a1@example.test\",\"label\":\"L1\",\"digits\":8,\"period\":60,\"algorithm\":\"SHA256\",\"isPinned\":true,\"sortOrder\":4}},
              {{\"secret\":\"{secret_two}\",\"issuer\":\"ArrayTwo\",\"account\":\"a2@example.test\"}}
            ]"
        );
        let path = dir.join("array.json");
        fs::write(&path, content.as_bytes()).expect("写入数组测试文件失败");

        let imported = read_import(&path, &Vault::new()).expect("导入数组失败");
        assert_eq!(imported.tokens.len(), 2);
        assert_eq!(imported.duplicates, 0);
        assert!(imported.failed_lines.is_empty());

        let first = &imported.tokens[0];
        assert!(first.secret == secret_one, "数组首条密钥应规范化保留");
        assert!(first.issuer == "ArrayOne");
        assert!(first.account == "a1@example.test");
        assert!(first.label == "L1");
        assert_eq!(first.digits, 8);
        assert_eq!(first.period, 60);
        assert!(first.algorithm == TOTPAlgorithm::Sha256);
        assert!(first.is_pinned);
        assert_eq!(first.sort_order, 4);

        let second = &imported.tokens[1];
        assert!(second.secret == secret_two, "数组次条密钥应规范化保留");
        assert!(second.issuer == "ArrayTwo");
        assert!(second.account == "a2@example.test");
        assert!(second.label.is_empty());
        assert_eq!(second.digits, 6);
        assert_eq!(second.period, 30);
        assert!(second.algorithm == TOTPAlgorithm::Sha1);
        assert!(!second.is_pinned);
    }

    #[test]
    fn txt_preserves_bad_line_numbers_and_counts_duplicates() {
        let dir = TestDir::new("txt-mixed");
        let secret_a = synth_secret("txt-alpha");
        let secret_b = synth_secret("txt-beta");
        let secret_c = synth_secret("txt-gamma");

        let mut existing = Vault::new();
        existing
            .add_token(token(
                "existing-b",
                "Existing",
                "existing@example.test",
                &secret_b,
            ))
            .expect("加入已有令牌失败");

        let lines = [
            String::new(),
            otpauth_line("Alpha", "a@example.test", &secret_a),
            "https://example.test/not-a-token".to_owned(),
            format!(
                "otpauth://totp/DupA:a2@example.test?secret={}",
                secret_a.to_lowercase()
            ),
            otpauth_line("Gamma", "c@example.test", &secret_c),
            otpauth_line("ExistingDup", "b@example.test", &secret_b),
            otpauth_line("GammaDup", "c2@example.test", &secret_c),
            "otpauth://totp/Broken?issuer=Broken".to_owned(),
        ];
        let content = format!("{}\n", lines.join("\n"));
        let path = dir.join("mixed.txt");
        fs::write(&path, content.as_bytes()).expect("写入 TXT 测试文件失败");

        let imported = read_import(&path, &existing).expect("导入 TXT 失败");
        assert_eq!(imported.failed_lines, vec![3, 8]);
        assert_eq!(imported.tokens.len(), 2);
        assert_eq!(imported.duplicates, 3);
        assert!(
            imported.tokens[0].secret == secret_a,
            "应保留同批首次出现项"
        );
        assert!(
            imported.tokens[1].secret == secret_c,
            "应按原顺序输出去重后条目"
        );
        assert!(
            imported.tokens.iter().all(|item| item.secret != secret_b),
            "库内已存在密钥不应进入待添加项"
        );
    }

    #[test]
    fn txt_errors_for_all_bad_lines_and_unsupported_input() {
        let dir = TestDir::new("txt-errors");
        let all_bad = dir.join("all-bad.txt");
        fs::write(
            &all_bad,
            b"otpauth://totp/Broken?issuer=Broken\nhttps://example.test\n",
        )
        .expect("写入全坏行测试文件失败");
        assert_eq!(
            read_err(&all_bad, &Vault::new()),
            ERR_NO_VALID_LINES.to_owned()
        );

        let unsupported = dir.join("unsupported.bin");
        fs::write(&unsupported, b"plain text without recognized format")
            .expect("写入未知格式测试文件失败");
        assert_eq!(
            read_err(&unsupported, &Vault::new()),
            ERR_UNSUPPORTED_FORMAT.to_owned()
        );

        let invalid_json = dir.join("invalid.json");
        fs::write(&invalid_json, b"{ broken").expect("写入损坏 JSON 测试文件失败");
        assert_eq!(
            read_err(&invalid_json, &Vault::new()),
            ERR_INVALID_JSON.to_owned()
        );

        let invalid_utf8 = dir.join("invalid-utf8.txt");
        fs::write(&invalid_utf8, [0xFF, 0xFE, 0xFD]).expect("写入非法 UTF-8 测试文件失败");
        assert_eq!(
            read_err(&invalid_utf8, &Vault::new()),
            ERR_INVALID_UTF8.to_owned()
        );
    }

    #[test]
    fn utf8_bom_is_optional_for_json_and_txt() {
        let dir = TestDir::new("bom");
        let secret_one = synth_secret("bom-json-secret");
        let json = format!(
            "[{{\"secret\":\"{secret_one}\",\"issuer\":\"BomIssuer\",\"account\":\"bom@example.test\"}}]"
        );
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(json.as_bytes());
        let json_path = dir.join("bom.json");
        fs::write(&json_path, &bytes).expect("写入带 BOM JSON 失败");

        let imported = read_import(&json_path, &Vault::new()).expect("带 BOM JSON 应可导入");
        assert_eq!(imported.tokens.len(), 1);
        assert!(imported.tokens[0].secret == secret_one);
        assert!(imported.tokens[0].issuer == "BomIssuer");

        let secret_two = synth_secret("bom-txt-secret");
        let txt = format!(
            "{}\n",
            otpauth_line("BomTxt", "bom@example.test", &secret_two)
        );
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(txt.as_bytes());
        let txt_path = dir.join("bom.txt");
        fs::write(&txt_path, &bytes).expect("写入带 BOM TXT 失败");

        let imported = read_import(&txt_path, &Vault::new()).expect("带 BOM TXT 应可导入");
        assert_eq!(imported.tokens.len(), 1);
        assert!(imported.tokens[0].secret == secret_two);
        assert!(imported.failed_lines.is_empty());
    }

    #[test]
    fn rejects_invalid_paths_and_oversized_files() {
        let dir = TestDir::new("invalid-paths");
        let target_dir = dir.join("target-dir");
        fs::create_dir(&target_dir).expect("创建目录测试目标失败");

        assert_eq!(
            export(&target_dir, &Vault::new(), Format::Json),
            Err(ERR_INVALID_PATH.to_owned())
        );
        assert_eq!(
            export(
                &dir.join("missing").join("out.json"),
                &Vault::new(),
                Format::Txt
            ),
            Err(ERR_INVALID_PATH.to_owned())
        );
        assert_eq!(
            export(Path::new(""), &Vault::new(), Format::Json),
            Err(ERR_INVALID_PATH.to_owned())
        );
        assert_eq!(fs::read_dir(&target_dir).expect("读取目录失败").count(), 0);

        assert_eq!(
            read_err(&target_dir, &Vault::new()),
            ERR_INVALID_PATH.to_owned()
        );
        assert_eq!(
            read_err(&dir.join("missing.json"), &Vault::new()),
            ERR_FILE_READ_FAILED.to_owned()
        );

        let oversized = dir.join("oversized.json");
        let file = File::create(&oversized).expect("创建超限测试文件失败");
        file.set_len(MAX_IMPORT_BYTES + 1)
            .expect("设置超限文件长度失败");
        drop(file);
        assert_eq!(
            read_err(&oversized, &Vault::new()),
            ERR_FILE_TOO_LARGE.to_owned()
        );

        #[cfg(windows)]
        {
            let link_target = dir.join("link-target.json");
            fs::write(&link_target, b"{}").expect("写入符号链接目标失败");
            let link = dir.join("link-output.json");
            if std::os::windows::fs::symlink_file(&link_target, &link).is_ok() {
                assert_eq!(
                    export(&link, &Vault::new(), Format::Json),
                    Err(ERR_INVALID_PATH.to_owned())
                );
                assert_eq!(read_err(&link, &Vault::new()), ERR_INVALID_PATH.to_owned());
                assert!(
                    fs::symlink_metadata(&link)
                        .expect("读取符号链接元数据失败")
                        .file_type()
                        .is_symlink(),
                    "符号链接不应被替换或删除"
                );
                assert!(
                    fs::read(&link_target).expect("读取符号链接目标失败") == b"{}",
                    "符号链接目标不应被修改"
                );
            }
        }
    }

    #[test]
    fn same_directory_atomic_export_overwrites_and_leaves_no_temp() {
        let dir = TestDir::new("atomic-export");
        let mut vault = Vault::new();
        vault
            .add_token(token(
                "export-1",
                "ExportIssuer",
                "one@example.test",
                &synth_secret("export-secret-one"),
            ))
            .expect("加入导出合成令牌失败");
        vault
            .add_token(token(
                "export-2",
                "ExportIssuer",
                "two@example.test",
                &synth_secret("export-secret-two"),
            ))
            .expect("加入导出合成令牌失败");

        let sibling = dir.join("unrelated.txt");
        fs::write(&sibling, b"keep").expect("写入无关文件失败");

        let json_target = dir.join("backup.json");
        fs::write(&json_target, b"old-plaintext-content").expect("预置旧导出文件失败");
        export(&json_target, &vault, Format::Json).expect("覆盖导出 JSON 失败");
        let expected_json = import_export::export_json(&vault).expect("生成期望 JSON 失败");
        let actual_json = fs::read_to_string(&json_target).expect("读取导出 JSON 失败");
        assert!(
            actual_json == expected_json,
            "导出 JSON 应保持核心顺序与字段"
        );
        assert_eq!(fs::read_dir(dir.path()).expect("列目录失败").count(), 2);
        assert!(
            fs::read(&sibling).expect("读取无关文件失败") == b"keep",
            "导出不应触碰同目录其他文件"
        );

        let txt_target = dir.join("backup.txt");
        fs::write(&txt_target, b"old-plaintext-content").expect("预置旧 TXT 导出文件失败");
        export(&txt_target, &vault, Format::Txt).expect("覆盖导出 TXT 失败");
        let expected_txt = import_export::export_txt(&vault);
        let actual_txt = fs::read_to_string(&txt_target).expect("读取导出 TXT 失败");
        assert!(actual_txt == expected_txt, "导出 TXT 应与核心一致");
        assert!(actual_txt.ends_with('\n'), "导出 TXT 应以换行结尾");
        assert_eq!(fs::read_dir(dir.path()).expect("列目录失败").count(), 3);
        assert!(
            fs::read(&sibling).expect("读取无关文件失败") == b"keep",
            "TXT 导出不应触碰同目录其他文件"
        );
    }
}
