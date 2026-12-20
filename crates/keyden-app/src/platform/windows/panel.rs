//! Win32 面板窗口适配：只操作宿主提供的窗口句柄，不负责创建或销毁主窗口。
//!
//! `PanelWindow` 持有非拥有 HWND 与私有宿主状态，只能在创建该窗口的 UI 线程使用。
//! 本模块提供激活/非激活显隐、置顶层级核验、停靠指示线、悬停与全屏保护、
//! 用户拖动/缩放事件区分及跨屏裁剪；几何吸附、比例换算与落盘由调用方负责。

use std::ffi::c_void;
use std::marker::PhantomData;
use std::rc::Rc;

use async_channel::Sender;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{GetLastError, SetLastError, HWND, NO_ERROR, POINT, RECT};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindow, SetWindowLongPtrW,
    SetWindowPos, GWL_EXSTYLE, GWL_STYLE, HWND_NOTOPMOST, MINMAXINFO, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WINDOW_LONG_PTR_INDEX, WS_CAPTION,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX,
};

mod event;
mod geometry;
mod host;
mod indicator;
mod native;
mod state;
mod types;

pub use super::placement::Rect;
pub use state::{
    PanelStateMachine, ANIMATION_FRAME_MS, FULLSCREEN_GUARD_MS, HOVER_DELAY_MS, LEAVE_DELAY_MS,
    TRANSITION_MS,
};
pub use types::*;

/// 面板窗口子类标识。
const PANEL_SUBCLASS_ID: usize = 1;

/// 读取指定物理矩形所在显示器的稳定标识、工作区、DPI 与完整外框。
pub fn capture_monitor_for_rect(rect: Rect) -> Result<MonitorInfo, String> {
    native::capture_monitor_for_rect(rect)
}

/// 读取指定屏幕点所在显示器信息。
pub fn capture_monitor_for_point(x: i32, y: i32) -> Result<MonitorInfo, String> {
    native::capture_monitor_for_point(x, y)
}

/// 主显示器信息。
pub fn capture_primary_monitor() -> Result<MonitorInfo, String> {
    native::capture_primary_monitor()
}

/// 枚举全部显示器（主屏优先、按稳定设备标识排序），供集成层按保存的设备标识恢复。
pub fn enumerate_monitors() -> Result<Vec<MonitorInfo>, String> {
    native::enumerate_monitors()
}

/// 按已保存的显示器设备标识查找当前显示器；断开或未找到返回 None。
pub fn monitor_by_device_id(device_id: &str) -> Result<Option<MonitorInfo>, String> {
    native::monitor_by_device_id(device_id)
}

/// 读取当前鼠标屏幕位置（物理像素，可为负）。
pub fn cursor_position() -> Result<(i32, i32), String> {
    native::cursor_position()
}

/// 读取当前鼠标所在（最近）显示器信息。
pub fn capture_monitor_for_cursor() -> Result<MonitorInfo, String> {
    native::capture_monitor_for_cursor()
}

/// 非拥有的顶层面板窗口句柄；仅限 UI 线程使用。
pub struct PanelWindow {
    host: Rc<host::HostState>,
    // 原始 HWND 与线程绑定，禁止跨线程发送或共享。
    _not_send_sync: PhantomData<*mut ()>,
}

