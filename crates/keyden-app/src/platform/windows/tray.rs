//! Win32 原生托盘图标适配。
//!
//! 仅在拥有该隐藏窗口的 GPUI 主 UI 线程调用；本模块不创建消息泵，
//! 窗口消息由宿主 UI 线程已有的消息循环分发。`Tray` 只销毁自己创建的
//! 图标、隐藏窗口与窗口类，绝不销毁 GPUI 窗口。

use std::cell::Cell;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::mem::size_of;

use async_channel::Sender;
use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, SetLastError, HINSTANCE, HWND, LPARAM, LRESULT, NO_ERROR, POINT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD,
    NIM_DELETE, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, LoadImageW, PostMessageW,
    RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow, SetWindowLongPtrW,
    TrackPopupMenu, UnregisterClassW, CREATESTRUCTW, GWLP_USERDATA, HICON, HMENU, IMAGE_ICON,
    LR_DEFAULTCOLOR, MF_SEPARATOR, MF_STRING, SM_CXSMICON, SM_CYSMICON, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WM_APP, WM_HOTKEY, WM_LBUTTONUP, WM_NCCREATE, WM_NCDESTROY, WM_NULL,
    WM_RBUTTONUP, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};

use super::panel::InteractionProtection;
use super::placement::Rect;

/// 托盘隐藏窗口类名。
const CLASS_NAME: &str = "KeydenGpuiTray";
/// 托盘提示文本。
const TIP: &str = "keyden";
/// 托盘图标 ID。
const TRAY_ICON_ID: u32 = 1;
/// 托盘回调消息，使用应用私有消息范围。
const TRAY_CALLBACK_MESSAGE: u32 = WM_APP + 1;

/// 原生菜单命令 ID，使用正整数避免与 0（取消/失败）混淆。
const MENU_SHOW: usize = 1;
const MENU_ADD: usize = 2;
const MENU_SETTINGS: usize = 3;
const MENU_QUIT: usize = 4;

/// 托盘向 GPUI 层投递的事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// 左键释放：切换面板显隐。
    Toggle,
    /// 最小化、关闭或失焦，只负责收起。
    Hide,
    /// 右键菜单：显示面板。
    Show,
    /// 右键菜单：添加账户。
    Add,
    /// 右键菜单：设置。
    Settings,
    /// 右键菜单：退出。
    Quit,
    /// 全局热键 ID，由上层判断是否属于当前注册。
    Hotkey(i32),
    LanguageChanged(bool),
    Resize,
    SetHotkey {
        enabled: bool,
        accel: String,
    },
    /// 原生菜单打开或关闭，供上层做失焦保护。
    Menu(bool),
    /// 托盘运行期错误。
    Error(String),
    /// 面板图钉事件：由面板事件订阅转发，运行时调用原生层级切换。
    ToggleWindowPin,
    /// 设置页恢复默认窗口位置：由面板事件订阅转发的内部动作。
    ResetWindowPosition,
    /// 面板窗口激活状态变化：由界面激活观察转发。
    PanelFocus(bool),
    /// 面板交互保护状态更新：由界面变化驱动。
    PanelProtection(InteractionProtection),
    /// 普通失焦复查携带可见周期，供运行时在消费动作时复核。
    AutoHide(u64),
}

/// 窗口过程通过 `GWLP_USERDATA` 借用的会话状态。
///
/// 可变字段使用 `Cell`，窗口过程只通过共享引用访问，避免在可能重入的
/// 系统调用期间持有 `&mut State`。
struct State {
    tx: Sender<Action>,
    zh: Cell<bool>,
    hicon: HICON,
    taskbar_created: u32,
    added: Cell<bool>,
}

/// 原生托盘图标持有者；仅限创建它的 UI 线程使用，不创建消息泵。
///
/// 内部持有稳定的 `Box<State>`，窗口过程通过 `GWLP_USERDATA` 绑定其指针，
/// 生命周期覆盖窗口的全部回调。销毁时只处理本类型创建的资源，不触碰 GPUI 窗口。
pub struct Tray {
    hwnd: HWND,
    hinstance: HINSTANCE,
    state: Box<State>,
    cached_rect: Option<Rect>,
    // 原始 HWND 与线程绑定，禁止跨线程发送或共享。
    _not_send_sync: PhantomData<*mut ()>,
}

