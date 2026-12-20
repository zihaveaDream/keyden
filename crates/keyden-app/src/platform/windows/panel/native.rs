//! Win32 查询与探测：显示器稳定标识/工作区/DPI、外框、置顶查询、前台全屏探测
//! 以及用户移动与单纯缩放分类。不创建窗口、不注册钩子、不改变系统配置。

use std::mem::size_of;

use windows::core::BOOL;
use windows::Win32::Foundation::{GetLastError, SetLastError, HWND, LPARAM, NO_ERROR, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, MonitorFromRect,
    MonitorFromWindow, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetClientRect, GetCursorPos, GetDesktopWindow, GetForegroundWindow,
    GetShellWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, GWL_EXSTYLE, GWL_STYLE, MONITORINFOF_PRIMARY, WS_CAPTION,
    WS_EX_TOPMOST,
};

use super::types::{MonitorId, MonitorInfo, UserMoveOutcome};
use crate::platform::windows::placement::Rect;

/// 读取窗口长整型样式；返回 0 且错误码非 0 时判为失败。
fn window_long(
    hwnd: HWND,
    index: windows::Win32::UI::WindowsAndMessaging::WINDOW_LONG_PTR_INDEX,
) -> Result<isize, String> {
    // SAFETY: hwnd 来自调用方或系统查询，仅读取当前线程错误码与窗口样式。
    unsafe {
        SetLastError(NO_ERROR);
        let value = GetWindowLongPtrW(hwnd, index);
        if value == 0 {
            let code = GetLastError();
            if code != NO_ERROR {
                return Err(format!("GetWindowLongPtrW 失败，错误码 {}", code.0));
            }
        }
        Ok(value)
    }
}

/// 查询窗口扩展样式；失败时按非置顶处理。
pub fn is_window_topmost(hwnd: HWND) -> bool {
    // SAFETY: hwnd 非拥有，仅查询当前窗口扩展样式。
    window_long(hwnd, GWL_EXSTYLE)
        .map(|ex| (ex as u32 & WS_EX_TOPMOST.0) != 0)
        .unwrap_or(false)
}

/// 读取窗口完整外框（物理像素）。
pub fn window_outer(hwnd: HWND) -> Result<Rect, String> {
    let mut rect = RECT::default();
    // SAFETY: hwnd 为有效窗口句柄，rect 为栈上可写矩形。
    unsafe { GetWindowRect(hwnd, &mut rect) }.map_err(|e| format!("GetWindowRect 失败：{e}"))?;
    rect_to_placement(rect)
}

/// 读取窗口客户区宽高。
pub fn client_size(hwnd: HWND) -> Result<(i32, i32), String> {
    let mut client = RECT::default();
    // SAFETY: hwnd 有效，client 为栈上可写矩形。
    unsafe { GetClientRect(hwnd, &mut client) }.map_err(|e| format!("GetClientRect 失败：{e}"))?;
    let width = client.right.saturating_sub(client.left);
    let height = client.bottom.saturating_sub(client.top);
    if width <= 0 || height <= 0 {
        return Err(format!("客户区尺寸无效：{width}x{height}"));
    }
    Ok((width, height))
}

/// 读取客户区原点在屏幕坐标系中的位置。
pub fn client_screen_origin(hwnd: HWND) -> Result<(i32, i32), String> {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: hwnd 有效，point 为栈上可写点。
    if !unsafe { ClientToScreen(hwnd, &mut point) }.as_bool() {
        // SAFETY: GetLastError 仅读取当前线程错误码。
        let code = unsafe { GetLastError() };
        return Err(format!("ClientToScreen 失败，错误码 {}", code.0));
    }
    Ok((point.x, point.y))
}

/// RECT 转为 placement::Rect。
pub fn rect_to_placement(rect: RECT) -> Result<Rect, String> {
    if rect.right < rect.left || rect.bottom < rect.top {
        return Err("窗口矩形为反向坐标".to_owned());
    }
    Ok(Rect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    })
}