/// 读取窗口样式或扩展样式。
///
/// `GetWindowLongPtrW` 返回 0 既可能是合法样式值，也可能是失败，
/// 因此调用前清空错误码，仅在返回 0 且错误码非 0 时判为失败。
pub(super) fn window_long(hwnd: HWND, index: WINDOW_LONG_PTR_INDEX) -> Result<isize, String> {
    // SAFETY: hwnd 来自 attach 校验且由调用方保活的窗口；
    // GetWindowLongPtrW 与 SetLastError/GetLastError 均只访问调用线程状态。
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

/// 写入窗口样式或扩展样式，并区分旧值为 0 与调用失败。
fn set_window_long(
    hwnd: HWND,
    index: WINDOW_LONG_PTR_INDEX,
    value: isize,
) -> Result<isize, String> {
    // SAFETY: hwnd 是有效窗口句柄；调用前清空错误码，
    // 返回 0 时再读取 GetLastError，避免把合法旧值 0 误判为失败。
    unsafe {
        SetLastError(NO_ERROR);
        let previous = SetWindowLongPtrW(hwnd, index, value);
        if previous == 0 {
            let code = GetLastError();
            if code != NO_ERROR {
                return Err(format!("SetWindowLongPtrW 失败，错误码 {}", code.0));
            }
        }
        Ok(previous)
    }
}

/// 逻辑最小客户区宽度。
const MIN_LOGICAL_WIDTH: u32 = 340;
/// 逻辑最小客户区高度。
const MIN_LOGICAL_HEIGHT: u32 = 400;

/// 按逻辑最小尺寸与当前非客户区大小计算最小跟踪尺寸（物理像素）。
///
/// DPI 为 0、边框为负或结果超出 i32 范围时返回 `None`。
fn min_track_size(dpi: u32, border_width: i32, border_height: i32) -> Option<(i32, i32)> {
    scaled_minimum(dpi, border_width, border_height, 13)
}

fn scaled_minimum(
    dpi: u32,
    border_width: i32,
    border_height: i32,
    font: usize,
) -> Option<(i32, i32)> {
    if dpi == 0 || border_width < 0 || border_height < 0 {
        return None;
    }
    // 与首次显示一致，先按字号取整到逻辑像素，再按当前屏幕 DPI 换算。
    let physical = |base: u32| {
        let logical = (u64::from(base) * font.clamp(11, 17) as u64 + 6) / 13;
        (logical * u64::from(dpi) + 48) / 96
    };
    let scaled_width = physical(MIN_LOGICAL_WIDTH);
    let scaled_height = physical(MIN_LOGICAL_HEIGHT);
    let width = i64::try_from(scaled_width)
        .ok()?
        .checked_add(i64::from(border_width))?;
    let height = i64::try_from(scaled_height)
        .ok()?
        .checked_add(i64::from(border_height))?;
    Some((i32::try_from(width).ok()?, i32::try_from(height).ok()?))
}

/// 由外框与客户区矩形求当前非客户区宽高；矩形无效时返回 `None`。
fn frame_border(outer: RECT, client: RECT) -> Option<(i32, i32)> {
    let outer_width = i64::from(outer.right) - i64::from(outer.left);
    let outer_height = i64::from(outer.bottom) - i64::from(outer.top);
    let client_width = i64::from(client.right) - i64::from(client.left);
    let client_height = i64::from(client.bottom) - i64::from(client.top);
    if outer_width <= 0 || outer_height <= 0 || client_width <= 0 || client_height <= 0 {
        return None;
    }
    let border_width = outer_width - client_width;
    let border_height = outer_height - client_height;
    if border_width < 0 || border_height < 0 {
        return None;
    }
    Some((
        i32::try_from(border_width).ok()?,
        i32::try_from(border_height).ok()?,
    ))
}

/// 根据窗口当前 DPI 与实际非客户区更新最小跟踪尺寸；无效时保留原值。
pub(super) fn update_min_track_size(hwnd: HWND, info: &mut MINMAXINFO, font: usize) {
    if hwnd.is_invalid() {
        return;
    }
    // SAFETY: hwnd 来自窗口过程，仅检查句柄有效性，不转移所有权。
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return;
    }
    // SAFETY: hwnd 已确认有效，仅查询最小化状态。
    if unsafe { IsIconic(hwnd) }.as_bool() {
        return;
    }
    // SAFETY: hwnd 有效且当前位于其 UI 线程，DPI 为 0 视为无效。
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        return;
    }

    let mut outer = RECT::default();
    // SAFETY: hwnd 有效，outer 为当前栈上可写矩形。
    if unsafe { GetWindowRect(hwnd, &mut outer) }.is_err() {
        return;
    }
    let mut client = RECT::default();
    // SAFETY: hwnd 有效，client 为当前栈上可写矩形。
    if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
        return;
    }
    let Some((border_width, border_height)) = frame_border(outer, client) else {
        return;
    };
    let dimensions = if font == 13 {
        min_track_size(dpi, border_width, border_height)
    } else {
        scaled_minimum(dpi, border_width, border_height, font)
    };
    let Some((width, height)) = dimensions else {
        return;
    };
    info.ptMinTrackSize = POINT {
        x: width,
        y: height,
    };
}

