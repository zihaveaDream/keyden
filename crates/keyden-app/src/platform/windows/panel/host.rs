//! 面板原生宿主：Win32 子类、指示线辅助窗口、计时器与状态机执行器。
//!
//! 所有 Win32 调用集中在 UI 线程；子类回调只做轻量观察并通过自定义消息
//! 排空状态输入，不在持有 RefCell 借用时调用可能重入的消息 API。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::mem::size_of;
use std::rc::{Rc, Weak};
use std::time::Instant;

use async_channel::Sender;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateRectRgn, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, EndPaint,
    FillRect, InvalidateRect, MonitorFromPoint, ScreenToClient, SetDIBitsToDevice, SetWindowRgn,
    UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HGDIOBJ,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT,
};
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetClientRect, GetCursorPos, IsIconic, IsWindow,
    IsWindowVisible, KillTimer, PostMessageW, SetForegroundWindow, SetLayeredWindowAttributes,
    SetTimer, SetWindowPos, ShowWindow, GWL_EXSTYLE, GWL_STYLE, HTCLIENT, HTTRANSPARENT,
    HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, LWA_ALPHA, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOWNOACTIVATE,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_CAPTURECHANGED, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_ENTERSIZEMOVE, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_MOVING, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_NCMOUSELEAVE,
    WM_NCMOUSEMOVE, WM_NCRBUTTONDOWN, WM_PAINT, WM_PRINTCLIENT, WM_SIZING, WM_TIMER, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use super::event::{EventSink, EVENT_PENDING_LIMIT};
use super::geometry;
use super::native;
use super::state::PanelStateMachine;
use super::types::{
    DockEdge, DockTarget, FrameReport, IndicatorLayout, IndicatorStyle, InteractionProtection,
    MonitorId, MonitorInfo, PanelInput, PanelOutput, PanelSnapshot, PanelTimer, PinReport,
    ShowActivation, ShowReport, Visibility,
};
use crate::platform::windows::placement::{place, Rect};

/// 指示线窗口子类标识。
const INDICATOR_SUBCLASS_ID: usize = 2;
/// 面板自定义排空消息，位于 WM_APP..0xBFFF 区间。
const WM_PANEL_DISPATCH: u32 = 0x8000 + 0x4B;
/// WM_MOUSELEAVE（windowing 绑定位于未启用 feature 的 Controls 模块）。
const WM_MOUSELEAVE: u32 = 0x02A3;
/// 计时器每次布防分配唯一身份 ID 的起点与范围；旧 WM_TIMER 因身份不匹配被忽略。
const TIMER_ID_BASE: usize = 0x4B01;
const TIMER_ID_LIMIT: usize = 0x10000;
/// 宿主原生输入队列上限；关键输入优先保留，冗余指针/探测输入合并。
const HOST_PENDING_LIMIT: usize = 256;
/// 单次运行时输入队列上限，防止异常重入导致无限排空。
const MAX_PROCESS_STEPS: usize = 4096;

fn timer_from_index(index: usize) -> PanelTimer {
    match index {
        0 => PanelTimer::HoverReveal,
        1 => PanelTimer::LeaveCollapse,
        2 => PanelTimer::Animation,
        _ => PanelTimer::FullscreenGuard,
    }
}

fn allocate_timer_id(next: &mut usize, active: &[Option<usize>; 4]) -> usize {
    for _ in 0..TIMER_ID_LIMIT {
        let candidate = *next;
        *next = if candidate + 1 >= TIMER_ID_BASE + TIMER_ID_LIMIT {
            TIMER_ID_BASE
        } else {
            candidate + 1
        };
        if !active.iter().any(|armed| *armed == Some(candidate)) {
            return candidate;
        }
    }
    let mut candidate = TIMER_ID_BASE;
    while active.iter().any(|armed| *armed == Some(candidate)) {
        candidate += 1;
    }
    candidate
}

fn find_active_timer(active: &[Option<usize>; 4], id: usize) -> Option<PanelTimer> {
    active
        .iter()
        .position(|armed| *armed == Some(id))
        .map(timer_from_index)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelTrackingKind {
    None,
    Client,
    NonClient,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelPointerEdge {
    Enter,
    Leave,
}

/// 主窗指针进出边沿：只有真实状态变化才产生一次投递，重复消息被去重。
fn panel_pointer_edge(was_inside: bool, is_inside: bool) -> Option<PanelPointerEdge> {
    match (was_inside, is_inside) {
        (false, true) => Some(PanelPointerEdge::Enter),
        (true, false) => Some(PanelPointerEdge::Leave),
        _ => None,
    }
}

fn is_panel_pointer_host_input(input: &HostInput) -> bool {
    matches!(
        input,
        HostInput::SyncPanelPointer
            | HostInput::Panel(PanelInput::PanelPointerEnter | PanelInput::PanelPointerLeave)
    )
}

fn is_indicator_pointer_host_input(input: &HostInput) -> bool {
    matches!(
        input,
        HostInput::Panel(PanelInput::PointerEnter | PanelInput::PointerLeave)
    )
}

fn purge_queued_inputs(queue: &mut VecDeque<HostInput>, predicate: fn(&HostInput) -> bool) {
    queue.retain(|input| !predicate(input));
}

fn lparam_point(lparam: LPARAM) -> POINT {
    let raw = lparam.0 as u64;
    let x = (raw & 0xffff) as u16 as i16 as i32;
    let y = ((raw >> 16) & 0xffff) as u16 as i16 as i32;
    POINT { x, y }
}

fn cursor_in_rect(rect: Rect) -> bool {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: 仅读取当前光标屏幕坐标。
    if unsafe { GetCursorPos(&mut point) }.is_err() {
        return false;
    }
    point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
}

#[derive(Clone, Debug)]
enum HostInput {
    Panel(PanelInput),
    MoveResize(bool),
    Environment {
        outer: Rect,
        monitor: Option<MonitorInfo>,
    },
    ProbeFullscreen,
    /// 按当前鼠标位置与最终窗口外框同步主窗指针基准（显示/滑出完成/停靠移动结束）。
    SyncPanelPointer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostCoalesceKey {
    ProbeFullscreen,
    Environment,
    TargetOuter,
    IndicatorPointer,
    PanelPointer,
    IndicatorStyle,
    SyncPanelPointer,
}

fn host_coalesce_key(input: &HostInput) -> Option<HostCoalesceKey> {
    match input {
        HostInput::ProbeFullscreen => Some(HostCoalesceKey::ProbeFullscreen),
        HostInput::SyncPanelPointer => Some(HostCoalesceKey::SyncPanelPointer),
        HostInput::Environment { .. } => Some(HostCoalesceKey::Environment),
        HostInput::MoveResize(_) => None,
        HostInput::Panel(input) => match input {
            PanelInput::PointerEnter | PanelInput::PointerLeave => {
                Some(HostCoalesceKey::IndicatorPointer)
            }
            PanelInput::PanelPointerEnter | PanelInput::PanelPointerLeave => {
                Some(HostCoalesceKey::PanelPointer)
            }
            PanelInput::SetTargetOuter { .. } => Some(HostCoalesceKey::TargetOuter),
            PanelInput::SyncEnvironment { .. } => Some(HostCoalesceKey::Environment),
            PanelInput::SetIndicatorThickness { .. } => Some(HostCoalesceKey::IndicatorStyle),
            _ => None,
        },
    }
}

/// 有界入队：同键冗余输入原位合并；达到上限优先淘汰冗余项，关键移动/显隐
/// 输入不被静默丢弃，确实需要淘汰关键项或丢弃冗余项时返回 true 触发溢出报错。
fn enqueue_bounded_input(pending: &mut VecDeque<HostInput>, input: HostInput) -> bool {
    let key = host_coalesce_key(&input);
    if let Some(key) = key {
        if let Some(index) = pending
            .iter()
            .rposition(|queued| host_coalesce_key(queued) == Some(key))
        {
            if index + 1 == pending.len() {
                pending[index] = input;
            } else {
                pending.remove(index);
                pending.push_back(input);
            }
            return false;
        }
    }
    if pending.len() < HOST_PENDING_LIMIT {
        pending.push_back(input);
        return false;
    }
    if let Some(index) = pending
        .iter()
        .position(|queued| host_coalesce_key(queued).is_some())
    {
        pending.remove(index);
        pending.push_back(input);
        return true;
    }
    if key.is_some() {
        return true;
    }
    pending.pop_front();
    pending.push_back(input);
    true
}

/// 卸载子类或销毁窗口成功任一条件后即可释放注册表所有权；两者均失败时保留
/// 注册表条目，让残存回调通过 HWND 查找到仍然存活的宿主，直到窗口真正销毁。
fn should_unregister_after_teardown(subclass_removed: bool, destroy_succeeded: bool) -> bool {
    subclass_removed || destroy_succeeded
}

struct OwnedRegistry<T> {
    entries: HashMap<isize, Rc<T>>,
}

impl<T> OwnedRegistry<T> {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    fn insert(&mut self, key: isize, value: Rc<T>) -> Option<Rc<T>> {
        self.entries.insert(key, value)
    }

    fn remove(&mut self, key: isize) -> Option<Rc<T>> {
        self.entries.remove(&key)
    }

    fn get(&self, key: isize) -> Option<Rc<T>> {
        self.entries.get(&key).cloned()
    }
}

thread_local! {
    static PANEL_HOSTS: RefCell<OwnedRegistry<HostState>> = RefCell::new(OwnedRegistry::new());
}

fn hwnd_key(hwnd: HWND) -> isize {
    hwnd.0 as isize
}

fn register_host(hwnd: HWND, host: Rc<HostState>) -> Option<Rc<HostState>> {
    PANEL_HOSTS.with(|registry| registry.borrow_mut().insert(hwnd_key(hwnd), host))
}

fn unregister_host(hwnd: HWND) -> Option<Rc<HostState>> {
    PANEL_HOSTS.with(|registry| registry.borrow_mut().remove(hwnd_key(hwnd)))
}

fn lookup_host(hwnd: HWND) -> Option<Rc<HostState>> {
    PANEL_HOSTS.with(|registry| registry.borrow().get(hwnd_key(hwnd)))
}

fn destroy_owned_subclass_window(
    hwnd: HWND,
    proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM, usize, usize) -> LRESULT,
    subclass_id: usize,
) {
    if hwnd.is_invalid() {
        unregister_host(hwnd);
        return;
    }
    // SAFETY: 仅检查辅助窗口有效性。
    let alive = unsafe { IsWindow(Some(hwnd)) }.as_bool();
    if !alive {
        unregister_host(hwnd);
        return;
    }
    // SAFETY: 先尝试摘除子类，再销毁自拥有的辅助窗口；失败时保留注册表 Rc 所有权。
    let removed = unsafe { RemoveWindowSubclass(hwnd, Some(proc), subclass_id) }.as_bool();
    let destroyed = unsafe { DestroyWindow(hwnd) }.is_ok();
    if should_unregister_after_teardown(removed, destroyed) {
        unregister_host(hwnd);
    }
}

struct HostInner {
    clock: Instant,
    state: PanelStateMachine,
    indicator_hwnd: Option<HWND>,
    indicator_layout: Option<IndicatorLayout>,
    indicator_style: IndicatorStyle,
    indicator_hovered: bool,
    destroyed: bool,
    shutdown: bool,
    pending: VecDeque<HostInput>,
    dispatch_posted: bool,
    app_protection: InteractionProtection,
    native_move_resize: bool,
    timer_generations: [Option<u64>; 4],
    timer_armed_ids: [Option<usize>; 4],
    next_timer_id: usize,
    pending_overflow: bool,
    pending_client_correction: Option<Rect>,
    last_fullscreen_monitor: Option<MonitorId>,
    last_show_report: Option<Result<ShowReport, String>>,
    last_error: Option<String>,
}

impl HostInner {
    fn new() -> Self {
        Self {
            clock: Instant::now(),
            state: PanelStateMachine::new(),
            indicator_hwnd: None,
            indicator_layout: None,
            indicator_style: IndicatorStyle::default(),
            indicator_hovered: false,
            destroyed: false,
            shutdown: false,
            pending: VecDeque::new(),
            dispatch_posted: false,
            app_protection: InteractionProtection::default(),
            native_move_resize: false,
            timer_generations: [None; 4],
            timer_armed_ids: [None; 4],
            next_timer_id: TIMER_ID_BASE,
            pending_overflow: false,
            pending_client_correction: None,
            last_fullscreen_monitor: None,
            last_show_report: None,
            last_error: None,
        }
    }

    fn now_ms(&self) -> u64 {
        self.clock.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }
}

struct ProgrammaticGuard<'a>(&'a Cell<u32>);

impl Drop for ProgrammaticGuard<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}

/// 面板原生宿主状态；由 PanelWindow 独占持有，所有方法仅限 UI 线程。
pub(super) struct HostState {
    hwnd: HWND,
    font: Cell<usize>,
    programmatic_depth: Cell<u32>,
    interactive: Cell<bool>,
    saw_moving: Cell<bool>,
    saw_sizing: Cell<bool>,
    initial_rect: Cell<Option<Rect>>,
    main_destroyed: Cell<bool>,
    indicator_pointer_inside: Cell<bool>,
    indicator_tracking: Cell<bool>,
    previewing: Cell<bool>,
    // 仅非激活贴边展开借用置顶层。图钉接管、收起或脱离停靠时结束。
    hover_raised: Cell<bool>,
    panel_pointer_inside: Cell<bool>,
    panel_tracking_kind: Cell<PanelTrackingKind>,
    self_ref: RefCell<Weak<HostState>>,
    sink: RefCell<EventSink>,
    inner: RefCell<HostInner>,
}