impl Tray {
    /// 在当前 GPUI 主 UI 线程创建隐藏托盘窗口并注册图标。
    ///
    /// 必须在将成为 GPUI 主 UI 线程的线程调用；本方法不创建消息泵，
    /// 窗口消息由宿主已有的消息循环分发。任一步骤失败时先清理已创建的资源，
    /// 再向调用方返回错误。
    pub fn new(tx: Sender<Action>, zh: bool) -> Result<Self, String> {
        // SAFETY: GetModuleHandleW 传入空指针时只返回当前进程模块句柄。
        let module = unsafe { GetModuleHandleW(PCWSTR::null()) }
            .map_err(|err| format!("获取当前模块句柄失败：{err}"))?;
        let hinstance: HINSTANCE = module.into();

        let hicon = load_tray_icon(hinstance)?;

        let taskbar_name = wide("TaskbarCreated");
        // SAFETY: taskbar_name 为以 0 结尾的 UTF-16 缓冲区，生命周期覆盖调用。
        let taskbar_created = unsafe { RegisterWindowMessageW(PCWSTR(taskbar_name.as_ptr())) };
        if taskbar_created == 0 {
            // SAFETY: 紧邻失败调用读取线程错误码。
            let code = unsafe { GetLastError() };
            destroy_owned_icon(hicon);
            return Err(format!("注册 TaskbarCreated 消息失败，错误码 {}", code.0));
        }

        let class_wide = wide(CLASS_NAME);
        let window_class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_wide.as_ptr()),
            ..Default::default()
        };
        // SAFETY: window_class 已设置 cbSize 且类名缓冲区在调用期间有效；
        // 注册失败时由调用方清理图标后返回错误。
        if unsafe { RegisterClassExW(&window_class) } == 0 {
            // SAFETY: 紧邻失败调用读取线程错误码。
            let code = unsafe { GetLastError() };
            destroy_owned_icon(hicon);
            return Err(format!(
                "注册托盘窗口类 {CLASS_NAME} 失败，错误码 {}",
                code.0
            ));
        }

        let state = Box::new(State {
            tx,
            zh: Cell::new(zh),
            hicon,
            taskbar_created,
            added: Cell::new(false),
        });
        // 指向 Box 堆内存，移动 Tray 不会改变该地址。
        let state_ptr = (&*state) as *const State;

        let title_wide = wide("keyden");
        // SAFETY: 类已注册；state_ptr 指向在窗口生命周期内保活的 Box<State>。
        // 以 WS_EX_TOOLWINDOW + WS_POPUP 创建顶层隐藏工具窗口，不加入 GPUI 窗口体系。
        let hwnd = match unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                PCWSTR(class_wide.as_ptr()),
                PCWSTR(title_wide.as_ptr()),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                Some(state_ptr as *const c_void),
            )
        } {
            Ok(hwnd) => hwnd,
            Err(err) => {
                // SAFETY: 窗口创建失败，没有窗口使用该类；按逆序清理已注册资源。
                let _ = unsafe { UnregisterClassW(PCWSTR(class_wide.as_ptr()), Some(hinstance)) };
                destroy_owned_icon(hicon);
                return Err(format!("创建托盘隐藏窗口失败：{err}"));
            }
        };

        let tray = Self {
            hwnd,
            hinstance,
            state,
            cached_rect: None,
            _not_send_sync: PhantomData,
        };

        let data = notify_data(hwnd, hicon);
        // SAFETY: hwnd 是刚创建的自有隐藏窗口，hicon 有效；在拥有 hwnd 的 UI 线程注册图标。
        if !unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
            // SAFETY: 紧邻失败调用读取线程错误码。
            let code = unsafe { GetLastError() };
            // Drop 负责先 NIM_DELETE，再销毁图标、窗口和窗口类。
            drop(tray);
            return Err(format!("注册托盘图标失败，错误码 {}", code.0));
        }
        tray.state.added.set(true);
        Ok(tray)
    }

    /// 返回由本托盘创建的隐藏窗口句柄；仅可在创建它的 UI 线程使用。
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 查询托盘图标矩形并缓存最近一次有效值。
    ///
    /// 仅接受宽高均为正的矩形；查询失败或结果无效时返回缓存值，
    /// 从未取得有效矩形时返回 `None`。
    pub fn icon_rect(&mut self) -> Option<Rect> {
        let identifier = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            guidItem: GUID::zeroed(),
        };
        // SAFETY: identifier 描述本 Tray 已注册的图标（ID=1），在拥有 hwnd 的 UI 线程调用。
        if let Ok(rect) = unsafe { Shell_NotifyIconGetRect(&identifier) } {
            if rect.right > rect.left && rect.bottom > rect.top {
                self.cached_rect = Some(Rect {
                    left: rect.left,
                    top: rect.top,
                    right: rect.right,
                    bottom: rect.bottom,
                });
            }
        }
        self.cached_rect
    }

    /// 切换托盘原生菜单语言；菜单在下次右击时按当前语言构建。
    pub fn set_language(&self, zh: bool) {
        self.state.zh.set(zh);
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let hwnd = self.hwnd;
        // 销毁流程可能同步重入窗口过程，先在 NIM_DELETE 前解除 GWLP_USERDATA 绑定，
        // 避免重入回调访问正在析构的 State；清零合法旧值需按错误码区分失败。
        if !hwnd.0.is_null() {
            // SAFETY: hwnd 为本 Tray 创建的隐藏窗口；SetLastError/GetLastError 只访问线程状态。
            let unbind_error = unsafe {
                SetLastError(NO_ERROR);
                let previous = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if previous == 0 {
                    let code = GetLastError();
                    (code != NO_ERROR).then_some(code)
                } else {
                    None
                }
            };
            if let Some(code) = unbind_error {
                eprintln!("keyden: 解除托盘窗口用户数据绑定失败，错误码 {}", code.0);
            }
        }
        let hicon = self.state.hicon;
        let was_added = self.state.added.get();
        let data = notify_data(hwnd, hicon);
        // SAFETY: hwnd 为本 Tray 创建的隐藏窗口，当前处于 UI 线程销毁流程；
        // 已解除 GWLP_USERDATA 绑定，先移除系统托盘图标，再销毁自有资源。
        if !unsafe { Shell_NotifyIconW(NIM_DELETE, &data) }.as_bool() && was_added {
            // SAFETY: 紧邻失败调用读取线程错误码。
            let code = unsafe { GetLastError() };
            eprintln!("keyden: 移除托盘图标失败，错误码 {}", code.0);
        }

        // 先移除图标，再依次销毁自有图标、隐藏窗口和窗口类；不触碰 GPUI 窗口。
        destroy_owned_icon(hicon);
        if !hwnd.0.is_null() {
            // SAFETY: hwnd 由本 Tray 的 CreateWindowExW 创建，绝非 GPUI 窗口；
            // 销毁会同步触发 WM_NCDESTROY，窗口过程只清除 GWLP_USERDATA。
            if let Err(err) = unsafe { DestroyWindow(hwnd) } {
                eprintln!("keyden: 销毁托盘隐藏窗口失败：{err}");
            }
        }
        let class_wide = wide(CLASS_NAME);
        // SAFETY: 窗口已销毁；类名与注册时一致，hinstance 为注册时使用的模块句柄。
        if let Err(err) =
            unsafe { UnregisterClassW(PCWSTR(class_wide.as_ptr()), Some(self.hinstance)) }
        {
            eprintln!("keyden: 注销托盘窗口类失败：{err}");
        }
    }
}