/// 采集显示器的稳定设备标识、完整外框、工作区与有效 DPI。
pub fn capture_monitor(hmonitor: HMONITOR) -> Result<MonitorInfo, String> {
    if hmonitor.is_invalid() {
        return Err("显示器句柄无效".to_owned());
    }
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: hmonitor 已校验有效，MONITORINFOEXW 在调用期间可写且 cbSize 正确。
    let ok = unsafe {
        GetMonitorInfoW(
            hmonitor,
            &mut info.monitorInfo as *mut MONITORINFO as *mut MONITORINFO,
        )
    }
    .as_bool();
    if !ok {
        // SAFETY: 仅读取当前线程错误码。
        let code = unsafe { GetLastError() };
        return Err(format!("GetMonitorInfoW 失败，错误码 {}", code.0));
    }
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    // SAFETY: hmonitor 有效，两个 DPI 输出指针指向栈上可写变量。
    unsafe { GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
        .map_err(|e| format!("GetDpiForMonitor 失败：{e}"))?;
    if dpi_x == 0 {
        return Err("显示器 DPI 为 0".to_owned());
    }
    let name_end = info
        .szDevice
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(info.szDevice.len());
    let mut id = String::from_utf16_lossy(&info.szDevice[..name_end]);
    if id.is_empty() {
        id = format!("monitor-{:x}", hmonitor.0 as usize);
    }
    let bounds = rect_to_placement(info.monitorInfo.rcMonitor)?;
    let work = rect_to_placement(info.monitorInfo.rcWork)?;
    if work.right <= work.left || work.bottom <= work.top {
        return Err("显示器工作区无效".to_owned());
    }
    Ok(MonitorInfo {
        id: MonitorId(id),
        bounds,
        work,
        dpi: dpi_x,
        primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
    })
}

/// 按物理矩形所在（最近）显示器采集信息。
pub fn capture_monitor_for_rect(rect: Rect) -> Result<MonitorInfo, String> {
    let raw = RECT {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    };
    // SAFETY: raw 在调用期间有效，仅按坐标查询最近显示器。
    let hmonitor = unsafe { MonitorFromRect(&raw, MONITOR_DEFAULTTONEAREST) };
    capture_monitor(hmonitor)
}

/// 按屏幕点所在（最近）显示器采集信息。
pub fn capture_monitor_for_point(x: i32, y: i32) -> Result<MonitorInfo, String> {
    // SAFETY: 仅按点坐标查询最近显示器。
    let hmonitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    capture_monitor(hmonitor)
}

/// 主显示器信息。
pub fn capture_primary_monitor() -> Result<MonitorInfo, String> {
    // SAFETY: 仅查询主显示器句柄。
    let hmonitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    capture_monitor(hmonitor)
}

unsafe extern "system" fn collect_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    if lparam.0 == 0 {
        return BOOL(0);
    }
    // SAFETY: lparam 在 EnumDisplayMonitors 调用期间指向栈上 Vec<HMONITOR>。
    let handles = unsafe { &mut *(lparam.0 as *mut Vec<HMONITOR>) };
    handles.push(hmonitor);
    BOOL(1)
}

/// 枚举全部显示器；返回主屏优先、同优先级按设备标识排序的稳定列表。
pub fn enumerate_monitors() -> Result<Vec<MonitorInfo>, String> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: lparam 指向调用期间有效的栈上 Vec；回调只向该 Vec 推入显示器句柄。
    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor_proc),
            LPARAM(&mut handles as *mut Vec<HMONITOR> as isize),
        )
    };
    if !ok.as_bool() {
        // SAFETY: 仅读取当前线程错误码。
        let code = unsafe { GetLastError() };
        return Err(format!("EnumDisplayMonitors 失败，错误码 {}", code.0));
    }
    if handles.is_empty() {
        return Err("未枚举到任何显示器".to_owned());
    }
    let mut monitors = Vec::with_capacity(handles.len());
    for hmonitor in handles {
        monitors.push(capture_monitor(hmonitor)?);
    }
    monitors.sort_by(|left, right| {
        right
            .primary
            .cmp(&left.primary)
            .then_with(|| left.id.0.cmp(&right.id.0))
    });
    Ok(monitors)
}

fn find_monitor_by_id<'a>(monitors: &'a [MonitorInfo], device_id: &str) -> Option<&'a MonitorInfo> {
    monitors
        .iter()
        .find(|monitor| monitor.id.as_str().eq_ignore_ascii_case(device_id))
}

/// 按持久化的显示器设备标识查找当前显示器；找不到时返回 `None`。
pub fn monitor_by_device_id(device_id: &str) -> Result<Option<MonitorInfo>, String> {
    let monitors = enumerate_monitors()?;
    Ok(find_monitor_by_id(&monitors, device_id).cloned())
}

/// 读取当前鼠标屏幕坐标（物理像素，可为负）。
pub fn cursor_position() -> Result<(i32, i32), String> {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: point 为调用期间有效的栈上可写点。
    unsafe { GetCursorPos(&mut point) }.map_err(|e| format!("GetCursorPos 失败：{e}"))?;
    Ok((point.x, point.y))
}

/// 读取当前鼠标所在（最近）显示器信息。
pub fn capture_monitor_for_cursor() -> Result<MonitorInfo, String> {
    let (x, y) = cursor_position()?;
    capture_monitor_for_point(x, y)
}