impl HostState {
    pub(super) fn new(
        hwnd: HWND,
        channel: Option<Sender<PanelOutput>>,
    ) -> Result<Rc<Self>, String> {
        if lookup_host(hwnd).is_some() {
            return Err("窗口已挂接面板宿主".to_owned());
        }
        let host = Rc::new(Self {
            hwnd,
            font: Cell::new(13),
            programmatic_depth: Cell::new(0),
            interactive: Cell::new(false),
            saw_moving: Cell::new(false),
            saw_sizing: Cell::new(false),
            initial_rect: Cell::new(None),
            main_destroyed: Cell::new(false),
            indicator_pointer_inside: Cell::new(false),
            indicator_tracking: Cell::new(false),
            previewing: Cell::new(false),
            hover_raised: Cell::new(false),
            panel_pointer_inside: Cell::new(false),
            panel_tracking_kind: Cell::new(PanelTrackingKind::None),
            self_ref: RefCell::new(Weak::new()),
            sink: RefCell::new(EventSink::new(channel)),
            inner: RefCell::new(HostInner::new()),
        });
        *host.self_ref.borrow_mut() = Rc::downgrade(&host);
        register_host(hwnd, host.clone());
        // SAFETY: 注册表持有宿主所有权，子类回调通过 HWND 查表而非裸指针。
        let installed = unsafe {
            SetWindowSubclass(hwnd, Some(panel_subclass_proc), super::PANEL_SUBCLASS_ID, 0)
        };
        if !installed.as_bool() {
            // SAFETY: 仅读取当前线程错误码。
            let code = unsafe { GetLastError() };
            unregister_host(hwnd);
            return Err(format!("SetWindowSubclass 失败，错误码 {}", code.0));
        }
        Ok(host)
    }

    pub(super) fn set_font(&self, font: u32) {
        self.font.set(font as usize);
    }

