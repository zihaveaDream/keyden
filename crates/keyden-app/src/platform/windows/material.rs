//! 原生材质策略：只读查询系统设置，计算毛玻璃、动画与高对比度调色板。
//!
//! 仅读取指定注册表键值与只读系统参数，不写入、不监控、不访问设备。

use std::mem::size_of;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Dwm::DwmIsCompositionEnabled;
use windows::Win32::Graphics::Gdi::{GetSysColor, COLOR_HIGHLIGHT, COLOR_WINDOW, COLOR_WINDOWTEXT};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SystemParametersInfoW, SM_REMOTESESSION, SPI_GETCLIENTAREAANIMATION,
    SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

use crate::ui::theme::{glass_allowed, Theme};

/// 系统材质策略结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Material {
    pub glass: bool,
    pub animate: bool,
    pub high_contrast: Option<Theme>,
}

/// 探测当前系统材质策略。
///
/// 高对比度检测失败返回错误；其余检测失败按保守实底或关闭动画降级。
pub fn detect() -> Result<Material, String> {
    #[cfg(feature = "migration-fixture")]
    if std::env::var("KEYDEN_FIXTURE_MATERIAL").as_deref() == Ok("contrast") {
        return Ok(Material {
            glass: false,
            animate: false,
            high_contrast: Some(theme_from_colors(0, 0x00ffff, 0xffff00)),
        });
    }
    let build = read_build_number().unwrap_or(0);
    let transparency = read_transparency();
    let high_contrast = detect_high_contrast()?;
    let high_contrast_on = high_contrast.is_some();
    let mut animate = detect_animation();
    #[cfg(feature = "migration-fixture")]
    if std::env::var("KEYDEN_FIXTURE_MATERIAL").as_deref() == Ok("quiet") {
        animate = false;
    }
    if high_contrast_on {
        animate = false;
    }
    let remote = detect_remote();
    let composition = detect_composition();
    let glass = glass_allowed(build, transparency, high_contrast_on, remote, composition);

    Ok(Material {
        glass,
        animate,
        high_contrast,
    })
}

/// 将 UTF-16 文本转为带空终止符的缓冲区。
fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 读取系统构建号；键值缺失、类型不符或无法解析为数字时返回 None。
fn read_build_number() -> Option<u32> {
    let subkey = wide_null(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let value = wide_null("CurrentBuildNumber");
    // 构建号远短于 64 个 UTF-16 单元，栈缓冲区足够；超出时按错误码放弃。
    let mut buffer = [0u16; 64];
    let mut bytes = (buffer.len() * size_of::<u16>()) as u32;
    // SAFETY: 两个字符串均为带空终止符且存活到调用结束的缓冲区；
    // buffer 可写长度由 bytes 给出，RegGetValueW 最多写入该长度，
    // 返回后按实际字节数且不超过缓冲区上限读取。
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let byte_len = bytes as usize;
    if byte_len % 2 != 0 || byte_len > buffer.len() * size_of::<u16>() {
        return None;
    }
    let units = byte_len / 2;
    let end = buffer[..units]
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units);
    let text = String::from_utf16_lossy(&buffer[..end]);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<u32>().ok()
}

/// 读取个人化透明开关；缺项、类型不符或读取失败均按关闭处理。
fn read_transparency() -> bool {
    let subkey = wide_null(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = wide_null("EnableTransparency");
    let mut data = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    // SAFETY: 字符串带空终止符且在调用期间存活；data 为有效的 4 字节 DWORD 缓冲区，
    // bytes 初值为其字节长度，RRF_RT_REG_DWORD 保证只读取 DWORD 类型。
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut bytes),
        )
    };
    status == ERROR_SUCCESS && bytes == size_of::<u32>() as u32 && data == 1
}