/// 窗口所在（最近）显示器信息。
pub fn capture_monitor_for_window(hwnd: HWND) -> Result<MonitorInfo, String> {
    // SAFETY: hwnd 有效，仅查询其最近显示器。
    let hmonitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    capture_monitor(hmonitor)
}

/// 判断窗口是否覆盖指定显示器完整外框，区分普通最大化与全屏。
///
/// 普通最大化只覆盖工作区；当任务栏自动隐藏导致工作区等于完整外框时，
/// 仍通过“最大化且带标题栏”排除普通最大化窗口。
pub fn is_fullscreen_window(
    window_rect: Rect,
    monitor: &MonitorInfo,
    has_caption: bool,
    is_maximized: bool,
) -> bool {
    let bounds = monitor.bounds;
    if bounds.right <= bounds.left || bounds.bottom <= bounds.top {
        return false;
    }
    if window_rect.right <= window_rect.left || window_rect.bottom <= window_rect.top {
        return false;
    }
    let covers_bounds = window_rect.left <= bounds.left
        && window_rect.top <= bounds.top
        && window_rect.right >= bounds.right
        && window_rect.bottom >= bounds.bottom;
    if !covers_bounds {
        return false;
    }
    if is_maximized && has_caption {
        return false;
    }
    true
}

fn pname_matches(wide: &[u16], name: &str) -> bool {
    let mut cmp = name.encode_utf16();
    for unit in wide {
        let Some(expected) = cmp.next() else {
            return false;
        };
        if *unit != expected {
            return false;
        }
    }
    cmp.next().is_none()
}

/// 探测器排除的桌面/任务栏窗口类名。
fn is_shell_window_class(hwnd: HWND) -> bool {
    let mut buffer = [0u16; 64];
    // SAFETY: hwnd 有效，buffer 为栈上可写固定缓冲区。
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if len <= 0 {
        return false;
    }
    let class = &buffer[..len as usize];
    pname_matches(class, "Progman")
        || pname_matches(class, "WorkerW")
        || pname_matches(class, "Shell_TrayWnd")
        || pname_matches(class, "SysListView32")
}

/// 探测指定显示器上是否存在前台全屏窗口；属于本进程、面板/指示线或系统壳层时忽略。
///
/// 返回 `Some(MonitorInfo)` 表示当前前台窗口是该显示器上的全屏窗口；否则返回 `None`。
pub fn foreground_fullscreen_monitor(excluded: &[HWND]) -> Option<MonitorInfo> {
    // SAFETY: 仅查询当前前台窗口。
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() || excluded.iter().any(|item| *item == hwnd) {
        return None;
    }
    // SAFETY: 仅查询桌面/壳层句柄用于排除。
    let (desktop, shell) = unsafe { (GetDesktopWindow(), GetShellWindow()) };
    if hwnd == desktop || hwnd == shell {
        return None;
    }
    // SAFETY: hwnd 由前台查询得到，仅检查有效性。
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: hwnd 有效，pid 指向栈上可写变量。
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    // SAFETY: 仅读取当前进程 ID。
    if pid == unsafe { GetCurrentProcessId() } {
        return None;
    }
    if is_shell_window_class(hwnd) {
        return None;
    }
    // SAFETY: hwnd 有效，仅检查可见与最小化状态。
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
        return None;
    }
    let window_rect = window_outer(hwnd).ok()?;
    let monitor = capture_monitor_for_window(hwnd).ok()?;
    let style = window_long(hwnd, GWL_STYLE).ok()? as u32;
    let has_caption = (style & WS_CAPTION.0) == WS_CAPTION.0;
    // SAFETY: hwnd 有效，仅查询最大化状态。
    let is_maximized = unsafe { IsZoomed(hwnd) }.as_bool();
    if is_fullscreen_window(window_rect, &monitor, has_caption, is_maximized) {
        Some(monitor)
    } else {
        None
    }
}