    fn programmatic(&self) -> ProgrammaticGuard<'_> {
        let depth = self.programmatic_depth.get();
        self.programmatic_depth.set(depth.saturating_add(1));
        ProgrammaticGuard(&self.programmatic_depth)
    }

    pub(super) fn is_destroyed(&self) -> bool {
        self.main_destroyed.get()
            || self
                .inner
                .try_borrow()
                .map(|inner| inner.destroyed || inner.shutdown)
                .unwrap_or(true)
    }

    pub(super) fn visible(&self) -> bool {
        // SAFETY: 仅查询窗口可见状态。
        unsafe { IsWindowVisible(self.hwnd) }.as_bool()
    }

    pub(super) fn presented(&self) -> bool {
        // SAFETY: 仅查询窗口最小化/可见状态。
        self.visible() && !unsafe { IsIconic(self.hwnd) }.as_bool()
    }

    pub(super) fn is_topmost(&self) -> bool {
        native::is_window_topmost(self.hwnd)
    }

    fn user_pinned(&self) -> bool {
        !self.hover_raised.get() && self.is_topmost()
    }

    pub(super) fn window_outer(&self) -> Result<Rect, String> {
        native::window_outer(self.hwnd)
    }

    pub(super) fn current_monitor(&self) -> Result<MonitorInfo, String> {
        native::capture_monitor_for_window(self.hwnd)
    }

    pub(super) fn set_event_sender(&self, sender: Option<Sender<PanelOutput>>) {
        self.sink.borrow_mut().set_channel(sender);
    }

    pub(super) fn set_event_callback(&self, callback: Option<Rc<dyn Fn(PanelOutput)>>) {
        self.sink.borrow_mut().set_callback(callback);
    }

    pub(super) fn flush_events(&self) {
        self.sink.borrow_mut().flush();
    }

    fn publish_outputs(&self, outputs: &[PanelOutput]) {
        for output in outputs {
            let callback = self.sink.borrow().callback();
            if let Some(callback) = &callback {
                callback(output.clone());
            }
            let overflowed = self.sink.borrow_mut().enqueue_channel(output.clone());
            if overflowed {
                if let Some(callback) = callback.or_else(|| self.sink.borrow().callback()) {
                    callback(PanelOutput::EventQueueOverflow {
                        limit: EVENT_PENDING_LIMIT,
                    });
                } else {
                    eprintln!("keyden: panel_event_queue_overflow");
                }
            }
        }
    }

    pub(super) fn snapshot(&self) -> PanelSnapshot {
        let pinned = self.user_pinned();
        let inner = self.inner.borrow();
        PanelSnapshot {
            visibility: inner.state.visibility(),
            settled_visibility: inner.state.settled_visibility(),
            pin_requested: inner.state.is_pinned(),
            pinned,
            dock: inner.state.dock().cloned(),
            current_outer: inner.state.current_outer(),
            indicator_visible: inner.state.indicator_visible(),
            fullscreen_suppressed: inner.state.fullscreen_suppressed(),
        }
    }

    fn enqueue_native(&self, input: HostInput) {
        if self.main_destroyed.get() {
            return;
        }
        let should_post = match self.inner.try_borrow_mut() {
            Ok(mut inner) => {
                if inner.destroyed || inner.shutdown {
                    return;
                }
                if enqueue_bounded_input(&mut inner.pending, input) {
                    inner.pending_overflow = true;
                }
                if inner.dispatch_posted {
                    false
                } else {
                    inner.dispatch_posted = true;
                    true
                }
            }
            Err(_) => return,
        };
        if should_post {
            // SAFETY: 向同一 UI 线程拥有的面板窗口投递自定义消息，不阻塞。
            let posted =
                unsafe { PostMessageW(Some(self.hwnd), WM_PANEL_DISPATCH, WPARAM(0), LPARAM(0)) };
            if posted.is_err() {
                if let Ok(mut inner) = self.inner.try_borrow_mut() {
                    inner.dispatch_posted = false;
                }
            }
        }
    }

    fn take_pending_inputs(&self) -> Vec<HostInput> {
        match self.inner.try_borrow_mut() {
            Ok(mut inner) => {
                inner.dispatch_posted = false;
                inner.pending.drain(..).collect()
            }
            Err(_) => Vec::new(),
        }
    }

    fn take_pending_overflow(&self) -> bool {
        match self.inner.try_borrow_mut() {
            Ok(mut inner) => {
                let overflowed = inner.pending_overflow;
                inner.pending_overflow = false;
                overflowed
            }
            Err(_) => false,
        }
    }

    fn process_native_pending(&self) {
        let mut guard = 0usize;
        loop {
            let pending = self.take_pending_inputs();
            if pending.is_empty() {
                break;
            }
            if let Err(err) = self.run_host_inputs(pending) {
                if let Ok(mut inner) = self.inner.try_borrow_mut() {
                    inner.last_error = Some(err);
                }
            }
            guard += 1;
            if guard >= 16 || self.main_destroyed.get() {
                break;
            }
        }
        // 处理期间若再次入队，补投递一次排空消息。
        let repost = match self.inner.try_borrow_mut() {
            Ok(mut inner) => {
                if !inner.pending.is_empty()
                    && !inner.dispatch_posted
                    && !inner.destroyed
                    && !inner.shutdown
                {
                    inner.dispatch_posted = true;
                    true
                } else {
                    false
                }
            }
            Err(_) => false,
        };
        if repost {
            let _ =
                unsafe { PostMessageW(Some(self.hwnd), WM_PANEL_DISPATCH, WPARAM(0), LPARAM(0)) };
        }
    }

    pub(super) fn run_panel_input(&self, input: PanelInput) -> Result<Vec<PanelOutput>, String> {
        if self.main_destroyed.get() {
            return Err("面板窗口已销毁".to_owned());
        }
        let sync_pointer_after = matches!(
            input,
            PanelInput::SetProtection(_) | PanelInput::SetPinned { .. }
        );
        let mut inputs = self.take_pending_inputs();
        inputs.push(HostInput::Panel(input));
        if sync_pointer_after {
            // 保护/置顶变化后重新核对实际光标与最终面板，保持移离回差。
            inputs.push(HostInput::SyncPanelPointer);
        }
        self.run_host_inputs(inputs)
    }

    fn run_host_inputs(&self, initial: Vec<HostInput>) -> Result<Vec<PanelOutput>, String> {
        let mut queue: VecDeque<HostInput> = initial.into_iter().collect();
        let mut all_outputs = Vec::new();
        if self.take_pending_overflow() {
            all_outputs.push(PanelOutput::EventQueueOverflow {
                limit: HOST_PENDING_LIMIT,
            });
        }
        let mut first_error: Option<String> = None;
        let mut shutdown_requested = false;
        let mut steps = 0usize;

        while let Some(item) = queue.pop_front() {
            steps += 1;
            if steps > MAX_PROCESS_STEPS {
                if first_error.is_none() {
                    first_error = Some("面板状态处理超过重入上限".to_owned());
                }
                break;
            }
            if self.main_destroyed.get() {
                if first_error.is_none() {
                    first_error = Some("面板窗口已销毁".to_owned());
                }
                break;
            }
            let outputs = match item {
                HostInput::ProbeFullscreen => {
                    let probe_inputs = self.probe_fullscreen_inputs();
                    for input in probe_inputs.into_iter().rev() {
                        queue.push_front(input);
                    }
                    continue;
                }
                HostInput::SyncPanelPointer => {
                    let desired = self.panel_pointer_desired_inside();
                    self.panel_pointer_inside.set(desired);
                    if desired {
                        self.arm_panel_tracking_for_cursor(self.hwnd);
                    } else {
                        self.panel_tracking_kind.set(PanelTrackingKind::None);
                    }
                    // 同态（如展开时初始 false→false）不重放边沿输入：展开完成、
                    // 停靠与保护锚点由状态机直接布防一次 300ms 计时，不重置已有截止时间。
                    let state_inside = match self.inner.try_borrow() {
                        Ok(inner) => inner.state.panel_pointer_inside(),
                        Err(_) => desired,
                    };
                    if let Some(edge) = panel_pointer_edge(state_inside, desired) {
                        let input = match edge {
                            PanelPointerEdge::Enter => PanelInput::PanelPointerEnter,
                            PanelPointerEdge::Leave => PanelInput::PanelPointerLeave,
                        };
                        queue.push_front(HostInput::Panel(input));
                    }
                    continue;
                }
                HostInput::MoveResize(active) => {
                    let mut inner = match self.inner.try_borrow_mut() {
                        Ok(inner) => inner,
                        Err(_) => {
                            if first_error.is_none() {
                                first_error = Some("面板状态重入冲突".to_owned());
                            }
                            break;
                        }
                    };
                    if inner.destroyed || inner.shutdown {
                        if first_error.is_none() {
                            first_error = Some("面板资源已释放".to_owned());
                        }
                        break;
                    }
                    inner.native_move_resize = active;
                    let mut effective = inner.app_protection;
                    effective.window_move_resize =
                        active || inner.app_protection.window_move_resize;
                    if effective == inner.state.protection() {
                        continue;
                    }
                    let now = inner.now_ms();
                    inner.state.input(now, PanelInput::SetProtection(effective))
                }
                HostInput::Environment { outer, monitor } => {
                    let mut inner = match self.inner.try_borrow_mut() {
                        Ok(inner) => inner,
                        Err(_) => {
                            if first_error.is_none() {
                                first_error = Some("面板状态重入冲突".to_owned());
                            }
                            break;
                        }
                    };
                    if inner.destroyed || inner.shutdown {
                        continue;
                    }
                    let now = inner.now_ms();
                    inner
                        .state
                        .input(now, PanelInput::SyncEnvironment { outer, monitor })
                }
                HostInput::Panel(input) => {
                    let is_shutdown = matches!(input, PanelInput::Shutdown);
                    let mut inner = match self.inner.try_borrow_mut() {
                        Ok(inner) => inner,
                        Err(_) => {
                            if first_error.is_none() {
                                first_error = Some("面板状态重入冲突".to_owned());
                            }
                            break;
                        }
                    };
                    if inner.destroyed || inner.shutdown {
                        if first_error.is_none() {
                            first_error = Some("面板资源已释放".to_owned());
                        }
                        break;
                    }
                    let now = inner.now_ms();
                    let outputs = inner.state.input(now, input);
                    if is_shutdown {
                        shutdown_requested = true;
                    }
                    outputs
                }
            };

            for output in &outputs {
                if let Err(err) = self.execute_output(output, &mut queue) {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
            all_outputs.extend(outputs);
            if shutdown_requested {
                break;
            }
        }

        if shutdown_requested {
            self.shutdown_native();
        }
        if !all_outputs.is_empty() {
            self.publish_outputs(&all_outputs);
        }
        if let Some(err) = first_error {
            Err(err)
        } else {
            Ok(all_outputs)
        }
    }

    fn execute_output(
        &self,
        output: &PanelOutput,
        queue: &mut VecDeque<HostInput>,
    ) -> Result<(), String> {
        match output {
            PanelOutput::RequestShow {
                activation, outer, ..
            } => {
                // 切换/显示前隐藏指示线并取消旧的指针边沿输入，避免两条路径相互触发。
                self.reset_indicator_pointer_tracking(Some(queue));
                self.hide_indicator_native();
                self.reset_panel_pointer_tracking(Some(queue));
                let report = self.raw_show(*outer, *activation)?;
                let outer_changed = {
                    let mut inner = self
                        .inner
                        .try_borrow_mut()
                        .map_err(|_| "面板状态重入冲突".to_owned())?;
                    inner.last_show_report = Some(Ok(report.clone()));
                    let changed = inner.state.current_outer() != Some(report.outer);
                    changed
                };
                if outer_changed {
                    queue.push_back(HostInput::Panel(PanelInput::SetTargetOuter {
                        outer: report.outer,
                    }));
                }
                // 显示后对当前鼠标是否在最终面板内做一次同步。
                queue.push_back(HostInput::SyncPanelPointer);
                Ok(())
            }
            PanelOutput::RequestHide { .. } => {
                self.reset_panel_pointer_tracking(Some(queue));
                self.reset_indicator_pointer_tracking(Some(queue));
                self.raw_hide()
            }
            PanelOutput::ApplyClip { rect } => self.raw_apply_clip(*rect),
            PanelOutput::ShowIndicator {
                layout, hovered, ..
            } => self.show_indicator_native(layout, *hovered),
            PanelOutput::HideIndicator { .. } => {
                self.reset_indicator_pointer_tracking(Some(queue));
                self.hide_indicator_native();
                Ok(())
            }
            PanelOutput::TransitionFinished { visibility } => {
                if *visibility == Visibility::Expanded {
                    // 悬停滑出/展开动画完成：按最终外框同步主窗指针。
                    queue.push_back(HostInput::SyncPanelPointer);
                    if self.hover_raised.get() {
                        self.ensure_layer(true)?;
                    }
                }
                Ok(())
            }
            PanelOutput::DockChanged { edge, .. } => {
                if edge.is_none() {
                    self.release_hover_layer()?;
                }
                // 停靠目标更新后重新核对最终面板与指针关系。
                queue.push_back(HostInput::SyncPanelPointer);
                Ok(())
            }
            PanelOutput::SetIndicatorHover { hovered } => {
                self.set_indicator_hover_native(*hovered);
                Ok(())
            }
            PanelOutput::StartTimer {
                timer,
                delay_ms,
                generation,
            } => self.start_timer_native(*timer, *delay_ms, *generation),
            PanelOutput::CancelTimer { timer } => {
                self.cancel_timer_native(*timer);
                Ok(())
            }
            PanelOutput::RequestFullscreenProbe { .. } => {
                queue.push_back(HostInput::ProbeFullscreen);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn raw_show(
        &self,
        target_outer: Option<Rect>,
        activation: ShowActivation,
    ) -> Result<ShowReport, String> {
        if self.main_destroyed.get() {
            return Err("面板窗口已销毁".to_owned());
        }
        let (pending_client, pin, docked, state_outer) = {
            let mut inner = self
                .inner
                .try_borrow_mut()
                .map_err(|_| "面板状态重入冲突".to_owned())?;
            if inner.destroyed || inner.shutdown {
                return Err("面板窗口已销毁".to_owned());
            }
            let pending = inner.pending_client_correction.take();
            let pinned = inner.state.is_pinned();
            let state_outer = inner
                .state
                .dock()
                .map(|dock| dock.outer)
                .or_else(|| inner.state.current_outer());
            (pending, pinned, inner.state.dock().is_some(), state_outer)
        };

        let current_outer = native::window_outer(self.hwnd).ok();
        let outer = target_outer
            .or(state_outer)
            .or(current_outer)
            .ok_or_else(|| "缺少面板目标外框".to_owned())?;
        if outer.right <= outer.left || outer.bottom <= outer.top {
            return Err(format!(
                "面板目标外框无效：{}x{}",
                outer.right - outer.left,
                outer.bottom - outer.top
            ));
        }

        // SAFETY: 仅查询最小化状态。
        let iconic = unsafe { IsIconic(self.hwnd) }.as_bool();
        if iconic {
            let _guard = self.programmatic();
            // ShowWindow 返回先前状态，不能据此判定失败。
            // SAFETY: hwnd 有效，按激活模式恢复/非激活显示。
            let _ = unsafe {
                ShowWindow(
                    self.hwnd,
                    if activation == ShowActivation::Activate {
                        SW_RESTORE
                    } else {
                        SW_SHOWNOACTIVATE
                    },
                )
            };
        }

        // 普通层的 HWND_TOP 只在调用瞬间有效，前台应用可在展开过程中重新排到前面。
        // 非激活贴边展开期间临时使用置顶层，但不改变状态机的图钉和移离计时。
        let hover_raised = docked && activation == ShowActivation::NoActivate && !pin;
        let desired_topmost = pin || hover_raised;
        let layer = if desired_topmost {
            HWND_TOPMOST
        } else if native::is_window_topmost(self.hwnd) {
            HWND_NOTOPMOST
        } else {
            HWND_TOP
        };
        let mut flags = SWP_NOACTIVATE;
        if !self.visible() {
            flags |= SWP_SHOWWINDOW;
        }
        if native::window_outer(self.hwnd).ok() == Some(outer) {
            flags |= SWP_NOMOVE | SWP_NOSIZE;
        }
        {
            let _guard = self.programmatic();
            // SAFETY: 目标外框已验证；只有显式打开才在下方请求前台焦点。
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(layer),
                    outer.left,
                    outer.top,
                    outer.right - outer.left,
                    outer.bottom - outer.top,
                    flags,
                )
            }
            .map_err(|e| format!("SetWindowPos 显示/定位失败：{e}"))?;
            self.hover_raised.set(hover_raised);
        }

        if let Some(target_client) = pending_client {
            let outer_now = native::window_outer(self.hwnd)?;
            let (client_width, client_height) = native::client_size(self.hwnd)?;
            let origin = native::client_screen_origin(self.hwnd)?;
            let client = Rect {
                left: 0,
                top: 0,
                right: client_width,
                bottom: client_height,
            };
            let corrected =
                geometry::correct_outer_for_client(target_client, outer_now, client, origin)
                    .ok_or_else(|| "面板外框校正失败".to_owned())?;
            if corrected != outer_now {
                let _guard = self.programmatic();
                // SAFETY: hwnd 有效，校正后的外框已校验；保留当前层级且不激活。
                unsafe {
                    SetWindowPos(
                        self.hwnd,
                        None,
                        corrected.left,
                        corrected.top,
                        corrected.right - corrected.left,
                        corrected.bottom - corrected.top,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    )
                }
                .map_err(|e| format!("SetWindowPos 校正失败：{e}"))?;
            }
        }

        // 滑出开始时裁剪区域可能为空。动画完成解除裁剪后再次核验临时层级；
        // 其余入口（含减少动态效果）必须在本次显示时完成核验。
        let animated = self
            .inner
            .try_borrow()
            .map_err(|_| "面板状态重入冲突".to_owned())?
            .state
            .is_animating();
        let topmost = if hover_raised && animated {
            self.is_topmost()
        } else {
            self.ensure_layer(desired_topmost)?;
            desired_topmost
        };
        if !self.visible() {
            return Err("窗口显示后仍不可见".to_owned());
        }
        // SAFETY: 仅检查最小化状态。
        if unsafe { IsIconic(self.hwnd) }.as_bool() {
            return Err("窗口仍处于最小化状态".to_owned());
        }

        let foreground = if activation == ShowActivation::Activate {
            // SAFETY: hwnd 有效，仅尝试设为前台；不附加线程输入抢焦点。
            unsafe { SetForegroundWindow(self.hwnd) }.as_bool()
        } else {
            false
        };
        #[cfg(feature = "migration-fixture")]
        self.fixture_dpi()?;
        let final_outer = native::window_outer(self.hwnd).unwrap_or(outer);
        let monitor = native::capture_monitor_for_rect(final_outer).ok();
        Ok(ShowReport {
            outer: final_outer,
            monitor,
            visible: true,
            foreground,
            topmost,
            activation,
            animated,
        })
    }

    /// 仅在隔离构建中让 GPUI 在本窗口处理指定缩放，不更改显示器或系统设置。
    #[cfg(feature = "migration-fixture")]
    fn fixture_dpi(&self) -> Result<(), String> {
        use windows::Win32::UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::SendMessageW};
        let dpi = match std::env::var("KEYDEN_FIXTURE_DPI").as_deref() {
            Err(_) | Ok("") => return Ok(()),
            Ok("120") => 120i32,
            Ok("144") => 144i32,
            _ => return Err("隔离布局只支持模拟 120 或 144 DPI".into()),
        };
        // SAFETY: 只读取本线程已创建的面板窗口。
        let original = unsafe { GetDpiForWindow(self.hwnd) } as i32;
        if original == 0 || original == dpi {
            return Ok(());
        }
        let outer = native::window_outer(self.hwnd)?;
        let (width, height) = native::client_size(self.hwnd)?;
        let scale = |n: i32| (n * dpi + original / 2) / original;
        let monitor = native::capture_monitor_for_rect(outer)?;
        let w = outer.right - outer.left + scale(width) - width;
        let h = outer.bottom - outer.top + scale(height) - height;
        let left = outer
            .left
            .min(monitor.work.right - w)
            .max(monitor.work.left);
        let top = outer.top.min(monitor.work.bottom - h).max(monitor.work.top);
        let rect = RECT {
            left,
            top,
            right: left + w,
            bottom: top + h,
        };
        let _guard = self.programmatic();
        // SAFETY: 同线程同步派发。RECT 在 GPUI 读取并返回之前一直有效。
        unsafe {
            SendMessageW(
                self.hwnd,
                WM_DPICHANGED,
                Some(WPARAM((dpi | dpi << 16) as usize)),
                Some(LPARAM((&rect as *const RECT) as isize)),
            );
        }
        Ok(())
    }

    fn raw_hide(&self) -> Result<(), String> {
        let _guard = self.programmatic();
        // SAFETY: hwnd 有效，仅隐藏窗口；ShowWindow 返回值不能作为失败判据。
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        if self.visible() {
            return Err("窗口隐藏后仍可见".to_owned());
        }
        self.release_hover_layer()
    }

    fn release_hover_layer(&self) -> Result<(), String> {
        if self.hover_raised.get() {
            self.ensure_layer(false)?;
            self.hover_raised.set(false);
        }
        Ok(())
    }

    fn raw_apply_clip(&self, clip: Option<Rect>) -> Result<(), String> {
        if self.main_destroyed.get() {
            return Ok(());
        }
        let _guard = self.programmatic();
        match clip {
            None => {
                // SAFETY: hwnd 有效，清除窗口区域。
                let ok = unsafe { SetWindowRgn(self.hwnd, None, true) };
                if ok == 0 {
                    // SAFETY: 仅读取当前线程错误码。
                    let code = unsafe { GetLastError() };
                    return Err(format!("SetWindowRgn 清除失败，错误码 {}", code.0));
                }
            }
            Some(clip) => {
                let current = native::window_outer(self.hwnd).unwrap_or(clip);
                let width = (current.right - current.left).max(0);
                let height = (current.bottom - current.top).max(0);
                let left = (clip.left - current.left).clamp(0, width);
                let right = (clip.right - current.left).clamp(0, width);
                let top = (clip.top - current.top).clamp(0, height);
                let bottom = (clip.bottom - current.top).clamp(0, height);
                // SAFETY: 仅创建 GDI 区域对象；空矩形得到零面积裁剪。
                let region = if right > left && bottom > top {
                    unsafe { CreateRectRgn(left, top, right, bottom) }
                } else {
                    unsafe { CreateRectRgn(0, 0, 0, 0) }
                };
                if region.0.is_null() {
                    return Err("CreateRectRgn 失败".to_owned());
                }
                // SAFETY: hwnd 有效；成功后区域归系统所有，失败时由本函数删除。
                let ok = unsafe { SetWindowRgn(self.hwnd, Some(region), true) };
                if ok == 0 {
                    // SAFETY: 仅读取当前线程错误码并删除未转移的 GDI 对象。
                    let code = unsafe { GetLastError() };
                    let _ = unsafe { DeleteObject(HGDIOBJ(region.0)) };
                    return Err(format!("SetWindowRgn 失败，错误码 {}", code.0));
                }
            }
        }
        Ok(())
    }

    fn set_outer_frame_preserving_layer(&self, outer: Rect) -> Result<FrameReport, String> {
        if self.main_destroyed.get() {
            return Err("面板窗口已销毁".to_owned());
        }
        let width = outer.right - outer.left;
        let height = outer.bottom - outer.top;
        if width <= 0 || height <= 0 {
            return Err(format!("目标外框尺寸无效：{width}x{height}"));
        }
        let before = native::is_window_topmost(self.hwnd);
        let _guard = self.programmatic();
        // SAFETY: hwnd 有效；SWP_NOZORDER 保持实际层级，NOACTIVATE 保持焦点。
        unsafe {
            SetWindowPos(
                self.hwnd,
                None,
                outer.left,
                outer.top,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
        .map_err(|e| format!("SetWindowPos 调整外框失败：{e}"))?;
        let after = native::is_window_topmost(self.hwnd);
        if after != before {
            let layer = if before {
                Some(HWND_TOPMOST)
            } else {
                Some(HWND_NOTOPMOST)
            };
            // SAFETY: 尝试恢复原层级，仅改 Z 序。
            let _ = unsafe {
                SetWindowPos(
                    self.hwnd,
                    layer,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                )
            };
            let restored = native::is_window_topmost(self.hwnd);
            if restored != before {
                return Err(format!(
                    "调整外框后窗口层级发生变化：期望{}，实际{}",
                    if before { "置顶" } else { "普通" },
                    if restored { "置顶" } else { "普通" }
                ));
            }
        }
        let actual = native::window_outer(self.hwnd)?;
        let monitor = native::capture_monitor_for_rect(actual).ok();
        Ok(FrameReport {
            outer: actual,
            monitor,
            topmost: native::is_window_topmost(self.hwnd),
        })
    }

    fn resize_client_native(&self, logical: (u32, u32)) -> Result<FrameReport, String> {
        if logical.0 == 0 || logical.1 == 0 {
            return Err("目标逻辑尺寸无效".to_owned());
        }
        let monitor = native::capture_monitor_for_window(self.hwnd)?;
        let dpi = monitor.dpi;
        let target_width = ((u64::from(logical.0) * u64::from(dpi) + 48) / 96).max(1);
        let target_height = ((u64::from(logical.1) * u64::from(dpi) + 48) / 96).max(1);
        let outer = native::window_outer(self.hwnd)?;
        let (client_width, client_height) = native::client_size(self.hwnd)?;
        let width =
            i64::from(outer.right - outer.left) + (target_width as i64 - i64::from(client_width));
        let height =
            i64::from(outer.bottom - outer.top) + (target_height as i64 - i64::from(client_height));
        if width <= 0 || height <= 0 {
            return Err(format!("调整后的外框尺寸无效：{width}x{height}"));
        }
        let new_outer = Rect {
            left: outer.left,
            top: outer.top,
            right: outer.left + i32::try_from(width).map_err(|_| "宽度越界".to_owned())?,
            bottom: outer.top + i32::try_from(height).map_err(|_| "高度越界".to_owned())?,
        };
        let report = self.set_outer_frame_preserving_layer(new_outer)?;
        let (actual_width, actual_height) = native::client_size(self.hwnd)?;
        if u64::try_from(actual_width).unwrap_or(0) != target_width
            || u64::try_from(actual_height).unwrap_or(0) != target_height
        {
            let origin = native::client_screen_origin(self.hwnd)?;
            let outer_now = native::window_outer(self.hwnd)?;
            let client = Rect {
                left: 0,
                top: 0,
                right: actual_width,
                bottom: actual_height,
            };
            let target_client = Rect {
                left: origin.0,
                top: origin.1,
                right: origin.0 + target_width as i32,
                bottom: origin.1 + target_height as i32,
            };
            if let Some(corrected) =
                geometry::correct_outer_for_client(target_client, outer_now, client, origin)
            {
                if corrected != outer_now {
                    return self.set_outer_frame_preserving_layer(corrected);
                }
            }
        }
        Ok(report)
    }

    /// 首次非激活显示时，连续设置 HWND_TOPMOST 可能都未改变扩展样式。
    /// 仅在读回为普通层时重新建立层级边界，不改变激活状态与用户图钉。
    fn ensure_layer(&self, expected: bool) -> Result<(), String> {
        if self.is_topmost() == expected {
            return Ok(());
        }
        if expected {
            self.apply_topmost(false)?;
        }
        if self.apply_topmost(expected)? != expected {
            return Err(format!(
                "窗口层级核验失败：期望{}",
                if expected { "置顶" } else { "普通" }
            ));
        }
        Ok(())
    }

    /// 仅更新原生层级并读回结果；不发送图钉事件。
    fn apply_topmost(&self, topmost: bool) -> Result<bool, String> {
        if self.main_destroyed.get() {
            return Err("面板窗口已销毁".to_owned());
        }
        let layer = if topmost {
            Some(HWND_TOPMOST)
        } else {
            Some(HWND_NOTOPMOST)
        };
        {
            let _guard = self.programmatic();
            // SAFETY: hwnd 有效；仅切换 Z 序层级，保持位置、大小且不激活。
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    layer,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            }
            .map_err(|e| format!("SetWindowPos 置顶切换失败：{e}"))?;
        }
        Ok(self.is_topmost())
    }

    fn set_pinned_native(&self, pinned: bool) -> Result<PinReport, String> {
        let previous = self.user_pinned();
        let actual = self.apply_topmost(pinned)?;
        // 即使悬停时已经处于置顶层，第一次点击也必须是开启图钉。
        if actual == pinned {
            self.hover_raised.set(false);
        }
        let user_pinned = actual && !self.hover_raised.get();
        let report = PinReport {
            requested: pinned,
            topmost: actual,
            verified: actual == pinned,
            changed: user_pinned != previous,
        };
        self.run_panel_input(PanelInput::SetPinned {
            pinned: user_pinned,
        })?;
        Ok(report)
    }

    fn toggle_pinned_native(&self) -> Result<PinReport, String> {
        self.set_pinned_native(!self.user_pinned())
    }

    fn probe_fullscreen_inputs(&self) -> Vec<HostInput> {
        let indicator = match self.inner.try_borrow() {
            Ok(inner) => inner.indicator_hwnd,
            Err(_) => return Vec::new(),
        };
        let mut excluded = vec![self.hwnd];
        if let Some(hwnd) = indicator {
            if !hwnd.is_invalid() {
                excluded.push(hwnd);
            }
        }
        let new_monitor =
            native::foreground_fullscreen_monitor(&excluded).map(|monitor| monitor.id);
        let mut inputs = Vec::new();
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return inputs;
        };
        let old = inner.last_fullscreen_monitor.clone();
        if old == new_monitor {
            return inputs;
        }
        inner.last_fullscreen_monitor = new_monitor.clone();
        if let Some(old) = old {
            inputs.push(HostInput::Panel(PanelInput::SetFullscreen {
                monitor: old,
                fullscreen: false,
            }));
        }
        if let Some(new) = new_monitor {
            inputs.push(HostInput::Panel(PanelInput::SetFullscreen {
                monitor: new,
                fullscreen: true,
            }));
        }
        inputs
    }

    pub(super) fn refresh_fullscreen_guard(&self) {
        if self.is_destroyed() {
            return;
        }
        if let Err(err) = self.run_host_inputs(vec![HostInput::ProbeFullscreen]) {
            if let Ok(mut inner) = self.inner.try_borrow_mut() {
                inner.last_error = Some(err);
            }
        }
    }

    fn start_timer_native(
        &self,
        timer: PanelTimer,
        delay_ms: u64,
        generation: u64,
    ) -> Result<(), String> {
        let index = timer.index();
        let (old_id, new_id) = {
            let mut inner = self
                .inner
                .try_borrow_mut()
                .map_err(|_| "面板状态重入冲突".to_owned())?;
            if inner.destroyed || inner.shutdown {
                return Ok(());
            }
            let active = inner.timer_armed_ids;
            let new_id = allocate_timer_id(&mut inner.next_timer_id, &active);
            let old_id = inner.timer_armed_ids[index];
            inner.timer_armed_ids[index] = Some(new_id);
            inner.timer_generations[index] = Some(generation);
            (old_id, new_id)
        };
        if let Some(old_id) = old_id {
            // SAFETY: 取消该计时槽上一次布防的 ID；已排队的旧 WM_TIMER 因 ID 不再活跃被忽略。
            let _ = unsafe { KillTimer(Some(self.hwnd), old_id) };
        }
        let delay = delay_ms.clamp(1, u64::from(u32::MAX)) as u32;
        // SAFETY: hwnd 有效，每次布防使用唯一 ID，使用窗口消息计时器而非后台线程/钩子。
        let created = unsafe { SetTimer(Some(self.hwnd), new_id, delay, None) };
        if created == 0 {
            if let Ok(mut inner) = self.inner.try_borrow_mut() {
                if inner.timer_armed_ids[index] == Some(new_id) {
                    inner.timer_armed_ids[index] = None;
                    inner.timer_generations[index] = None;
                }
            }
            return Err(format!("SetTimer 失败，计时器 ID {new_id}"));
        }
        Ok(())
    }

    fn cancel_timer_native(&self, timer: PanelTimer) {
        let index = timer.index();
        let id = match self.inner.try_borrow_mut() {
            Ok(mut inner) => {
                inner.timer_generations[index] = None;
                inner.timer_armed_ids[index].take()
            }
            Err(_) => None,
        };
        if let Some(id) = id {
            // SAFETY: 仅取消该计时槽当前活跃 ID 的窗口计时器；旧队列消息将被忽略。
            let _ = unsafe { KillTimer(Some(self.hwnd), id) };
        }
    }

    fn ensure_indicator_window(&self) -> Result<HWND, String> {
        let existing = match self.inner.try_borrow() {
            Ok(inner) => inner.indicator_hwnd,
            Err(_) => None,
        };
        if let Some(hwnd) = existing {
            // SAFETY: 仅检查句柄有效性。
            if !hwnd.is_invalid() && unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                return Ok(hwnd);
            }
        }
        let ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        // SAFETY: 使用系统 STATIC 类创建不激活、无任务栏入口的弹出辅助窗口。
        let created = unsafe {
            CreateWindowExW(
                ex_style,
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                8,
                2,
                None,
                None,
                None,
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW 指示线失败：{e}"))?;
        if created.is_invalid() {
            return Err("指示线窗口句柄无效".to_owned());
        }
        let Some(host) = self.self_ref.borrow().upgrade() else {
            // SAFETY: 宿主引用已释放，销毁刚创建的窗口。
            let _ = unsafe { DestroyWindow(created) };
            return Err("面板宿主引用已释放".to_owned());
        };
        let _ = register_host(created, host);
        // SAFETY: 注册表持有宿主所有权，回调通过 HWND 查表；失败时清理所有权并销毁窗口。
        let installed = unsafe {
            SetWindowSubclass(
                created,
                Some(indicator_subclass_proc),
                INDICATOR_SUBCLASS_ID,
                0,
            )
        };
        if !installed.as_bool() {
            // SAFETY: 仅读取错误码并销毁刚创建但未安装子类的窗口。
            let code = unsafe { GetLastError() };
            unregister_host(created);
            let _ = unsafe { DestroyWindow(created) };
            return Err(format!("指示线 SetWindowSubclass 失败，错误码 {}", code.0));
        }
        let stored = match self.inner.try_borrow_mut() {
            Ok(mut inner) => {
                if inner.destroyed || inner.shutdown {
                    false
                } else {
                    inner.indicator_hwnd = Some(created);
                    true
                }
            }
            Err(_) => false,
        };
        if !stored {
            destroy_owned_subclass_window(created, indicator_subclass_proc, INDICATOR_SUBCLASS_ID);
            return Err("面板资源已释放或状态重入冲突".to_owned());
        }
        Ok(created)
    }

    fn apply_indicator_layer(&self, hwnd: HWND, alpha: u8) -> Result<(), String> {
        // SAFETY: hwnd 为指示线窗口，LWA_ALPHA 仅设置整窗透明度。
        unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA) }
            .map_err(|e| format!("SetLayeredWindowAttributes 失败：{e}"))
    }

    fn apply_indicator_shape(&self, hwnd: HWND, width: i32, height: i32) -> Result<(), String> {
        let width = width.max(1);
        let height = height.max(1);
        let curve = width.min(height).max(1);
        // SAFETY: 仅创建圆角区域对象；区域坐标相对窗口左上角。
        let region = unsafe { CreateRoundRectRgn(0, 0, width + 1, height + 1, curve, curve) };
        if region.0.is_null() {
            return Err("CreateRoundRectRgn 失败".to_owned());
        }
        // SAFETY: 成功后区域归系统所有，失败时删除未转移对象。
        let ok = unsafe { SetWindowRgn(hwnd, Some(region), true) };
        if ok == 0 {
            let _ = unsafe { DeleteObject(HGDIOBJ(region.0)) };
            return Err("指示线 SetWindowRgn 失败".to_owned());
        }
        Ok(())
    }

    fn end_preview(&self) {
        if self.previewing.replace(false) {
            self.hide_indicator_native();
        }
    }

    fn preview_move(&self, outer: Rect) {
        let Some(layout) = (|| {
            let monitor = native::capture_monitor_for_cursor()
                .or_else(|_| native::capture_monitor_for_rect(outer))
                .ok()?;
            let inner = self.inner.try_borrow().ok()?;
            if inner.state.settled_visibility() != Visibility::Expanded
                || inner.state.fullscreen_suppressed()
            {
                return None;
            }
            let dock = inner.state.dock().map(|target| target.edge);
            geometry::snap_preview(
                outer,
                &monitor,
                dock,
                inner.indicator_style.logical_thickness,
            )
        })() else {
            self.end_preview();
            return;
        };
        if self.previewing.get()
            && self
                .inner
                .try_borrow()
                .is_ok_and(|inner| inner.indicator_layout.as_ref() == Some(&layout))
        {
            return;
        }
        self.previewing.set(true);
        if let Err(error) = self.show_indicator_native(&layout, true) {
            self.end_preview();
            eprintln!("keyden: dock preview failed: {error}");
        }
    }

    fn show_indicator_native(&self, layout: &IndicatorLayout, hovered: bool) -> Result<(), String> {
        let hwnd = self.ensure_indicator_window()?;
        let (style, move_only) = match self.inner.try_borrow_mut() {
            Ok(mut inner) => {
                if inner.destroyed || inner.shutdown {
                    return Ok(());
                }
                let move_only = self.previewing.get()
                    && inner.indicator_hovered == hovered
                    && inner.indicator_layout.as_ref().is_some_and(|old| {
                        old.edge == layout.edge
                            && old.rect.right - old.rect.left
                                == layout.rect.right - layout.rect.left
                            && old.rect.bottom - old.rect.top
                                == layout.rect.bottom - layout.rect.top
                    });
                inner.indicator_layout = Some(layout.clone());
                inner.indicator_hovered = hovered;
                (inner.indicator_style, move_only)
            }
            Err(_) => return Err("面板状态重入冲突".to_owned()),
        };
        let width = layout.rect.right - layout.rect.left;
        let height = layout.rect.bottom - layout.rect.top;
        if width <= 0 || height <= 0 {
            return Err("指示线矩形无效".to_owned());
        }
        if move_only {
            // SAFETY: 沿同一边移动仅平移预览，复用已绘制的图像和窗口区域。
            return unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    layout.rect.left,
                    layout.rect.top,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
                )
            }
            .map_err(|e| format!("移动吸附预览失败：{e}"));
        }
        self.apply_indicator_layer(
            hwnd,
            if hovered {
                style.hover_alpha
            } else {
                style.alpha
            },
        )?;
        self.apply_indicator_shape(hwnd, width, height)?;
        // SAFETY: 指示线窗口有效；只设置位置/尺寸并显示，不激活、不抢焦点。
        unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                layout.rect.left,
                layout.rect.top,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        }
        .map_err(|e| format!("指示线 SetWindowPos 失败：{e}"))?;
        // 立即绘制一次，避免低对比线条闪烁。
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        let _ = unsafe { UpdateWindow(hwnd) };
        if !self.previewing.get() {
            self.sync_indicator_cursor(hwnd, layout);
        }
        Ok(())
    }

    fn sync_indicator_cursor(&self, hwnd: HWND, layout: &IndicatorLayout) {
        let inside = cursor_in_rect(layout.rect);
        let was_inside = self.indicator_pointer_inside.replace(inside);
        if inside {
            self.arm_indicator_tracking(hwnd);
            if !was_inside {
                self.enqueue_native(HostInput::ProbeFullscreen);
                self.enqueue_native(HostInput::Panel(PanelInput::PointerEnter));
            }
        } else {
            self.indicator_tracking.set(false);
            if was_inside {
                self.enqueue_native(HostInput::Panel(PanelInput::PointerLeave));
            }
        }
    }

    fn hide_indicator_native(&self) {
        self.previewing.set(false);
        let hwnd = match self.inner.try_borrow_mut() {
            Ok(mut inner) => {
                inner.indicator_layout = None;
                inner.indicator_hovered = false;
                inner
                    .pending
                    .retain(|input| !is_indicator_pointer_host_input(input));
                inner.indicator_hwnd
            }
            Err(_) => None,
        };
        self.indicator_pointer_inside.set(false);
        self.indicator_tracking.set(false);
        if let Some(hwnd) = hwnd {
            // SAFETY: 仅隐藏缓存的辅助窗口，不销毁。
            if !hwnd.is_invalid() && unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
        }
    }

    fn destroy_indicator_native(&self) {
        let hwnd = match self.inner.try_borrow_mut() {
            Ok(mut inner) => {
                inner.indicator_layout = None;
                inner.indicator_hovered = false;
                inner.indicator_hwnd.take()
            }
            Err(_) => None,
        };
        self.indicator_pointer_inside.set(false);
        self.indicator_tracking.set(false);
        if let Some(hwnd) = hwnd {
            destroy_owned_subclass_window(hwnd, indicator_subclass_proc, INDICATOR_SUBCLASS_ID);
        }
    }

    fn set_indicator_hover_native(&self, hovered: bool) {
        let (hwnd, style) = match self.inner.try_borrow_mut() {
            Ok(mut inner) => {
                if inner.indicator_layout.is_none() {
                    inner.indicator_hovered = hovered;
                    return;
                }
                inner.indicator_hovered = hovered;
                (inner.indicator_hwnd, inner.indicator_style)
            }
            Err(_) => return,
        };
        if let Some(hwnd) = hwnd {
            if !hwnd.is_invalid() {
                let alpha = if hovered {
                    style.hover_alpha
                } else {
                    style.alpha
                };
                let _ = self.apply_indicator_layer(hwnd, alpha);
                let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
                let _ = unsafe { UpdateWindow(hwnd) };
            }
        }
    }

    fn refresh_indicator_style_native(&self) {
        let (hwnd, layout, hovered, style) = match self.inner.try_borrow() {
            Ok(inner) => (
                inner.indicator_hwnd,
                inner.indicator_layout.clone(),
                inner.indicator_hovered,
                inner.indicator_style,
            ),
            Err(_) => return,
        };
        let (Some(hwnd), Some(layout)) = (hwnd, layout) else {
            return;
        };
        if hwnd.is_invalid() {
            return;
        }
        let width = layout.rect.right - layout.rect.left;
        let height = layout.rect.bottom - layout.rect.top;
        let alpha = if hovered {
            style.hover_alpha
        } else {
            style.alpha
        };
        let _ = self.apply_indicator_layer(hwnd, alpha);
        let _ = self.apply_indicator_shape(hwnd, width, height);
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        let _ = unsafe { UpdateWindow(hwnd) };
    }

    fn paint_indicator(&self, hwnd: HWND, hdc: HDC) {
        let (edge, style, hovered) = match self.inner.try_borrow() {
            Ok(inner) if inner.indicator_hwnd == Some(hwnd) => {
                let Some(layout) = inner.indicator_layout.as_ref() else {
                    return;
                };
                (layout.edge, inner.indicator_style, inner.indicator_hovered)
            }
            _ => return,
        };
        let mut client = RECT::default();
        // SAFETY: client 为可写结构，DC 由 WM_PAINT 或 WM_PRINTCLIENT 提供。
        if hdc.0.is_null() || unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
            return;
        }
        let (w, h) = (client.right, client.bottom);
        if w <= 0 || h <= 0 {
            return;
        }
        if let Some(pixels) = super::indicator::raster(w as usize, h as usize, edge, style, hovered)
        {
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            // SAFETY: 32 位自上而下的 DIB，每行正好 w 个 u32，缓冲区保持到调用返回。
            if unsafe {
                SetDIBitsToDevice(
                    hdc,
                    0,
                    0,
                    w as u32,
                    h as u32,
                    0,
                    0,
                    0,
                    h as u32,
                    pixels.as_ptr().cast(),
                    &info,
                    DIB_RGB_COLORS,
                )
            } != 0
            {
                return;
            }
        }
        // 远程会话或驱动不支持 DIB 时保留实色指示。
        let color = style.contrast.map_or(
            if hovered {
                style.hover_color
            } else {
                style.color
            },
            |(_, fg)| fg,
        );
        // SAFETY: COLORREF 采用 BGR 字节序；画刷仅在本次绘制期间持有。
        unsafe {
            let brush = CreateSolidBrush(COLORREF(color.swap_bytes() >> 8));
            if !brush.0.is_null() {
                FillRect(hdc, &client, brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
        }
    }

    fn indicator_hit_test(&self, hwnd: HWND, point: POINT) -> bool {
        match self.inner.try_borrow() {
            Ok(inner) if inner.indicator_hwnd == Some(hwnd) => {
                inner.indicator_layout.as_ref().is_some_and(|layout| {
                    point.x >= layout.rect.left
                        && point.x < layout.rect.right
                        && point.y >= layout.rect.top
                        && point.y < layout.rect.bottom
                })
            }
            _ => false,
        }
    }

    fn arm_indicator_tracking(&self, hwnd: HWND) {
        if self.indicator_tracking.get() {
            return;
        }
        let mut request = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        // SAFETY: request 在调用期间有效，hwnd 为指示线窗口；仅订阅离开通知，不装全局钩子。
        if unsafe { TrackMouseEvent(&mut request) }.is_ok() {
            self.indicator_tracking.set(true);
        }
    }

    fn sync_environment_from_hwnd(&self) {
        let Some(outer) = native::window_outer(self.hwnd).ok() else {
            return;
        };
        let monitor = native::capture_monitor_for_rect(outer).ok();
        self.enqueue_native(HostInput::Environment { outer, monitor });
    }

    fn panel_cursor_inside_window(&self, hwnd: HWND) -> bool {
        native::window_outer(hwnd)
            .ok()
            .is_some_and(|outer| cursor_in_rect(outer))
    }

    fn cursor_in_panel_client(&self, hwnd: HWND) -> bool {
        let mut point = POINT { x: 0, y: 0 };
        // SAFETY: 仅读取当前光标并转换到窗口客户区坐标。
        if unsafe { GetCursorPos(&mut point) }.is_err() {
            return false;
        }
        // SAFETY: hwnd 为面板主窗口，point 在调用期间有效。
        if !unsafe { ScreenToClient(hwnd, &mut point) }.as_bool() {
            return false;
        }
        let mut client = RECT::default();
        // SAFETY: hwnd 有效，client 为栈上可写矩形。
        if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
            return false;
        }
        point.x >= client.left
            && point.x < client.right
            && point.y >= client.top
            && point.y < client.bottom
    }

    /// 鼠标捕获在本窗口时视为仍在主窗口内，避免拖动/缩放到窗外时提前投递离开；
    /// 捕获释放或转移时由 WM_CAPTURECHANGED 按实际光标重新判定。
    fn panel_pointer_membership(&self, hwnd: HWND) -> bool {
        // SAFETY: 仅查询当前线程捕获窗口句柄。
        if unsafe { GetCapture() } == hwnd {
            return true;
        }
        self.panel_cursor_inside_window(hwnd)
    }

    fn panel_pointer_desired_inside(&self) -> bool {
        !self.main_destroyed.get() && self.visible() && self.panel_cursor_inside_window(self.hwnd)
    }

    fn arm_panel_tracking(&self, hwnd: HWND, kind: PanelTrackingKind) {
        if kind == PanelTrackingKind::None || self.panel_tracking_kind.get() == kind {
            return;
        }
        let flags = match kind {
            PanelTrackingKind::Client => TME_LEAVE,
            PanelTrackingKind::NonClient => TME_LEAVE | TME_NONCLIENT,
            PanelTrackingKind::None => return,
        };
        let mut request = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: flags,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        // SAFETY: request 在调用期间有效，hwnd 为面板主窗口；只订阅本窗口离开通知。
        if unsafe { TrackMouseEvent(&mut request) }.is_ok() {
            self.panel_tracking_kind.set(kind);
        }
    }

    fn arm_panel_tracking_for_cursor(&self, hwnd: HWND) {
        if self.cursor_in_panel_client(hwnd) {
            self.arm_panel_tracking(hwnd, PanelTrackingKind::Client);
        } else {
            self.arm_panel_tracking(hwnd, PanelTrackingKind::NonClient);
        }
    }

    fn report_panel_pointer_membership(&self, inside: bool) {
        let was_inside = self.panel_pointer_inside.replace(inside);
        if let Some(edge) = panel_pointer_edge(was_inside, inside) {
            let input = match edge {
                PanelPointerEdge::Enter => PanelInput::PanelPointerEnter,
                PanelPointerEdge::Leave => PanelInput::PanelPointerLeave,
            };
            self.enqueue_native(HostInput::Panel(input));
        }
    }

    fn handle_panel_pointer_move(&self, hwnd: HWND, nonclient: bool) {
        if self.main_destroyed.get() || !self.visible() {
            self.panel_pointer_inside.set(false);
            self.panel_tracking_kind.set(PanelTrackingKind::None);
            return;
        }
        let inside = self.panel_pointer_membership(hwnd);
        self.report_panel_pointer_membership(inside);
        if inside {
            let kind = if nonclient {
                PanelTrackingKind::NonClient
            } else {
                PanelTrackingKind::Client
            };
            self.arm_panel_tracking(hwnd, kind);
        } else {
            self.panel_tracking_kind.set(PanelTrackingKind::None);
        }
    }

    fn handle_panel_pointer_leave_message(&self, hwnd: HWND, left: PanelTrackingKind) {
        if self.panel_tracking_kind.get() == left {
            self.panel_tracking_kind.set(PanelTrackingKind::None);
        }
        if self.main_destroyed.get() || !self.visible() {
            self.panel_pointer_inside.set(false);
            return;
        }
        // 客户区/非客户区之间移动也会产生单项 LEAVE：按整个窗口外框确认是否真的离开。
        let inside = self.panel_pointer_membership(hwnd);
        self.report_panel_pointer_membership(inside);
        // HTCAPTION 拖动区位于客户区矩形内。按坐标重订阅同一种 LEAVE
        // 会被系统立即再次投递；由下一条实际 MOVE 确定应跟踪的区域。
    }

    fn handle_panel_pointer_capture_changed(&self, hwnd: HWND) {
        self.panel_tracking_kind.set(PanelTrackingKind::None);
        if self.main_destroyed.get() || !self.visible() {
            self.panel_pointer_inside.set(false);
            return;
        }
        // 捕获已变更/释放：忽略捕获态，按实际光标位置与窗口外框重新判定。
        let inside = self.panel_cursor_inside_window(hwnd);
        self.report_panel_pointer_membership(inside);
        if inside {
            self.arm_panel_tracking_for_cursor(hwnd);
        }
    }

    fn purge_pending_inputs(&self, predicate: fn(&HostInput) -> bool) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.pending.retain(|input| !predicate(input));
        }
    }

    fn reset_panel_pointer_tracking(&self, queue: Option<&mut VecDeque<HostInput>>) {
        self.purge_pending_inputs(is_panel_pointer_host_input);
        if let Some(queue) = queue {
            purge_queued_inputs(queue, is_panel_pointer_host_input);
        }
        self.panel_pointer_inside.set(false);
        self.panel_tracking_kind.set(PanelTrackingKind::None);
    }

    fn reset_indicator_pointer_tracking(&self, queue: Option<&mut VecDeque<HostInput>>) {
        self.purge_pending_inputs(is_indicator_pointer_host_input);
        if let Some(queue) = queue {
            purge_queued_inputs(queue, is_indicator_pointer_host_input);
        }
        self.indicator_pointer_inside.set(false);
        self.indicator_tracking.set(false);
    }

    fn cleanup_resources_and_mark(&self, from_destroy: bool) {
        let (indicator, armed_ids) = match self.inner.try_borrow_mut() {
            Ok(mut inner) => {
                inner.destroyed = true;
                inner.shutdown = true;
                inner.pending.clear();
                inner.pending_overflow = false;
                inner.dispatch_posted = false;
                inner.timer_generations = [None; 4];
                let armed = std::mem::replace(&mut inner.timer_armed_ids, [None; 4]);
                inner.indicator_layout = None;
                inner.indicator_hovered = false;
                inner.pending_client_correction = None;
                (inner.indicator_hwnd.take(), armed)
            }
            Err(_) => (None, [None; 4]),
        };
        for id in armed_ids.into_iter().flatten() {
            // SAFETY: 忽略窗口已销毁时的 KillTimer 失败。
            let _ = unsafe { KillTimer(Some(self.hwnd), id) };
        }
        self.indicator_pointer_inside.set(false);
        self.indicator_tracking.set(false);
        self.panel_pointer_inside.set(false);
        self.panel_tracking_kind.set(PanelTrackingKind::None);
        if let Some(hwnd) = indicator {
            destroy_owned_subclass_window(hwnd, indicator_subclass_proc, INDICATOR_SUBCLASS_ID);
        }
        if from_destroy {
            unregister_host(self.hwnd);
        }
    }

    pub(super) fn shutdown_native(&self) {
        let already = self
            .inner
            .try_borrow()
            .map(|inner| inner.shutdown)
            .unwrap_or(true);
        if already {
            return;
        }
        if !self.main_destroyed.get() {
            // SAFETY: 主窗口仍存活时解除子类；不销毁非拥有的主窗口。
            let alive = unsafe { IsWindow(Some(self.hwnd)) }.as_bool();
            if alive {
                if let Err(error) = self.release_hover_layer() {
                    eprintln!("keyden: release hover layer failed: {error}");
                }
                let removed = unsafe {
                    RemoveWindowSubclass(
                        self.hwnd,
                        Some(panel_subclass_proc),
                        super::PANEL_SUBCLASS_ID,
                    )
                }
                .as_bool();
                if removed {
                    unregister_host(self.hwnd);
                }
                // 卸载失败时保留注册表中的 Rc 所有权，残存回调仍可通过 HWND 安全查找，
                // 直到窗口真正销毁的 WM_NCDESTROY 才释放。
            } else {
                unregister_host(self.hwnd);
            }
        }
        self.cleanup_resources_and_mark(false);
    }

    pub(super) fn hide_now(&self) -> Result<(), String> {
        self.raw_hide()
    }

    fn placement_target(
        &self,
        icon: Option<Rect>,
        logical: (u32, u32),
    ) -> Result<(Rect, Rect), String> {
        // SAFETY: MonitorFromPoint 仅查询显示器句柄。
        let hmonitor = match icon {
            Some(rect) => {
                let center = POINT {
                    x: ((rect.left as i64 + rect.right as i64) / 2) as i32,
                    y: ((rect.top as i64 + rect.bottom as i64) / 2) as i32,
                };
                unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST) }
            }
            None => unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) },
        };
        let monitor = native::capture_monitor(hmonitor)?;
        let target_client = place(monitor.work, icon, logical, monitor.dpi)
            .ok_or_else(|| "面板定位失败：工作区或尺寸无效".to_owned())?;
        let style = super::window_long(self.hwnd, GWL_STYLE)? as u32;
        let ex_style = super::window_long(self.hwnd, GWL_EXSTYLE)? as u32;
        let mut frame = RECT {
            left: target_client.left,
            top: target_client.top,
            right: target_client.right,
            bottom: target_client.bottom,
        };
        // SAFETY: frame 为有效客户区矩形，样式来自当前窗口。
        unsafe {
            AdjustWindowRectExForDpi(
                &mut frame,
                WINDOW_STYLE(style),
                false,
                WINDOW_EX_STYLE(ex_style),
                monitor.dpi,
            )
        }
        .map_err(|e| format!("AdjustWindowRectExForDpi 失败：{e}"))?;
        let outer = native::rect_to_placement(frame)?;
        Ok((target_client, outer))
    }

    fn take_last_show_report(&self) -> Option<Result<ShowReport, String>> {
        self.inner
            .try_borrow_mut()
            .ok()
            .and_then(|mut inner| inner.last_show_report.take())
    }

    fn clear_last_show_report(&self) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.last_show_report = None;
            inner.pending_client_correction = None;
        }
    }

    fn fallback_show_report(&self, activation: ShowActivation) -> Result<ShowReport, String> {
        let outer = native::window_outer(self.hwnd)?;
        let monitor = native::capture_monitor_for_rect(outer).ok();
        Ok(ShowReport {
            outer,
            monitor,
            visible: self.visible(),
            foreground: false,
            topmost: native::is_window_topmost(self.hwnd),
            activation,
            animated: false,
        })
    }

    pub(super) fn show_legacy(
        &self,
        icon: Option<Rect>,
        logical: (u32, u32),
        activation: ShowActivation,
    ) -> Result<ShowReport, String> {
        if self.is_destroyed() {
            return Err("面板窗口已销毁".to_owned());
        }
        self.clear_last_show_report();
        let docked = self
            .inner
            .try_borrow()
            .map(|inner| inner.state.dock().is_some())
            .unwrap_or(false);
        if !docked {
            let (target_client, outer) = self.placement_target(icon, logical)?;
            if let Ok(mut inner) = self.inner.try_borrow_mut() {
                inner.pending_client_correction = Some(target_client);
            }
            let _ = self.run_panel_input(PanelInput::SetTargetOuter { outer })?;
        }
        let activated = activation == ShowActivation::Activate;
        let _outputs = self.run_panel_input(PanelInput::ExplicitShow { activated })?;
        if let Some(report) = self.take_last_show_report() {
            return report;
        }
        self.fallback_show_report(activation)
    }

    pub(super) fn show_at_outer(
        &self,
        outer: Rect,
        activation: ShowActivation,
    ) -> Result<ShowReport, String> {
        if self.is_destroyed() {
            return Err("面板窗口已销毁".to_owned());
        }
        self.clear_last_show_report();
        let _ = self.run_panel_input(PanelInput::SetTargetOuter { outer })?;
        let activated = activation == ShowActivation::Activate;
        let _ = self.run_panel_input(PanelInput::ExplicitShow { activated })?;
        if let Some(report) = self.take_last_show_report() {
            return report;
        }
        self.fallback_show_report(activation)
    }

    pub(super) fn expand_from_edge(&self, target: DockTarget) -> Result<ShowReport, String> {
        if self.is_destroyed() {
            return Err("面板窗口已销毁".to_owned());
        }
        self.clear_last_show_report();
        let mut inputs = Vec::new();
        inputs.extend(self.probe_fullscreen_inputs());
        inputs.push(HostInput::Panel(PanelInput::SetDock {
            target: Some(target),
        }));
        inputs.push(HostInput::Panel(PanelInput::ExplicitShow {
            activated: false,
        }));
        let _ = self.run_host_inputs(inputs)?;
        if let Some(report) = self.take_last_show_report() {
            return report;
        }
        self.fallback_show_report(ShowActivation::NoActivate)
    }

    fn pointer_inside_trigger_region(&self) -> bool {
        let layout = match self.inner.try_borrow() {
            Ok(inner) => {
                if let Some(dock) = inner.state.dock() {
                    geometry::indicator_layout(
                        dock.edge,
                        dock.outer,
                        &dock.monitor,
                        inner.indicator_style.logical_thickness,
                    )
                } else {
                    None
                }
            }
            Err(_) => None,
        };
        layout.is_some_and(|layout| cursor_in_rect(layout.rect))
    }

    pub(super) fn collapse(&self) -> Result<(), String> {
        if self.is_destroyed() {
            return Err("面板窗口已销毁".to_owned());
        }
        let pointer_inside = self.pointer_inside_trigger_region();
        let mut inputs = self.probe_fullscreen_inputs();
        inputs.push(HostInput::Panel(PanelInput::ExplicitHide {
            pointer_inside_trigger: pointer_inside,
        }));
        let _ = self.run_host_inputs(inputs)?;
        Ok(())
    }

    pub(super) fn set_dock_target(&self, target: Option<DockTarget>) -> Result<(), String> {
        if self.is_destroyed() {
            return Err("面板窗口已销毁".to_owned());
        }
        let mut inputs = self.probe_fullscreen_inputs();
        inputs.push(HostInput::Panel(PanelInput::SetDock { target }));
        let _ = self.run_host_inputs(inputs)?;
        Ok(())
    }

    pub(super) fn set_docking(
        &self,
        edge: Option<DockEdge>,
        target_outer: Rect,
    ) -> Result<Option<DockTarget>, String> {
        if let Some(edge) = edge {
            let monitor = native::capture_monitor_for_rect(target_outer)?;
            let target = DockTarget {
                edge,
                outer: target_outer,
                monitor,
            };
            self.set_dock_target(Some(target.clone()))?;
            Ok(Some(target))
        } else {
            self.set_dock_target(None)?;
            Ok(None)
        }
    }

    pub(super) fn set_target_outer(&self, outer: Rect) -> Result<(), String> {
        let _ = self.run_panel_input(PanelInput::SetTargetOuter { outer })?;
        Ok(())
    }

    pub(super) fn set_protection(&self, protection: InteractionProtection) -> Result<(), String> {
        let effective = match self.inner.try_borrow_mut() {
            Ok(mut inner) => {
                inner.app_protection = protection;
                let mut effective = protection;
                effective.window_move_resize =
                    protection.window_move_resize || inner.native_move_resize;
                effective
            }
            Err(_) => return Err("面板状态重入冲突".to_owned()),
        };
        let _ = self.run_panel_input(PanelInput::SetProtection(effective))?;
        Ok(())
    }

    pub(super) fn set_reduced_motion(&self, reduced: bool) -> Result<(), String> {
        let _ = self.run_panel_input(PanelInput::SetReducedMotion(reduced))?;
        Ok(())
    }

    pub(super) fn set_indicator_style(&self, style: IndicatorStyle) -> Result<(), String> {
        let style = style.normalized();
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.indicator_style = style;
        }
        let _ = self.run_panel_input(PanelInput::SetIndicatorThickness {
            logical_px: style.logical_thickness,
        })?;
        self.refresh_indicator_style_native();
        Ok(())
    }

    pub(super) fn set_pinned(&self, pinned: bool) -> Result<PinReport, String> {
        self.set_pinned_native(pinned)
    }

    pub(super) fn toggle_pinned(&self) -> Result<PinReport, String> {
        self.toggle_pinned_native()
    }

    pub(super) fn resize_client(&self, logical: (u32, u32)) -> Result<FrameReport, String> {
        let report = self.resize_client_native(logical)?;
        let _ = self.run_panel_input(PanelInput::SetTargetOuter {
            outer: report.outer,
        });
        Ok(report)
    }

    pub(super) fn set_outer_frame(&self, outer: Rect) -> Result<FrameReport, String> {
        let report = self.set_outer_frame_preserving_layer(outer)?;
        let _ = self.run_panel_input(PanelInput::SetTargetOuter {
            outer: report.outer,
        });
        Ok(report)
    }
}

