//! 系统设置适配：语言、深色外观、名称排序与默认浏览器打开。
//!
//! 仅使用 windows 0.62.2、gpui 0.3.0 与标准库；测试构建不打开浏览器。

use std::cmp::Ordering;

use gpui::WindowAppearance;
use keyden_core::settings::{Language, ThemeMode};
use windows::core::PCWSTR;
use windows::Win32::Globalization::{
    CompareStringEx, GetUserDefaultLocaleName, COMPARESTRING_RESULT, CSTR_EQUAL, CSTR_GREATER_THAN,
    CSTR_LESS_THAN, NORM_IGNORECASE,
};
#[cfg(not(any(test, feature = "migration-fixture")))]
use windows::Win32::UI::Shell::ShellExecuteW;
#[cfg(not(any(test, feature = "migration-fixture")))]
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// `GetUserDefaultLocaleName` 所需的缓冲区上限（含终止 0）。
const LOCALE_NAME_MAX_LENGTH: usize = 85;
/// Windows SDK 将 `LOCALE_NAME_USER_DEFAULT` 定义为 NULL；绑定未导出该常量。
const LOCALE_NAME_USER_DEFAULT: PCWSTR = PCWSTR::null();
/// 排序 API 不可用时的固定错误短码，不携带输入文本。
const ERR_COMPARE_FAILED: &str = "compare_failed";
/// 非白名单地址的固定错误短码。
const ERR_URL_NOT_ALLOWED: &str = "url_not_allowed";
/// 隔离构建下打开浏览器的固定错误短码。
#[cfg(any(test, feature = "migration-fixture"))]
const ERR_OFFLINE: &str = "offline";
/// ShellExecuteW 失败时的固定错误短码。
#[cfg(not(any(test, feature = "migration-fixture")))]
const ERR_OPEN_FAILED: &str = "open_failed";

/// 长时间收回托盘时将暂时用不到的工作集页交还 Windows。
/// 使用一次性修整请求，不设置常驻上限，不更改系统或其他进程。
pub(crate) fn trim_idle_pages() -> windows::core::Result<()> {
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    // SAFETY: 伪句柄只指向本进程，两个 -1 请求系统回收可换出的页。
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) }
}

/// 按语言设置判断界面是否使用中文；显式设置优先，跟随系统时读取实际语言标签。
pub fn chinese(language: Language) -> bool {
    match language {
        Language::ZhCn => true,
        Language::En => false,
        Language::System => system_chinese(),
    }
}

/// 查询系统默认语言标签；API 失败时按非中文处理。
fn system_chinese() -> bool {
    let mut buffer = [0u16; LOCALE_NAME_MAX_LENGTH];
    // SAFETY: buffer 在调用期间独占且可写，长度与 API 约定一致；
    // 返回值包含终止 0，仅在正数且不超过缓冲区上限时截取有效部分。
    let len = unsafe { GetUserDefaultLocaleName(&mut buffer) };
    if len <= 0 {
        return false;
    }
    let units = (len as usize).saturating_sub(1).min(buffer.len());
    let tag = String::from_utf16_lossy(&buffer[..units]);
    is_chinese_tag(&tag)
}

/// 语言标签是否以 `zh` 前缀开头（忽略 ASCII 大小写）。
fn is_chinese_tag(tag: &str) -> bool {
    tag.get(..2)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("zh"))
}

/// 按主题设置决定是否使用深色；跟随系统时仅 Dark 与 VibrantDark 视为深色。
pub fn dark(theme: ThemeMode, appearance: WindowAppearance) -> bool {
    match theme {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::System => matches!(
            appearance,
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    }
}

/// 忽略大小写比较名称；空字符串正常处理，系统排序不可用时固定错误并降级。
pub fn compare(left: &str, right: &str) -> Ordering {
    if left.is_empty() || right.is_empty() {
        return match (left.is_empty(), right.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => unreachable!(),
        };
    }
    match compare_system(left, right) {
        Ok(ordering) => ordering,
        Err(code) => {
            eprintln!("keyden: {code}");
            compare_fallback(left, right)
        }
    }
}

/// 忽略大小写比较已编码的 UTF-16 名称；语义与 `compare` 一致，
/// 供快照级排序索引复用切片，避免每次比较重复编码分配。
pub(crate) fn compare_wide(left: &[u16], right: &[u16]) -> Ordering {
    if left.is_empty() || right.is_empty() {
        return match (left.is_empty(), right.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => unreachable!(),
        };
    }
    match compare_system_wide(left, right) {
        Ok(ordering) => ordering,
        Err(code) => {
            eprintln!("keyden: {code}");
            compare_fallback(
                &String::from_utf16_lossy(left),
                &String::from_utf16_lossy(right),
            )
        }
    }
}

/// 调用 CompareStringEx 做忽略大小写比较，按 UTF-16 显式长度传参。
fn compare_system(left: &str, right: &str) -> Result<Ordering, &'static str> {
    let left_wide: Vec<u16> = left.encode_utf16().collect();
    let right_wide: Vec<u16> = right.encode_utf16().collect();
    compare_system_wide(&left_wide, &right_wide)
}