/// 窗口过程。
///
/// # Safety
/// 仅由 Windows 在拥有该窗口的 UI 线程调用；`GWLP_USERDATA` 中保存的指针
/// 必须是 `Tray::new` 分配的稳定 `Box<State>` 且生命周期覆盖全部窗口回调。
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        // SAFETY: WM_NCCREATE 的 lparam 指向系统提供的 CREATESTRUCTW，调用期间有效。
        let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        let state_ptr = create.lpCreateParams as *const State;
        if state_ptr.is_null() {
            return LRESULT(0);
        }
        // SAFETY: hwnd 为正在创建的有效窗口句柄；state_ptr 指向 Tray::new 保活的 Box<State>。
        unsafe {
            SetLastError(NO_ERROR);
            let previous = SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            if previous == 0 {
                let code = GetLastError();
                if code != NO_ERROR {
                    return LRESULT(0);
                }
            }
        }
        // SAFETY: 参数来自窗口过程，交由系统默认处理 WM_NCCREATE。
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    if msg == WM_NCDESTROY {
        // SAFETY: hwnd 有效；只清除用户数据绑定，不访问 State，避免销毁阶段悬垂借用。
        unsafe {
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        // SAFETY: 参数来自窗口过程，交由系统默认处理。
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    // SAFETY: 读取本窗口绑定指针；未绑定或已清除时为空指针。
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const State;
    if state_ptr.is_null() {
        // SAFETY: 无状态绑定，直接交由系统默认处理。
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    if msg == TRAY_CALLBACK_MESSAGE {
        // 旧式 NOTIFYICON 回调中 lparam 低位为鼠标消息；屏蔽高位以兼容不同回调格式。
        let event = (lparam.0 as u32) & 0xFFFF;
        match event {
            WM_LBUTTONUP => {
                // SAFETY: state_ptr 指向存活的稳定 Box<State>；仅在本 UI 线程短暂借用。
                let tx = unsafe { &*state_ptr }.tx.clone();
                let _ = tx.try_send(Action::Toggle);
            }
            WM_RBUTTONUP => {
                // 先复制菜单所需数据并结束借用；模态菜单循环期间不持有 State 引用。
                // SAFETY: state_ptr 指向存活的稳定 Box<State>；仅在本 UI 线程短暂借用。
                let (tx, zh) = {
                    let state = unsafe { &*state_ptr };
                    (state.tx.clone(), state.zh.get())
                };
                show_context_menu(hwnd, tx, zh);
            }
            _ => {}
        }
        return LRESULT(0);
    }

    if msg == WM_HOTKEY {
        // SAFETY: state_ptr 指向存活的稳定 Box<State>；仅在本 UI 线程短暂借用。
        let tx = unsafe { &*state_ptr }.tx.clone();
        // 将原始热键 ID 交给上层判断是否属于当前注册。
        let _ = tx.try_send(Action::Hotkey(wparam.0 as i32));
        return LRESULT(0);
    }

    // SAFETY: state_ptr 指向存活的稳定 Box<State>；仅读取并复制字段。
    let taskbar_created = unsafe { &*state_ptr }.taskbar_created;
    if taskbar_created != 0 && msg == taskbar_created {
        // 先复制重注册所需数据并结束借用，避免系统调用期间持有 State 引用。
        // SAFETY: state_ptr 指向存活的稳定 Box<State>；仅在本 UI 线程短暂借用。
        let (tx, hicon) = {
            let state = unsafe { &*state_ptr };
            (state.tx.clone(), state.hicon)
        };
        let data = notify_data(hwnd, hicon);
        // SAFETY: hwnd 为本 Tray 的有效隐藏窗口，hicon 由 State 持有且尚未销毁；
        // 在 UI 线程重新向系统托盘注册图标。
        let added_ok = unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool();
        let error_code = if added_ok {
            None
        } else {
            // SAFETY: 紧邻失败调用读取线程错误码。
            Some(unsafe { GetLastError() })
        };
        // Shell_NotifyIconW 可能重入窗口过程，严禁再解引用原 state_ptr；
        // 重新读取 GWLP_USERDATA，仅在非空且指针与原始绑定相同时更新 added。
        // SAFETY: GetWindowLongPtrW 仅读取本窗口的用户数据值。
        let current_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const State;
        if !current_ptr.is_null() && current_ptr == state_ptr {
            // SAFETY: current_ptr 来自重新读取且与初始绑定相同，仍指向存活的稳定 Box<State>；
            // 仅在本 UI 线程更新标志。
            unsafe { &*current_ptr }.added.set(added_ok);
        }
        if let Some(code) = error_code {
            // 使用调用前克隆的 tx 投递错误，避免重入后再次访问窗口状态。
            let _ = tx.try_send(Action::Error(format!(
                "TaskbarCreated 恢复托盘图标失败，错误码 {}",
                code.0
            )));
        }
        return LRESULT(0);
    }

    // SAFETY: 其余消息交由系统默认处理。
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 加载当前进程资源 ID 1 的图标；不共享句柄，销毁由调用方负责。
fn load_tray_icon(hinstance: HINSTANCE) -> Result<HICON, String> {
    // SAFETY: GetSystemMetrics 只读取系统度量，不涉及指针。
    let (cx, cy) = unsafe { (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)) };
    // SAFETY: hinstance 为当前进程模块句柄；PCWSTR(1) 是 MAKEINTRESOURCEW 约定；
    // 未使用 LR_SHARED，返回的图标句柄由调用方通过 DestroyIcon 释放。
    let raw = unsafe {
        LoadImageW(
            Some(hinstance),
            PCWSTR(1 as *const u16),
            IMAGE_ICON,
            cx,
            cy,
            LR_DEFAULTCOLOR,
        )
    }
    .map_err(|err| format!("加载托盘图标资源失败：{err}"))?;
    Ok(HICON(raw.0))
}

/// 销毁本模块加载的自有图标。
fn destroy_owned_icon(hicon: HICON) {
    if hicon.is_invalid() {
        return;
    }
    // SAFETY: hicon 由 LoadImageW 以非共享方式加载，当前仅由本模块拥有且尚未销毁。
    if let Err(err) = unsafe { DestroyIcon(hicon) } {
        eprintln!("keyden: 销毁托盘图标失败：{err}");
    }
}

/// 构造 Shell_NotifyIconW 所需的图标数据，提示文本固定为 keyden。
fn notify_data(hwnd: HWND, hicon: HICON) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: TRAY_CALLBACK_MESSAGE,
        hIcon: hicon,
        ..Default::default()
    };
    // Default 已保证缓冲区其余位置为 0，写入 keyden 后仍有终止空字符。
    for (slot, unit) in data.szTip.iter_mut().zip(TIP.encode_utf16()) {
        *slot = unit;
    }
    data
}