/// 查询高对比度设置；开启时返回由系统颜色构造的调色板。
fn detect_high_contrast() -> Result<Option<Theme>, String> {
    let mut info = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let cb_size = info.cbSize;
    // SAFETY: info.cbSize 已按 HIGHCONTRASTW 大小填写，info 在调用期间可写且存活；
    // SPI_GETHIGHCONTRAST 只写入该结构，不保留其指针。
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            cb_size,
            Some((&mut info as *mut HIGHCONTRASTW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .map_err(|e| format!("读取高对比度设置失败：{e}"))?;

    if !info.dwFlags.contains(HCF_HIGHCONTRASTON) {
        return Ok(None);
    }

    // SAFETY: GetSysColor 仅按系统颜色索引读取当前主题颜色，不接收指针。
    let (window, window_text, highlight) = unsafe {
        (
            GetSysColor(COLOR_WINDOW),
            GetSysColor(COLOR_WINDOWTEXT),
            GetSysColor(COLOR_HIGHLIGHT),
        )
    };
    Ok(Some(theme_from_colors(window, window_text, highlight)))
}

/// 查询客户端区域动画开关；检测失败按关闭处理。
fn detect_animation() -> bool {
    let mut enabled = BOOL(0);
    // SAFETY: enabled 为调用期间有效的 BOOL 缓冲区，SPI_GETCLIENTAREAANIMATION
    // 只向其写入布尔结果，不保留指针。
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    match result {
        Ok(()) => enabled.as_bool(),
        Err(_) => false,
    }
}

/// 查询是否处于远程会话；非零即远程。
fn detect_remote() -> bool {
    // SAFETY: GetSystemMetrics 只读取系统指标，无指针参数。
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

/// 查询桌面合成是否启用；检查失败按未启用（实底）处理。
fn detect_composition() -> bool {
    // SAFETY: DwmIsCompositionEnabled 只返回合成状态，无缓冲区参数。
    unsafe { DwmIsCompositionEnabled() }
        .map(|enabled| enabled.as_bool())
        .unwrap_or(false)
}

/// 将 Win32 COLORREF（0x00BBGGRR）转换为 0xRRGGBBAA，alpha 固定为 255。
fn colorref_to_rgba(colorref: u32) -> u32 {
    let red = (colorref & 0x0000_00ff) << 24;
    let green = ((colorref >> 8) & 0x0000_00ff) << 16;
    let blue = ((colorref >> 16) & 0x0000_00ff) << 8;
    red | green | blue | 0xff
}

/// 由 GetSysColor 返回值构造高对比度调色板。
fn theme_from_colors(window: u32, window_text: u32, highlight: u32) -> Theme {
    let surface = colorref_to_rgba(window);
    Theme {
        panel: surface,
        card: surface,
        input: surface,
        text: colorref_to_rgba(window_text),
        code: surface,
        accent: colorref_to_rgba(highlight),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorref_bgr_to_rrggbbaa() {
        // COLORREF 低字节为 R，高字节保留；输出 alpha 恒为 255。
        assert_eq!(colorref_to_rgba(0x0000_00ff), 0xff00_00ff);
        assert_eq!(colorref_to_rgba(0x0000_ff00), 0x00ff_00ff);
        assert_eq!(colorref_to_rgba(0x00ff_0000), 0x0000_ffff);
        assert_eq!(colorref_to_rgba(0x00ff_ffff), 0xffff_ffff);
        assert_eq!(colorref_to_rgba(0x0000_0000), 0x0000_00ff);
        // 忽略 COLORREF 高字节噪声。
        assert_eq!(colorref_to_rgba(0xff11_2233), 0x3322_11ff);
    }

    #[test]
    fn high_contrast_theme_uses_system_slots() {
        let theme = theme_from_colors(0x00ff_ffff, 0x0000_0000, 0x00ff_0000);
        assert_eq!(theme.panel, 0xffff_ffff);
        assert_eq!(theme.card, 0xffff_ffff);
        assert_eq!(theme.input, 0xffff_ffff);
        assert_eq!(theme.code, 0xffff_ffff);
        assert_eq!(theme.text, 0x0000_00ff);
        assert_eq!(theme.accent, 0x0000_ffff);
    }
}