/// 直接以已编码 UTF-16 切片调用 CompareStringEx，不产生额外分配。
fn compare_system_wide(left: &[u16], right: &[u16]) -> Result<Ordering, &'static str> {
    // SAFETY: 两个缓冲区的长度由切片显式传入且在调用期间存活；
    // 区域设置为 NULL（用户默认），不写入任何输入或输出缓冲区。
    let result = unsafe {
        CompareStringEx(
            LOCALE_NAME_USER_DEFAULT,
            NORM_IGNORECASE,
            left,
            right,
            None,
            None,
            None,
        )
    };
    ordering_from_result(result)
}

/// 将 CompareStringEx 返回值映射为排序结果；0 或其他值视为系统错误。
fn ordering_from_result(result: COMPARESTRING_RESULT) -> Result<Ordering, &'static str> {
    if result == CSTR_LESS_THAN {
        Ok(Ordering::Less)
    } else if result == CSTR_EQUAL {
        Ok(Ordering::Equal)
    } else if result == CSTR_GREATER_THAN {
        Ok(Ordering::Greater)
    } else {
        Err(ERR_COMPARE_FAILED)
    }
}

/// 系统排序不可用时的稳定降级：Unicode 小写后按码点比较。
fn compare_fallback(left: &str, right: &str) -> Ordering {
    left.to_lowercase().cmp(&right.to_lowercase())
}

/// 用系统默认浏览器打开白名单内的项目地址。
///
/// 测试与 `migration-fixture` 构建在通过白名单校验后固定返回 `offline`。
#[cfg(any(test, feature = "migration-fixture"))]
pub fn open_project(url: &str) -> Result<(), String> {
    if !crate::services::update::allowed(url) {
        return Err(ERR_URL_NOT_ALLOWED.to_owned());
    }
    Err(ERR_OFFLINE.to_owned())
}

/// 用系统默认浏览器打开白名单内的项目地址。
#[cfg(not(any(test, feature = "migration-fixture")))]
pub fn open_project(url: &str) -> Result<(), String> {
    if !crate::services::update::allowed(url) {
        return Err(ERR_URL_NOT_ALLOWED.to_owned());
    }
    open_in_browser(url)
}

/// 通过 ShellExecuteW 的 open 动词打开地址，不拼接命令行。
#[cfg(not(any(test, feature = "migration-fixture")))]
fn open_in_browser(url: &str) -> Result<(), String> {
    let operation = wide_null("open");
    let target = wide_null(url);
    // SAFETY: operation 与 target 均为以 0 结尾的 UTF-16 缓冲区，在调用期间存活；
    // 参数与工作目录传入 NULL，仅打开精确白名单 URL；返回值按 ShellExecuteW 约定判定。
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(ERR_OPEN_FAILED.to_owned())
    }
}