unsafe extern "system" fn panel_subclass_proc(
    hwnd: HWND,
    umsg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uidsubclass: usize,
    _refdata: usize,
) -> LRESULT {
    // 通过所有权注册表按 HWND 查找宿主：即使卸载失败或 PanelWindow 已释放，
    // 残留回调仍获得存活的 Rc，不会解引用悬垂裸指针。
    let Some(host) = lookup_host(hwnd) else {
        // SAFETY: 无宿主注册时原样转发。
        return unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
    };
    match umsg {
        WM_GETMINMAXINFO => {
            // SAFETY: 原样转发并读取系统提供的 MINMAXINFO。
            let result = unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
            if lparam.0 != 0 {
                // SAFETY: 系统派发 WM_GETMINMAXINFO 时 lparam 指向本次调用有效的可写结构。
                let info = unsafe {
                    &mut *(lparam.0 as *mut windows::Win32::UI::WindowsAndMessaging::MINMAXINFO)
                };
                super::update_min_track_size(hwnd, info, host.font.get());
            }
            result
        }
        WM_NCDESTROY => {
            // SAFETY: 销毁时先摘除子类，避免悬挂回调。
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(panel_subclass_proc), uidsubclass) };
            host.main_destroyed.set(true);
            host.cleanup_resources_and_mark(true);
            // SAFETY: 将 WM_NCDESTROY 继续向下转发。
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        WM_PANEL_DISPATCH => {
            host.process_native_pending();
            // SAFETY: 继续向下转发自定义消息。
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        WM_MOUSEMOVE => {
            // 先让 GPUI 原消息链处理，再观察进出；不修改 wparam/lparam 或返回值。
            // SAFETY: 原样转发，不抢占 GPUI 消息处理。
            let result = unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
            host.handle_panel_pointer_move(hwnd, false);
            result
        }
        WM_NCMOUSEMOVE | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN => {
            // SAFETY: 原样转发，不抢占 GPUI 消息处理。
            let result = unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
            host.handle_panel_pointer_move(hwnd, true);
            result
        }
        WM_MOUSELEAVE | WM_NCMOUSELEAVE => {
            // SAFETY: 原样转发。
            let result = unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
            let left = if umsg == WM_MOUSELEAVE {
                PanelTrackingKind::Client
            } else {
                PanelTrackingKind::NonClient
            };
            host.handle_panel_pointer_leave_message(hwnd, left);
            result
        }
        WM_CAPTURECHANGED => {
            // SAFETY: 原样转发。
            let result = unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
            host.handle_panel_pointer_capture_changed(hwnd);
            result
        }
        WM_ENTERSIZEMOVE => {
            if host.programmatic_depth.get() == 0 && !host.main_destroyed.get() {
                host.interactive.set(true);
                host.saw_moving.set(false);
                host.saw_sizing.set(false);
                host.initial_rect.set(native::window_outer(hwnd).ok());
                host.panel_tracking_kind.set(PanelTrackingKind::None);
            }
            // SAFETY: 原样转发。
            let result = unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
            if host.interactive.get() {
                host.enqueue_native(HostInput::MoveResize(true));
            }
            result
        }
        WM_MOVING => {
            if host.interactive.get() && host.programmatic_depth.get() == 0 {
                host.saw_moving.set(true);
                if lparam.0 != 0 {
                    // SAFETY: WM_MOVING 的 RECT 由系统在本次调用期间提供，只复制不修改。
                    let rect = unsafe { *(lparam.0 as *const RECT) };
                    host.preview_move(Rect {
                        left: rect.left,
                        top: rect.top,
                        right: rect.right,
                        bottom: rect.bottom,
                    });
                }
            }
            // SAFETY: 原样转发，不拦截系统移动。
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        WM_SIZING => {
            if host.interactive.get() && host.programmatic_depth.get() == 0 {
                host.saw_sizing.set(true);
            }
            // SAFETY: 原样转发，不拦截系统缩放。
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        WM_EXITSIZEMOVE => {
            host.end_preview();
            // SAFETY: 先让原窗口过程完成退出，再读取最终外框。
            let result = unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
            if host.interactive.replace(false) {
                let saw_moving = host.saw_moving.replace(false);
                let saw_sizing = host.saw_sizing.replace(false);
                let initial = host.initial_rect.take();
                if host.programmatic_depth.get() == 0 {
                    if let (Some(initial), Some(current)) =
                        (initial, native::window_outer(hwnd).ok())
                    {
                        let monitor = native::capture_monitor_for_rect(current).ok();
                        let outcome =
                            native::classify_user_move(saw_moving, saw_sizing, initial, current);
                        let input = match outcome {
                            super::types::UserMoveOutcome::Moved => {
                                HostInput::Panel(PanelInput::UserMoveFinished {
                                    outer: current,
                                    monitor,
                                })
                            }
                            super::types::UserMoveOutcome::Resized => {
                                HostInput::Panel(PanelInput::UserResizeFinished {
                                    outer: current,
                                    monitor,
                                })
                            }
                            super::types::UserMoveOutcome::Canceled => {
                                HostInput::Panel(PanelInput::UserMoveCanceled { outer: current })
                            }
                        };
                        host.enqueue_native(input);
                    }
                }
                host.enqueue_native(HostInput::MoveResize(false));
                host.panel_tracking_kind.set(PanelTrackingKind::None);
                host.enqueue_native(HostInput::SyncPanelPointer);
            }
            result
        }
        WM_TIMER => {
            let id = wparam.0;
            let fired = match host.inner.try_borrow_mut() {
                Ok(mut inner) => find_active_timer(&inner.timer_armed_ids, id).and_then(|timer| {
                    let index = timer.index();
                    if inner.timer_armed_ids[index] == Some(id) {
                        let generation = inner.timer_generations[index].take();
                        inner.timer_armed_ids[index] = None;
                        generation.map(|generation| (timer, generation))
                    } else {
                        None
                    }
                }),
                Err(_) => None,
            };
            if let Some((timer, generation)) = fired {
                // 当前布防身份匹配：停掉周期计时，后续由状态机 StartTimer 决定是否重排。
                // SAFETY: 仅取消刚触发的当前窗口计时器。
                let _ = unsafe { KillTimer(Some(hwnd), id) };
                host.enqueue_native(HostInput::Panel(PanelInput::TimerFired {
                    timer,
                    generation,
                }));
            }
            // 未匹配活跃身份的 WM_TIMER 属于已被重排/取消的旧布防，忽略且不触碰新计时器。
            // SAFETY: 原样转发。
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            // SAFETY: 原样转发，让窗口先完成 DPI/显示调整。
            let result = unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
            host.sync_environment_from_hwnd();
            result
        }
        _ => {
            // SAFETY: 其他消息原样转发。
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
    }
}

unsafe extern "system" fn indicator_subclass_proc(
    hwnd: HWND,
    umsg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uidsubclass: usize,
    _refdata: usize,
) -> LRESULT {
    let Some(host) = lookup_host(hwnd) else {
        // SAFETY: 无宿主注册时原样转发。
        return unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) };
    };
    match umsg {
        WM_NCHITTEST => {
            let point = lparam_point(lparam);
            if !host.previewing.get() && host.indicator_hit_test(hwnd, point) {
                LRESULT(HTCLIENT as isize)
            } else {
                // 严格限制在原投影范围内，不扩大触发区。
                LRESULT(HTTRANSPARENT as isize)
            }
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEMOVE => {
            if host.previewing.get() {
                return LRESULT(0);
            }
            host.arm_indicator_tracking(hwnd);
            if !host.indicator_pointer_inside.replace(true) {
                host.enqueue_native(HostInput::ProbeFullscreen);
                host.enqueue_native(HostInput::Panel(PanelInput::PointerEnter));
            }
            // SAFETY: 原样转发鼠标消息。
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        WM_MOUSELEAVE => {
            host.indicator_tracking.set(false);
            if host.indicator_pointer_inside.replace(false) {
                host.enqueue_native(HostInput::Panel(PanelInput::PointerLeave));
            }
            // SAFETY: 原样转发。
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        WM_PRINTCLIENT => {
            host.paint_indicator(hwnd, HDC(wparam.0 as *mut _));
            LRESULT(0)
        }
        WM_PAINT => {
            // SAFETY: 窗口有效，BeginPaint 和 EndPaint 配对。
            unsafe {
                let mut paint = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut paint);
                host.paint_indicator(hwnd, hdc);
                let _ = EndPaint(hwnd, &paint);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            // SAFETY: 销毁时摘除指示线子类。
            let _ =
                unsafe { RemoveWindowSubclass(hwnd, Some(indicator_subclass_proc), uidsubclass) };
            if let Ok(mut inner) = host.inner.try_borrow_mut() {
                if inner.indicator_hwnd == Some(hwnd) {
                    inner.indicator_hwnd = None;
                    inner.indicator_layout = None;
                }
            }
            // 窗口销毁回调结束前局部 Rc 保持宿主存活；移除注册所有权避免泄漏。
            unregister_host(hwnd);
            // SAFETY: 将 WM_NCDESTROY 继续向下转发。
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
        _ => {
            // SAFETY: 其他消息原样转发。
            unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "migration-fixture")]
    mod z_order {
        use super::*;
        use crate::platform::windows::panel::{HOVER_DELAY_MS, LEAVE_DELAY_MS, TRANSITION_MS};
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, SetActiveWindow};
        use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GW_HWNDPREV};

        struct TestWindow(HWND);

        impl TestWindow {
            fn new() -> Self {
                // SAFETY: 仅创建本线程持有的无内容测试窗口，初始隐藏。
                Self(
                    unsafe {
                        CreateWindowExW(
                            WS_EX_TOOLWINDOW,
                            w!("STATIC"),
                            PCWSTR::null(),
                            WS_POPUP,
                            0,
                            0,
                            160,
                            160,
                            None,
                            None,
                            None,
                            None,
                        )
                    }
                    .unwrap(),
                )
            }

            fn cover(&self, panel: &Self, rect: Rect) {
                // SAFETY: 两个 HWND 都由测试线程持有。隐藏窗口的相对位置不确定，
                // 显式把面板排在遮挡窗之后，并在触发业务代码前验证此条件。
                unsafe {
                    SetWindowPos(
                        self.0,
                        Some(HWND_TOP),
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_SHOWWINDOW | SWP_NOACTIVATE,
                    )
                    .unwrap();
                    SetWindowPos(
                        panel.0,
                        Some(self.0),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    )
                    .unwrap();
                }
                assert!(panel.below(self.0), "未建立测试遮挡关系");
            }

            fn below(&self, expected: HWND) -> bool {
                let mut current = self.0;
                for _ in 0..1024 {
                    // SAFETY: 只比较上层窗口句柄，遍历有界且不读取其他窗口内容。
                    let Ok(previous) = (unsafe { GetWindow(current, GW_HWNDPREV) }) else {
                        break;
                    };
                    if previous == expected {
                        return true;
                    }
                    current = previous;
                }
                false
            }
        }

        impl Drop for TestWindow {
            fn drop(&mut self) {
                // SAFETY: 本线程创建并唯一持有测试窗口。
                unsafe { DestroyWindow(self.0) }.unwrap();
            }
        }

        #[test]
        fn first_nonactivating_show_verifies_the_temporary_layer_without_animation() {
            let panel = TestWindow::new();
            let _other = TestWindow::new();
            let host = HostState::new(panel.0, None).unwrap();
            host.set_reduced_motion(true).unwrap();
            let monitor = host.current_monitor().unwrap();
            let outer = Rect {
                left: monitor.work.left,
                top: monitor.work.top + 100,
                right: monitor.work.left + 160,
                bottom: monitor.work.top + 260,
            };
            host.set_dock_target(Some(DockTarget {
                edge: DockEdge::Left,
                outer,
                monitor,
            }))
            .unwrap();
            let report = host
                .show_at_outer(outer, ShowActivation::NoActivate)
                .unwrap();
            assert!(report.visible && report.topmost && !report.animated);
            assert!(host.is_topmost() && !host.snapshot().pinned);
            host.run_panel_input(PanelInput::HardHide).unwrap();
            assert!(!host.is_topmost());
            host.shutdown_native();
        }

        #[test]
        fn edge_hover_raises_above_cover_without_activating_or_pinning() {
            let panel = TestWindow::new();
            let cover = TestWindow::new();
            let host = HostState::new(panel.0, None).unwrap();
            host.set_reduced_motion(true).unwrap();
            let monitor = host.current_monitor().unwrap();
            let x = monitor.work.left;
            let y = monitor.work.top + 100;
            let outer = Rect {
                left: x,
                top: y,
                right: x + 160,
                bottom: y + 160,
            };
            host.set_dock_target(Some(DockTarget {
                edge: DockEdge::Left,
                outer,
                monitor,
            }))
            .unwrap();
            host.show_at_outer(outer, ShowActivation::NoActivate)
                .unwrap();
            host.run_panel_input(PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            })
            .unwrap();
            cover.cover(&panel, outer);
            let handle = host.inner.borrow().indicator_hwnd.unwrap();
            assert!(cover.below(handle));
            // SAFETY: 将本线程的普通测试窗口设为活动窗口，模拟用户在其他窗口输入。
            let _ = unsafe { SetActiveWindow(cover.0) };
            assert_eq!(unsafe { GetActiveWindow() }, cover.0);
            host.run_panel_input(PanelInput::PointerEnter).unwrap();
            fire(&host, PanelTimer::HoverReveal, HOVER_DELAY_MS);
            assert!(host.presented());
            assert!(cover.below(panel.0), "展开的窗口可见但被普通窗口遮挡");
            assert!(!host.snapshot().pinned);
            assert!(!host.snapshot().pin_requested);
            assert_eq!(unsafe { GetActiveWindow() }, cover.0);
            assert!(host.toggle_pinned().unwrap().topmost);
            assert!(!host.toggle_pinned().unwrap().topmost);
            // 同一实例先置顶、取消，再连续移入移出。前台应用在面板展开后重新排到普通层顶部。
            for round in 1..=6 {
                host.run_panel_input(PanelInput::PanelPointerEnter).unwrap();
                host.run_panel_input(PanelInput::PanelPointerLeave).unwrap();
                fire(&host, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS);
                assert!(!host.presented());
                assert!(!host.is_topmost(), "收起后临时层级应释放");
                host.run_panel_input(PanelInput::PointerEnter).unwrap();
                fire(&host, PanelTimer::HoverReveal, HOVER_DELAY_MS);
                assert!(host.presented());
                // SAFETY: 仅抬高本线程创建的普通遮挡窗，不再调整面板本身。
                unsafe {
                    SetWindowPos(
                        cover.0,
                        Some(HWND_TOP),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    )
                }
                .unwrap();
                assert!(
                    cover.below(panel.0),
                    "第 {round} 轮：取消置顶后再次悬停，面板被前台应用遮挡"
                );
                assert!(!host.snapshot().pinned);
                assert!(!host.snapshot().pin_requested);
                assert_eq!(unsafe { GetActiveWindow() }, cover.0);
                if round % 2 == 0 {
                    assert!(host.toggle_pinned().unwrap().verified);
                    assert!(host.snapshot().pinned);
                    assert!(host.toggle_pinned().unwrap().verified);
                    assert!(!host.snapshot().pinned);
                }
            }
            host.shutdown_native();
        }

        // 只推进当前宿主的单调计时基准，走实际计时器到期及 RequestShow 路径。
        fn fire(host: &HostState, timer: PanelTimer, delay_ms: u64) {
            let generation = host.inner.borrow().state.active_timer(timer).unwrap();
            host.inner.borrow_mut().clock -= std::time::Duration::from_millis(delay_ms + 1);
            host.run_panel_input(PanelInput::TimerFired { timer, generation })
                .unwrap();
        }

        #[test]
        fn hover_layer_ends_on_undock_hide_and_shutdown_but_pin_survives() {
            let panel = TestWindow::new();
            let host = HostState::new(panel.0, None).unwrap();
            let monitor = host.current_monitor().unwrap();
            let outer = Rect {
                left: monitor.work.left,
                top: monitor.work.top + 60,
                right: monitor.work.left + 160,
                bottom: monitor.work.top + 220,
            };
            let target = DockTarget {
                edge: DockEdge::Left,
                outer,
                monitor,
            };
            host.expand_from_edge(target.clone()).unwrap();
            // 模拟展开期间被系统降回普通层，完成动画时应恢复临时层级。
            assert!(!host.apply_topmost(false).unwrap());
            fire(&host, PanelTimer::Animation, TRANSITION_MS);
            assert!(host.is_topmost() && !host.snapshot().pinned);
            host.set_dock_target(None).unwrap();
            assert!(host.presented() && !host.is_topmost());
            host.expand_from_edge(target.clone()).unwrap();
            host.run_panel_input(PanelInput::HardHide).unwrap();
            assert!(!host.is_topmost() && !host.presented());
            host.expand_from_edge(target.clone()).unwrap();
            let pin = host.toggle_pinned().unwrap();
            assert!(pin.requested && pin.verified && pin.changed);
            host.set_dock_target(None).unwrap();
            assert!(host.snapshot().pinned && host.is_topmost());
            host.toggle_pinned().unwrap();
            host.expand_from_edge(target).unwrap();
            fire(&host, PanelTimer::Animation, TRANSITION_MS);
            assert!(host.is_topmost());
            host.shutdown_native();
            assert!(!native::is_window_topmost(panel.0));
        }

        #[test]
        fn same_frame_show_raises_existing_unpinned_window() {
            let panel = TestWindow::new();
            let cover = TestWindow::new();
            let host = HostState::new(panel.0, None).unwrap();
            let outer = host.window_outer().unwrap();
            host.show_at_outer(outer, ShowActivation::NoActivate)
                .unwrap();
            cover.cover(&panel, outer);
            host.show_at_outer(outer, ShowActivation::NoActivate)
                .unwrap();
            assert!(cover.below(panel.0), "已有面板未回到普通窗口前方");
            assert!(!host.is_topmost());
            host.shutdown_native();
        }
    }

    fn edge_rect(left: i32) -> Rect {
        Rect {
            left,
            top: 0,
            right: left + 100,
            bottom: 100,
        }
    }

    #[test]
    fn 每次计时器布防分配唯一身份且旧消息不被匹配() {
        let mut next = TIMER_ID_BASE;
        let mut active = [None; 4];
        let first = allocate_timer_id(&mut next, &active);
        active[PanelTimer::HoverReveal.index()] = Some(first);
        assert_eq!(
            find_active_timer(&active, first),
            Some(PanelTimer::HoverReveal)
        );

        // 同槽重排得到不同身份；旧 WM_TIMER 的 ID 不再匹配。
        let second = allocate_timer_id(&mut next, &active);
        assert_ne!(first, second);
        active[PanelTimer::HoverReveal.index()] = Some(second);
        assert_eq!(find_active_timer(&active, first), None);
        assert_eq!(
            find_active_timer(&active, second),
            Some(PanelTimer::HoverReveal)
        );
        assert_eq!(find_active_timer(&active, second + 1), None);

        // 取消后旧 ID 同样不匹配，且新槽位不会复用仍活跃的 ID。
        active[PanelTimer::HoverReveal.index()] = None;
        assert_eq!(find_active_timer(&active, second), None);
        active[PanelTimer::LeaveCollapse.index()] = Some(second);
        let third = allocate_timer_id(&mut next, &active);
        assert_ne!(third, second);
        active[PanelTimer::LeaveCollapse.index()] = Some(third);
        assert_eq!(
            find_active_timer(&active, third),
            Some(PanelTimer::LeaveCollapse)
        );
        assert_eq!(find_active_timer(&active, second), None);
    }

    #[test]
    fn 卸载或销毁失败时保守保留注册所有权() {
        assert!(!should_unregister_after_teardown(false, false));
        assert!(should_unregister_after_teardown(true, false));
        assert!(should_unregister_after_teardown(false, true));
        assert!(should_unregister_after_teardown(true, true));
    }

    #[test]
    fn 所有权注册表保活外部释放并支持幂等注销() {
        let mut registry: OwnedRegistry<u32> = OwnedRegistry::new();
        let value = Rc::new(7u32);
        assert!(registry.insert(1, value.clone()).is_none());
        drop(value);
        let looked = registry.get(1).expect("registry owns value");
        assert_eq!(*looked, 7);
        assert_eq!(Rc::strong_count(&looked), 2);
        drop(looked);
        let removed = registry.remove(1).expect("first remove");
        assert_eq!(*removed, 7);
        assert!(registry.remove(1).is_none());
        assert!(registry.get(1).is_none());
    }

    #[test]
    fn 原生输入队列有界合并且关键显隐移动保序保留() {
        let mut pending = VecDeque::new();
        assert!(!enqueue_bounded_input(
            &mut pending,
            HostInput::ProbeFullscreen
        ));
        assert!(!enqueue_bounded_input(
            &mut pending,
            HostInput::ProbeFullscreen
        ));
        assert_eq!(pending.len(), 1);
        assert!(!enqueue_bounded_input(
            &mut pending,
            HostInput::Panel(PanelInput::PointerEnter)
        ));
        assert!(!enqueue_bounded_input(
            &mut pending,
            HostInput::Panel(PanelInput::PointerLeave)
        ));
        assert_eq!(pending.len(), 2);
        assert!(matches!(
            pending[1],
            HostInput::Panel(PanelInput::PointerLeave)
        ));
        assert!(!enqueue_bounded_input(
            &mut pending,
            HostInput::Panel(PanelInput::ExplicitHide {
                pointer_inside_trigger: false
            })
        ));
        assert!(!enqueue_bounded_input(
            &mut pending,
            HostInput::Panel(PanelInput::UserMoveFinished {
                outer: edge_rect(10),
                monitor: None,
            })
        ));
        assert_eq!(pending.len(), 4);
        assert!(matches!(
            pending[2],
            HostInput::Panel(PanelInput::ExplicitHide { .. })
        ));
        assert!(matches!(
            pending[3],
            HostInput::Panel(PanelInput::UserMoveFinished { .. })
        ));
    }

    #[test]
    fn 主窗指针进出边沿去重并覆盖非客户区与捕获变化() {
        // 真实边沿只产生一次投递，重复消息或客户区/非客户区切换不重复触发。
        assert_eq!(panel_pointer_edge(false, false), None);
        assert_eq!(panel_pointer_edge(true, true), None);
        assert_eq!(
            panel_pointer_edge(false, true),
            Some(PanelPointerEdge::Enter)
        );
        assert_eq!(
            panel_pointer_edge(true, false),
            Some(PanelPointerEdge::Leave)
        );
        // 模拟：进入客户区 -> 进入非客户区（仍在窗口内）-> 离开窗口 -> 捕获重判仍在窗外 -> 重新进入。
        let mut inside = false;
        let mut delivered = Vec::new();
        for next_inside in [true, true, true, false, false, true] {
            if let Some(edge) = panel_pointer_edge(inside, next_inside) {
                delivered.push(edge);
                inside = next_inside;
            }
        }
        assert_eq!(
            delivered,
            vec![
                PanelPointerEdge::Enter,
                PanelPointerEdge::Leave,
                PanelPointerEdge::Enter
            ]
        );
    }

    #[test]
    fn 同步主窗指针仅按状态差异投递且切换时清除旧输入() {
        // 锚点同步比较状态机已知值与当前实际是否在最终面板内。
        assert_eq!(panel_pointer_edge(false, false), None);
        assert_eq!(panel_pointer_edge(true, true), None);
        assert_eq!(
            panel_pointer_edge(false, true),
            Some(PanelPointerEdge::Enter)
        );
        assert_eq!(
            panel_pointer_edge(true, false),
            Some(PanelPointerEdge::Leave)
        );

        let mut queue = VecDeque::from([
            HostInput::Panel(PanelInput::PanelPointerEnter),
            HostInput::Panel(PanelInput::PanelPointerLeave),
            HostInput::SyncPanelPointer,
            HostInput::ProbeFullscreen,
            HostInput::Panel(PanelInput::PointerEnter),
            HostInput::Panel(PanelInput::PointerLeave),
            HostInput::Panel(PanelInput::ExplicitShow { activated: true }),
            HostInput::Panel(PanelInput::UserMoveFinished {
                outer: edge_rect(2),
                monitor: None,
            }),
        ]);
        purge_queued_inputs(&mut queue, is_panel_pointer_host_input);
        assert_eq!(queue.len(), 5);
        assert!(matches!(queue[0], HostInput::ProbeFullscreen));
        assert!(matches!(
            queue[1],
            HostInput::Panel(PanelInput::PointerEnter)
        ));
        assert!(matches!(
            queue[2],
            HostInput::Panel(PanelInput::PointerLeave)
        ));
        assert!(matches!(
            queue[3],
            HostInput::Panel(PanelInput::ExplicitShow { .. })
        ));
        assert!(matches!(
            queue[4],
            HostInput::Panel(PanelInput::UserMoveFinished { .. })
        ));

        purge_queued_inputs(&mut queue, is_indicator_pointer_host_input);
        assert_eq!(queue.len(), 3);
        assert!(matches!(queue[0], HostInput::ProbeFullscreen));
        assert!(matches!(
            queue[1],
            HostInput::Panel(PanelInput::ExplicitShow { .. })
        ));
        assert!(matches!(
            queue[2],
            HostInput::Panel(PanelInput::UserMoveFinished { .. })
        ));
    }

    #[test]
    fn 原生输入队列达到上限时保留关键事件并返回溢出信号() {
        let mut pending = VecDeque::new();
        for index in 0..HOST_PENDING_LIMIT {
            assert!(!enqueue_bounded_input(
                &mut pending,
                HostInput::Panel(PanelInput::UserMoveFinished {
                    outer: edge_rect(index as i32),
                    monitor: None,
                })
            ));
        }
        assert_eq!(pending.len(), HOST_PENDING_LIMIT);
        let overflowed = enqueue_bounded_input(
            &mut pending,
            HostInput::Panel(PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            }),
        );
        assert!(overflowed);
        assert_eq!(pending.len(), HOST_PENDING_LIMIT);
        assert!(matches!(
            pending.back(),
            Some(HostInput::Panel(PanelInput::ExplicitHide { .. }))
        ));
        // 满载且全为关键事件时，冗余事件不挤掉关键事件，只报告溢出。
        let coalescable_overflow =
            enqueue_bounded_input(&mut pending, HostInput::Panel(PanelInput::PointerEnter));
        assert!(coalescable_overflow);
        assert_eq!(pending.len(), HOST_PENDING_LIMIT);
        assert!(matches!(
            pending.back(),
            Some(HostInput::Panel(PanelInput::ExplicitHide { .. }))
        ));
    }
}