impl PanelWindow {
    /// 提取真实 Win32 HWND，并在首次显示前调整面板窗口样式。
    pub fn attach(window: &impl HasWindowHandle) -> Result<Self, String> {
        Self::attach_internal(window, None)
    }

    /// 附加大端并注册 async_channel 事件接收端。
    pub fn attach_with_events(
        window: &impl HasWindowHandle,
        events: Sender<PanelOutput>,
    ) -> Result<Self, String> {
        Self::attach_internal(window, Some(events))
    }

    fn attach_internal(
        window: &impl HasWindowHandle,
        events: Option<Sender<PanelOutput>>,
    ) -> Result<Self, String> {
        let handle = window
            .window_handle()
            .map_err(|e| format!("获取窗口句柄失败：{e}"))?;
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return Err("窗口句柄不是 Win32 HWND".to_string());
        };
        let hwnd = HWND(win32.hwnd.get() as *mut c_void);

        // SAFETY: 仅检查 raw_window_handle 提供的非零 HWND 是否为有效窗口。
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return Err("窗口句柄无效".to_string());
        }

        // 去掉标题栏与最大化按钮；WS_THICKFRAME 保持原样，以保留可调整边框。
        let mut style = window_long(hwnd, GWL_STYLE)? as u32;
        style &= !(WS_CAPTION.0 | WS_MAXIMIZEBOX.0);
        set_window_long(hwnd, GWL_STYLE, style as isize)?;

        // 隐藏任务栏按钮，改为工具窗口。
        let mut ex_style = window_long(hwnd, GWL_EXSTYLE)? as u32;
        ex_style &= !WS_EX_APPWINDOW.0;
        ex_style |= WS_EX_TOOLWINDOW.0;
        set_window_long(hwnd, GWL_EXSTYLE, ex_style as isize)?;

        // 图钉默认关闭：清除可能存在的置顶层级并刷新框架缓存，不激活、不移动。
        let was_topmost = native::is_window_topmost(hwnd);
        let layer = if was_topmost {
            Some(HWND_NOTOPMOST)
        } else {
            None
        };
        let flags = if was_topmost {
            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE
        } else {
            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER
        };
        // SAFETY: hwnd 有效；仅调整 Z 序/框架缓存，不激活、不移动、不改变大小。
        unsafe { SetWindowPos(hwnd, layer, 0, 0, 0, 0, flags) }
            .map_err(|e| format!("SetWindowPos 初始化层级失败：{e}"))?;
        if native::is_window_topmost(hwnd) {
            return Err("窗口初始层级核验失败：默认应非置顶".to_owned());
        }

        let host = host::HostState::new(hwnd, events)?;
        Ok(Self {
            host,
            _not_send_sync: PhantomData,
        })
    }

    /// 更新最小跟踪尺寸使用的逻辑字号。
    pub fn set_min_font(&self, font: u32) -> Result<(), String> {
        if self.host.is_destroyed() {
            return Err("面板窗口已销毁".to_owned());
        }
        self.host.set_font(font);
        Ok(())
    }

    /// 兼容旧入口：按图标/主屏定位并以激活方式显示，返回 `SetForegroundWindow` 结果。
    pub fn show(&self, icon: Option<Rect>, logical: (u32, u32)) -> Result<bool, String> {
        self.show_activated(icon, logical)
            .map(|report| report.foreground)
    }

    /// 激活显示：按托盘图标定位，校正真实外框并保持当前图钉层级。
    pub fn show_activated(
        &self,
        icon: Option<Rect>,
        logical: (u32, u32),
    ) -> Result<ShowReport, String> {
        self.host
            .show_legacy(icon, logical, ShowActivation::Activate)
    }

    /// 激活显示到指定物理外框（由定位算法给出）。
    pub fn show_activated_at(&self, outer: Rect) -> Result<ShowReport, String> {
        self.host.show_at_outer(outer, ShowActivation::Activate)
    }

    /// 非激活展开到指定物理外框：不调用前台激活，保留当前应用焦点。
    pub fn show_inactive_at(&self, outer: Rect) -> Result<ShowReport, String> {
        self.host.show_at_outer(outer, ShowActivation::NoActivate)
    }

    /// 按调用方给出的激活模式显示到指定物理外框。
    pub fn show_at_outer(
        &self,
        outer: Rect,
        activation: ShowActivation,
    ) -> Result<ShowReport, String> {
        self.host.show_at_outer(outer, activation)
    }

    /// 从停靠边以非激活方式展开；约 120ms 裁剪过渡并限制在目标显示器内。
    pub fn expand_from_edge(&self, target: DockTarget) -> Result<ShowReport, String> {
        self.host.expand_from_edge(target)
    }

    /// 主动收起：停靠时保留边缘指示线并进入离开前防回弹锁存。
    pub fn collapse(&self) -> Result<(), String> {
        self.host.collapse()
    }

    /// 程序调整外框；保持实际置顶层且不激活、不产生用户移动事件。
    pub fn set_outer_frame(&self, outer: Rect) -> Result<FrameReport, String> {
        self.host.set_outer_frame(outer)
    }

    /// 程序调整客户区逻辑尺寸；保持当前位置、实际层级与焦点。
    pub fn resize_client(&self, logical: (u32, u32)) -> Result<FrameReport, String> {
        self.host.resize_client(logical)
    }

    /// 真正切换 TOPMOST/NOTOPMOST 并读回核验；返回实际层级。
    pub fn set_pinned(&self, pinned: bool) -> Result<PinReport, String> {
        self.host.set_pinned(pinned)
    }

    /// 切换会话置顶并核验实际层级。
    pub fn toggle_pinned(&self) -> Result<PinReport, String> {
        self.host.toggle_pinned()
    }

    /// 查询当前实际置顶层。
    pub fn is_topmost(&self) -> bool {
        self.host.is_topmost()
    }

    /// 设置停靠边与目标物理外框，自动采集所在显示器信息。
    pub fn set_docking(
        &self,
        edge: Option<DockEdge>,
        target_outer: Rect,
    ) -> Result<Option<DockTarget>, String> {
        self.host.set_docking(edge, target_outer)
    }

    /// 直接设置停靠目标（包含调用方采集的显示器信息）。
    pub fn set_dock_target(&self, target: Option<DockTarget>) -> Result<(), String> {
        self.host.set_dock_target(target)
    }

    /// 更新当前目标物理外框。
    pub fn set_target_outer(&self, outer: Rect) -> Result<(), String> {
        self.host.set_target_outer(outer)
    }

    /// 更新交互保护（菜单、弹层、编辑、录制、拖动等）。
    pub fn set_interaction_protection(
        &self,
        protection: InteractionProtection,
    ) -> Result<(), String> {
        self.host.set_protection(protection)
    }

    /// 减少动态效果时直接切换显隐。
    pub fn set_reduced_motion(&self, reduced: bool) -> Result<(), String> {
        self.host.set_reduced_motion(reduced)
    }

    /// 更新边缘手柄的厚度、配色与透明度。
    pub fn set_indicator_style(&self, style: IndicatorStyle) -> Result<(), String> {
        self.host.set_indicator_style(style)
    }

    /// 立即探测前台全屏并同步指定显示器抑制状态。
    pub fn refresh_fullscreen_guard(&self) {
        self.host.refresh_fullscreen_guard();
    }

    /// 将状态机输入送入原生宿主执行，返回本次输出事件（同时分发给 sink）。
    pub fn input(&self, input: PanelInput) -> Result<Vec<PanelOutput>, String> {
        self.host.run_panel_input(input)
    }

    /// 当前状态快照与实际置顶层。
    pub fn snapshot(&self) -> PanelSnapshot {
        self.host.snapshot()
    }

    /// 设置事件通道；None 表示停止通道分发。
    pub fn set_event_sender(&self, sender: Option<Sender<PanelOutput>>) {
        self.host.set_event_sender(sender);
    }

    /// 设置事件回调（UI 线程内调用，不阻塞）。
    pub fn set_event_callback(&self, callback: Option<Rc<dyn Fn(PanelOutput)>>) {
        self.host.set_event_callback(callback);
    }

    /// 补发有界通道满时暂存的事件。
    pub fn flush_events(&self) {
        self.host.flush_events();
    }

    /// 查询窗口当前是否可见。
    pub fn visible(&self) -> bool {
        self.host.visible()
    }

    /// 显示桌面后窗口可能仍带有 WS_VISIBLE，此时切换应恢复窗口。
    pub fn presented(&self) -> bool {
        self.host.presented()
    }

    /// 读取当前物理外框。
    pub fn window_outer(&self) -> Result<Rect, String> {
        self.host.window_outer()
    }

    /// 读取当前窗口所在显示器信息。
    pub fn current_monitor(&self) -> Result<MonitorInfo, String> {
        self.host.current_monitor()
    }

    /// 完全隐藏并撤销计时与指示线；保留停靠配置供下次显式唤出。
    pub fn hide(&self) -> Result<(), String> {
        let _ = self.host.run_panel_input(PanelInput::HardHide)?;
        if self.host.visible() {
            return Err("窗口隐藏后仍可见".to_owned());
        }
        Ok(())
    }

    /// 撤销计时器、解除子类化并销毁辅助指示线窗口；可重复调用。
    pub fn shutdown(&self) {
        self.host.shutdown_native();
    }
}