/// 转为带空终止符的 UTF-16 缓冲区。
#[cfg(not(any(test, feature = "migration-fixture")))]
fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::update::HOME;

    fn release_url(tag: &str) -> String {
        format!("{HOME}/releases/tag/{tag}")
    }

    #[test]
    fn explicit_language_overrides_system_locale() {
        assert!(chinese(Language::ZhCn));
        assert!(!chinese(Language::En));
    }

    #[test]
    fn chinese_locale_prefix_detection() {
        assert!(is_chinese_tag("zh"));
        assert!(is_chinese_tag("zh-CN"));
        assert!(is_chinese_tag("zh-Hans-CN"));
        assert!(is_chinese_tag("ZH-TW"));
        assert!(!is_chinese_tag(""));
        assert!(!is_chinese_tag("en-US"));
        assert!(!is_chinese_tag("zxx"));
        assert!(!is_chinese_tag("中"));
    }

    #[test]
    fn theme_mode_and_appearance_matrix() {
        use gpui::WindowAppearance::{Dark, Light, VibrantDark, VibrantLight};

        for appearance in [Light, VibrantLight, Dark, VibrantDark] {
            assert!(!dark(ThemeMode::Light, appearance));
            assert!(dark(ThemeMode::Dark, appearance));
            let expected = matches!(appearance, Dark | VibrantDark);
            assert_eq!(dark(ThemeMode::System, appearance), expected);
        }
    }

    #[test]
    fn compare_wide_matches_compare_for_same_inputs() {
        let samples = [
            "",
            "a",
            "B",
            "keyden",
            "KEYDEN",
            "密码",
            "账号",
            "Äpfel",
            "äpfel",
            "  spaced  ",
            "混合 Mixed 123",
        ];
        let wide: Vec<Vec<u16>> = samples
            .iter()
            .map(|text| text.encode_utf16().collect())
            .collect();
        for (left_index, left) in samples.iter().enumerate() {
            for (right_index, right) in samples.iter().enumerate() {
                assert_eq!(
                    compare_wide(&wide[left_index], &wide[right_index]),
                    compare(left, right),
                    "left={left:?} right={right:?}"
                );
            }
        }
    }

    #[test]
    fn compare_is_case_insensitive_and_handles_empty() {
        assert_eq!(compare("", ""), Ordering::Equal);
        assert_eq!(compare("", "a"), Ordering::Less);
        assert_eq!(compare("a", ""), Ordering::Greater);
        assert_eq!(compare("keyden", "KEYDEN"), Ordering::Equal);
        assert_eq!(compare("a", "B"), Ordering::Less);
        assert_eq!(compare("B", "a"), Ordering::Greater);
        assert_eq!(compare("密码", "密码"), Ordering::Equal);
        assert_ne!(compare("密码", "账号"), Ordering::Equal);
    }

    #[test]
    fn fallback_compare_and_fixed_error_are_stable() {
        assert_eq!(compare_fallback("", ""), Ordering::Equal);
        assert_eq!(compare_fallback("", "a"), Ordering::Less);
        assert_eq!(compare_fallback("A", "a"), Ordering::Equal);
        assert_eq!(compare_fallback("a", "B"), Ordering::Less);
        assert_eq!(compare_fallback("Ä", "ä"), Ordering::Equal);
        assert_eq!(
            ordering_from_result(COMPARESTRING_RESULT(0)),
            Err(ERR_COMPARE_FAILED)
        );
        assert_eq!(ordering_from_result(CSTR_LESS_THAN), Ok(Ordering::Less));
        assert_eq!(ordering_from_result(CSTR_EQUAL), Ok(Ordering::Equal));
        assert_eq!(
            ordering_from_result(CSTR_GREATER_THAN),
            Ok(Ordering::Greater)
        );
    }

    #[test]
    fn open_project_rejects_non_whitelisted_urls() {
        let rejected = [
            String::new(),
            "https://example.com/".to_owned(),
            format!("{HOME}/"),
            format!("{HOME}?tab=readme"),
            format!("{HOME}#readme"),
            format!("{}?x=1", release_url("v1.2.3")),
            format!("{}#notes", release_url("v1.2.3")),
            format!("{} ", release_url("v1.2.3")),
            HOME.replace("https://", "http://"),
            HOME.replace("github.com", "evil.example"),
        ];
        for url in rejected {
            assert_eq!(
                open_project(&url),
                Err(ERR_URL_NOT_ALLOWED.to_owned()),
                "非白名单地址必须拒绝"
            );
        }
    }

    #[test]
    fn open_project_is_offline_for_allowed_urls_in_test_build() {
        for url in [HOME.to_owned(), release_url("v1.2.3"), release_url("1.2.3")] {
            assert_eq!(open_project(&url), Err(ERR_OFFLINE.to_owned()));
        }
    }
}