/// 处理右键菜单：原生菜单按当前语言构建，模态期间投递 Menu(true/false)。
fn show_context_menu(hwnd: HWND, tx: Sender<Action>, zh: bool) {
    // SAFETY: CreatePopupMenu 不接收指针参数，返回新建弹出菜单或错误。
    let menu = match unsafe { CreatePopupMenu() } {
        Ok(menu) => menu,
        Err(err) => {
            eprintln!("keyden: 创建托盘菜单失败：{err}");
            return;
        }
    };

    let labels = if zh {
        ["显示面板", "添加账户", "设置", "退出 keyden"]
    } else {
        ["Show Panel", "Add Account", "Settings", "Quit keyden"]
    };
    let build = (|| -> Result<(), String> {
        append_menu_item(menu, MENU_SHOW, labels[0])?;
        append_menu_item(menu, MENU_ADD, labels[1])?;
        append_menu_item(menu, MENU_SETTINGS, labels[2])?;
        append_menu_separator(menu)?;
        append_menu_item(menu, MENU_QUIT, labels[3])?;
        Ok(())
    })();
    if let Err(err) = build {
        eprintln!("keyden: 构建托盘菜单失败：{err}");
        // SAFETY: menu 由 CreatePopupMenu 创建且尚未销毁。
        if let Err(err) = unsafe { DestroyMenu(menu) } {
            eprintln!("keyden: 销毁托盘菜单失败：{err}");
        }
        return;
    }

    // 菜单进入模态循环前通知上层，供面板做失焦保护。
    let _ = tx.try_send(Action::Menu(true));
    // SAFETY: hwnd 为本 Tray 的有效隐藏窗口；只尝试设为前台，不销毁任何窗口。
    let _ = unsafe { SetForegroundWindow(hwnd) };

    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: point 为有效的栈变量指针；仅在 UI 线程查询光标位置。
    let command = match unsafe { GetCursorPos(&mut point) } {
        Ok(()) => {
            // SAFETY: menu 有效，hwnd 为本 Tray 窗口且生命周期覆盖调用；
            // TrackPopupMenu 会运行模态消息循环，调用前已结束对 State 的借用，
            // 仅使用本地复制的 tx/zh，不跨重入持有可变引用。
            let selected = unsafe {
                TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    point.x,
                    point.y,
                    None,
                    hwnd,
                    None,
                )
            };
            // SAFETY: hwnd 有效；菜单关闭后投递 WM_NULL 以清除菜单残留状态。
            let _ = unsafe { PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0)) };
            selected.0 as usize
        }
        Err(err) => {
            eprintln!("keyden: 获取光标位置失败：{err}");
            0
        }
    };

    // 菜单模态循环已结束，复位失焦保护状态。
    let _ = tx.try_send(Action::Menu(false));
    // SAFETY: menu 由 CreatePopupMenu 创建且尚未销毁。
    if let Err(err) = unsafe { DestroyMenu(menu) } {
        eprintln!("keyden: 销毁托盘菜单失败：{err}");
    }

    // 仅在用户实际选择菜单项时投递动作。
    let action = match command {
        MENU_SHOW => Some(Action::Show),
        MENU_ADD => Some(Action::Add),
        MENU_SETTINGS => Some(Action::Settings),
        MENU_QUIT => Some(Action::Quit),
        _ => None,
    };
    if let Some(action) = action {
        let _ = tx.try_send(action);
    }
}

/// 向原生弹出菜单追加普通命令项。
fn append_menu_item(menu: HMENU, command: usize, label: &str) -> Result<(), String> {
    let label_wide = wide(label);
    // SAFETY: menu 由 CreatePopupMenu 创建且有效；label_wide 为以 0 结尾的 UTF-16
    // 缓冲区，生命周期覆盖 AppendMenuW 调用。
    unsafe { AppendMenuW(menu, MF_STRING, command, PCWSTR(label_wide.as_ptr())) }
        .map_err(|err| format!("追加托盘菜单项失败：{err}"))
}

/// 向原生弹出菜单追加分隔线。
fn append_menu_separator(menu: HMENU) -> Result<(), String> {
    // SAFETY: menu 有效；MF_SEPARATOR 不读取文本指针，传空指针。
    unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) }
        .map_err(|err| format!("追加托盘菜单分隔符失败：{err}"))
}

/// 转为带空终止符的 UTF-16 缓冲区。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