/// 区分用户移动、单纯缩放与取消移动。
///
/// 程序调整由宿主在调用 SetWindowPos/ShowWindow 前后设置编程调整标记排除，
/// 不进入本函数。若系统仅报告移动则归为移动；仅报告缩放（即使左边/上边
/// 因边框缩放改变）归为单纯缩放。
pub fn classify_user_move(
    saw_moving: bool,
    saw_sizing: bool,
    initial: Rect,
    current: Rect,
) -> UserMoveOutcome {
    let position_changed = initial.left != current.left || initial.top != current.top;
    let initial_width = i64::from(initial.right) - i64::from(initial.left);
    let initial_height = i64::from(initial.bottom) - i64::from(initial.top);
    let current_width = i64::from(current.right) - i64::from(current.left);
    let current_height = i64::from(current.bottom) - i64::from(current.top);
    let size_changed = initial_width != current_width || initial_height != current_height;
    if !position_changed && !size_changed {
        return UserMoveOutcome::Canceled;
    }
    if saw_moving || (!saw_sizing && position_changed) {
        UserMoveOutcome::Moved
    } else {
        UserMoveOutcome::Resized
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::windows::placement::Rect;

    fn monitor() -> MonitorInfo {
        MonitorInfo {
            id: MonitorId("A".to_owned()),
            bounds: Rect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            work: Rect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            dpi: 96,
            primary: true,
        }
    }

    #[test]
    fn 普通最大化按工作区区分而全屏覆盖完整显示器() {
        let mon = monitor();
        let maximized = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert!(!is_fullscreen_window(maximized, &mon, true, true));
        // 即使最大化、无标题栏，只要没有覆盖完整外框也不是全屏。
        assert!(!is_fullscreen_window(maximized, &mon, false, true));
        let fullscreen = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert!(is_fullscreen_window(fullscreen, &mon, false, false));
        assert!(is_fullscreen_window(fullscreen, &mon, true, false));
        // 普通最大化带标题栏在任务栏自动隐藏（work == bounds）时仍不算全屏。
        let mut auto_hide = mon.clone();
        auto_hide.work = auto_hide.bounds;
        assert!(!is_fullscreen_window(fullscreen, &auto_hide, true, true));
        // 无标题栏的全屏窗口仍算全屏。
        assert!(is_fullscreen_window(fullscreen, &auto_hide, false, true));
        // 跨到邻屏且完全覆盖也不改变目标屏判断。
        let negative = Rect {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let mon_neg = MonitorInfo {
            id: MonitorId("B".to_owned()),
            bounds: negative,
            work: Rect {
                left: -1920,
                top: 0,
                right: 0,
                bottom: 1040,
            },
            dpi: 96,
            primary: false,
        };
        assert!(is_fullscreen_window(negative, &mon_neg, false, false));
        // 无效矩形或显示器。
        assert!(!is_fullscreen_window(
            Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0
            },
            &mon,
            false,
            false
        ));
        let bad = MonitorInfo {
            bounds: Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            ..mon
        };
        assert!(!is_fullscreen_window(fullscreen, &bad, false, false));
    }

    #[test]
    fn 按设备标识查找显示器支持大小写且缺失返回空() {
        let a = MonitorInfo {
            id: MonitorId(r"\\.\DISPLAY1".to_owned()),
            bounds: Rect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            work: Rect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            dpi: 96,
            primary: true,
        };
        let b = MonitorInfo {
            id: MonitorId(r"\\.\DISPLAY2".to_owned()),
            bounds: Rect {
                left: 1920,
                top: 0,
                right: 3840,
                bottom: 1080,
            },
            work: Rect {
                left: 1920,
                top: 0,
                right: 3840,
                bottom: 1040,
            },
            dpi: 144,
            primary: false,
        };
        let monitors = vec![a.clone(), b.clone()];
        assert_eq!(find_monitor_by_id(&monitors, r"\\.\DISPLAY1"), Some(&a));
        assert_eq!(find_monitor_by_id(&monitors, r"\\.\display2"), Some(&b));
        assert_eq!(find_monitor_by_id(&monitors, r"\\.\DISPLAY9"), None);
    }

    #[test]
    fn 区分用户移动单纯缩放与取消移动() {
        let initial = Rect {
            left: 100,
            top: 100,
            right: 440,
            bottom: 660,
        };
        assert_eq!(
            classify_user_move(true, false, initial, initial),
            UserMoveOutcome::Canceled
        );
        let moved = Rect {
            left: 160,
            top: 110,
            right: 500,
            bottom: 670,
        };
        assert_eq!(
            classify_user_move(true, false, initial, moved),
            UserMoveOutcome::Moved
        );
        // 边框缩放仅报告 WM_SIZING，即使左边/上边变化也是单纯缩放。
        let resized_from_left = Rect {
            left: 80,
            top: 100,
            right: 440,
            bottom: 660,
        };
        assert_eq!(
            classify_user_move(false, true, initial, resized_from_left),
            UserMoveOutcome::Resized
        );
        let resized = Rect {
            left: 100,
            top: 100,
            right: 440,
            bottom: 460,
        };
        assert_eq!(
            classify_user_move(false, true, initial, resized),
            UserMoveOutcome::Resized
        );
        // 未观察到系统消息但位置变化，仍按位置变化归类为移动。
        assert_eq!(
            classify_user_move(false, false, initial, moved),
            UserMoveOutcome::Moved
        );
        // 同时出现移动与缩放时保留移动语义。
        assert_eq!(
            classify_user_move(true, true, initial, resized_from_left),
            UserMoveOutcome::Moved
        );
    }
}