impl Drop for PanelWindow {
    fn drop(&mut self) {
        self.host.shutdown_native();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_changes_minimum_client_size() {
        assert_eq!(scaled_minimum(96, 0, 0, 11), Some((288, 338)));
        assert_eq!(scaled_minimum(96, 0, 0, 17), Some((445, 523)));
        assert_eq!(scaled_minimum(144, 14, 7, 13), Some((524, 607)));
    }

    #[test]
    fn 最小跟踪尺寸按dpi缩放并叠加实测边框() {
        assert_eq!(min_track_size(96, 14, 7), Some((354, 407)));
        assert_eq!(min_track_size(144, 14, 7), Some((524, 607)));
        assert_eq!(min_track_size(192, 14, 7), Some((694, 807)));
    }

    #[test]
    fn 最小跟踪尺寸非法输入返回空() {
        assert_eq!(min_track_size(0, 14, 7), None);
        assert_eq!(min_track_size(96, -1, 7), None);
        assert_eq!(min_track_size(96, 14, -1), None);
        assert_eq!(min_track_size(u32::MAX, 14, 7), None);
        // 无边框时仍按逻辑下限换算。
        assert_eq!(min_track_size(96, 0, 0), Some((340, 400)));
    }

    #[test]
    fn 非客户区边框计算与非法矩形() {
        let outer = RECT {
            left: 10,
            top: 20,
            right: 366,
            bottom: 587,
        };
        let client = RECT {
            left: 0,
            top: 0,
            right: 342,
            bottom: 560,
        };
        assert_eq!(frame_border(outer, client), Some((14, 7)));
        // 外框宽高非正、客户区宽高非正或边框为负均视为非法。
        let zero = RECT::default();
        assert_eq!(frame_border(zero, client), None);
        assert_eq!(frame_border(outer, zero), None);
        let too_wide_client = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 560,
        };
        assert_eq!(frame_border(outer, too_wide_client), None);
    }
}
