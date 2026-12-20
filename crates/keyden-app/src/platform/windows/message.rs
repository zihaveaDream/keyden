//! Windows 原生固定错误提示框：仅在此模块内调用 Win32 对话框 API。

use windows::core::PCWSTR;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
    MESSAGEBOX_STYLE,
};

/// 以错误图标显示固定中文提示。
pub(crate) fn error_style() -> MESSAGEBOX_STYLE {
    MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST
}

/// 以警告图标显示固定中文提示。
pub(crate) fn warning_style() -> MESSAGEBOX_STYLE {
    MB_OK | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST
}

/// 转为带空终止符的 UTF-16 缓冲区。
fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 使用 Win32 MessageBoxW 显示调用方给出的固定中文文本。
pub(crate) fn show_message_box(text: &str, style: MESSAGEBOX_STYLE) {
    let text_wide = wide_null(text);
    let caption_wide = wide_null("keyden");
    // SAFETY: 两个缓冲区均以 0 结尾且在调用期间存活；hwnd 为 None，仅显示固定文本。
    let _ = unsafe {
        MessageBoxW(
            None,
            PCWSTR(text_wide.as_ptr()),
            PCWSTR(caption_wide.as_ptr()),
            style,
        )
    };
}
