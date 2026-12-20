//! 面板原生窗口与状态机共享的数据类型。
//!
//! 所有坐标均为 Win32 物理像素，使用现有 `placement::Rect` 表达；本模块不包含
//! 吸附比例换算、位置归一化或持久化逻辑。

use crate::platform::windows::placement::Rect;
use crate::services::preferences::DockEdge as PreferenceDockEdge;

/// 可停靠边缘；底边只限位，不参与停靠。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockEdge {
    Top,
    Left,
    Right,
}

impl DockEdge {
    /// 稳定的小写标识，供日志、事件或上层存储适配使用。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

impl From<PreferenceDockEdge> for DockEdge {
    fn from(edge: PreferenceDockEdge) -> Self {
        match edge {
            PreferenceDockEdge::Top => Self::Top,
            PreferenceDockEdge::Left => Self::Left,
            PreferenceDockEdge::Right => Self::Right,
        }
    }
}

impl From<DockEdge> for PreferenceDockEdge {
    fn from(edge: DockEdge) -> Self {
        match edge {
            DockEdge::Top => Self::Top,
            DockEdge::Left => Self::Left,
            DockEdge::Right => Self::Right,
        }
    }
}

/// 显示器稳定标识包装（来自 `MONITORINFOEXW.szDevice`）。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MonitorId(pub String);

impl MonitorId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 捕获到的显示器信息：稳定标识、完整外框、工作区、有效 DPI 与主屏标记。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorInfo {
    pub id: MonitorId,
    pub bounds: Rect,
    pub work: Rect,
    pub dpi: u32,
    pub primary: bool,
}

/// 停靠目标：停靠边、展开后的目标物理外框与所在显示器。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockTarget {
    pub edge: DockEdge,
    pub outer: Rect,
    pub monitor: MonitorInfo,
}

/// 交互保护状态；任意一项为真时暂停贴边自动收起。
///
/// 调用方负责把输入法组合、选区拖动、菜单、弹层、文件对话框、窗口移动缩放、
/// 热键录制、未完成提交以及有内容的文本编辑映射到对应项。自动聚焦空搜索框
/// 不应设置 `text_editing`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InteractionProtection {
    pub menu_open: bool,
    pub modal_open: bool,
    pub file_dialog_open: bool,
    pub ime_composing: bool,
    pub selection_dragging: bool,
    pub account_reordering: bool,
    pub window_move_resize: bool,
    pub hotkey_recording: bool,
    pub pending_commit: bool,
    pub text_editing: bool,
}

impl InteractionProtection {
    /// 是否存在任何交互保护。
    pub fn is_protected(&self) -> bool {
        self.menu_open
            || self.modal_open
            || self.file_dialog_open
            || self.ime_composing
            || self.selection_dragging
            || self.account_reordering
            || self.window_move_resize
            || self.hotkey_recording
            || self.pending_commit
            || self.text_editing
    }
}

/// 可见性维度：完全隐藏、边缘指示、展开与过渡中。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Hidden,
    Indicator,
    Expanded,
    Transitioning,
}

/// 原生面板计时器种类；每种计时器均有独立世代号用于防抖。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PanelTimer {
    HoverReveal,
    LeaveCollapse,
    Animation,
    FullscreenGuard,
}

impl PanelTimer {
    pub(crate) fn index(self) -> usize {
        match self {
            Self::HoverReveal => 0,
            Self::LeaveCollapse => 1,
            Self::Animation => 2,
            Self::FullscreenGuard => 3,
        }
    }
}

/// 显示时是否请求前台激活。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShowActivation {
    Activate,
    NoActivate,
}

/// 触发显示的来源，供上层区分显式唤出与边缘非激活展开。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShowSource {
    Explicit,
    EdgeHover,
    PointerReturn,
}

/// 隐藏原因：主动收起与自动收起在保护/回弹处理上不同。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HideCause {
    Explicit,
    Auto,
}

/// 用户交互移动/缩放分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserMoveOutcome {
    Moved,
    Resized,
    Canceled,
}

/// 边缘手柄样式，颜色为 0xRRGGBB，系统高对比度优先。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndicatorStyle {
    pub logical_thickness: u32,
    pub color: u32,
    pub hover_color: u32,
    pub alpha: u8,
    pub hover_alpha: u8,
    pub contrast: Option<(u32, u32)>,
}

impl IndicatorStyle {
    /// 预览和收起后的命中测试使用相同的厚度范围。
    pub fn normalized(mut self) -> Self {
        self.logical_thickness = self.logical_thickness.clamp(
            super::geometry::MIN_INDICATOR_LOGICAL_THICKNESS,
            super::geometry::MAX_INDICATOR_LOGICAL_THICKNESS,
        );
        self
    }
}

impl Default for IndicatorStyle {
    fn default() -> Self {
        Self {
            logical_thickness: crate::platform::windows::placement::INDICATOR_LOGICAL_PIXELS,
            color: 0x5147da,
            hover_color: 0x2164ed,
            alpha: 240,
            hover_alpha: 255,
            contrast: None,
        }
    }
}

/// 指示线原生布局：仅覆盖原窗口沿边投影范围，并已避开任务栏。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndicatorLayout {
    pub edge: DockEdge,
    pub rect: Rect,
    pub thickness_px: i32,
    pub dpi: u32,
    pub monitor_id: MonitorId,
}

/// 状态机输入。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelInput {
    /// 显式显示；激活显示与非激活展开分别传入 true/false。
    ExplicitShow { activated: bool },
    /// 主动收起；`pointer_inside_trigger` 为真时进入防回弹锁存。
    ExplicitHide { pointer_inside_trigger: bool },
    /// 托盘左键/热键切换：展开时主动收起，隐藏时显式激活显示。
    ToggleRequested { pointer_inside_trigger: bool },
    /// 强制完全隐藏（恢复默认位置、关闭/退出等，不保留指示线）。
    HardHide,
    /// 指针进入指示线原范围。
    PointerEnter,
    /// 指针离开指示线原范围。
    PointerLeave,
    /// 指针进入展开面板。
    PanelPointerEnter,
    /// 指针离开展开面板。
    PanelPointerLeave,
    /// 面板失去焦点（由上层失焦复查后输入）。
    FocusLost,
    /// 面板重新获得焦点。
    PanelFocusGained,
    /// 计时器到期；世代不匹配时由状态机忽略。
    TimerFired { timer: PanelTimer, generation: u64 },
    /// 动画帧推进请求；使用状态机内部时间基准。
    TransitionTick { generation: u64 },
    /// 图钉层级变更（值为实际核验后的层级）。
    SetPinned { pinned: bool },
    /// 更新交互保护状态。
    SetProtection(InteractionProtection),
    /// 更新停靠边、目标外框与显示器；None 表示解除停靠。
    SetDock { target: Option<DockTarget> },
    /// 更新当前目标物理外框（程序调整或位置恢复）。
    SetTargetOuter { outer: Rect },
    /// 指定显示器进入/退出前台全屏。
    SetFullscreen {
        monitor: MonitorId,
        fullscreen: bool,
    },
    /// 更新手柄逻辑厚度。
    SetIndicatorThickness { logical_px: u32 },
    /// 减少动态效果时直接切换状态。
    SetReducedMotion(bool),
    /// 用户交互移动结束（由原生子类区分后输入）。
    UserMoveFinished {
        outer: Rect,
        monitor: Option<MonitorInfo>,
    },
    /// 用户单纯缩放结束。
    UserResizeFinished {
        outer: Rect,
        monitor: Option<MonitorInfo>,
    },
    /// 用户移动取消（最终外框未变化）。
    UserMoveCanceled { outer: Rect },
    /// 显示设置、DPI 或窗口外框变化后同步环境。
    SyncEnvironment {
        outer: Rect,
        monitor: Option<MonitorInfo>,
    },
    /// 撤销计时、隐藏指示线并进入不可用状态。
    Shutdown,
}

/// 状态机输出与可转交 runtime 的原生事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelOutput {
    RequestShow {
        activation: ShowActivation,
        outer: Option<Rect>,
        source: ShowSource,
        already_visible: bool,
        generation: u64,
    },
    RequestHide {
        target: Visibility,
        edge: Option<DockEdge>,
        generation: u64,
    },
    /// None 清除窗口裁剪；Some(rect) 使用物理矩形裁剪（允许零面积）。
    ApplyClip {
        rect: Option<Rect>,
    },
    ShowIndicator {
        layout: IndicatorLayout,
        hovered: bool,
        generation: u64,
    },
    HideIndicator {
        generation: u64,
    },
    SetIndicatorHover {
        hovered: bool,
    },
    StartTimer {
        timer: PanelTimer,
        delay_ms: u64,
        generation: u64,
    },
    CancelTimer {
        timer: PanelTimer,
    },
    RequestFullscreenProbe {
        generation: u64,
    },
    VisibilityChanged {
        visibility: Visibility,
        settled: Visibility,
    },
    TransitionFinished {
        visibility: Visibility,
    },
    PinChanged {
        pinned: bool,
    },
    DockChanged {
        edge: Option<DockEdge>,
        outer: Option<Rect>,
        monitor: Option<MonitorInfo>,
    },
    UserMoveFinished {
        outer: Rect,
        monitor: Option<MonitorInfo>,
    },
    UserResizeFinished {
        outer: Rect,
        monitor: Option<MonitorInfo>,
    },
    UserMoveCanceled {
        outer: Rect,
    },
    FullscreenSuppressed {
        monitor: MonitorId,
        suppressed: bool,
    },
    EnvironmentChanged {
        outer: Rect,
        monitor: Option<MonitorInfo>,
    },
    /// 事件或原生输入队列达到上限时的显式错误通知。
    EventQueueOverflow {
        limit: usize,
    },
}

impl PanelOutput {
    /// 是否属于需要转交 runtime 的语义事件（定时器/裁剪等原生指令除外）。
    pub fn is_runtime_event(&self) -> bool {
        matches!(
            self,
            Self::RequestShow { .. }
                | Self::RequestHide { .. }
                | Self::VisibilityChanged { .. }
                | Self::TransitionFinished { .. }
                | Self::PinChanged { .. }
                | Self::DockChanged { .. }
                | Self::UserMoveFinished { .. }
                | Self::UserResizeFinished { .. }
                | Self::UserMoveCanceled { .. }
                | Self::FullscreenSuppressed { .. }
                | Self::EnvironmentChanged { .. }
                | Self::EventQueueOverflow { .. }
        )
    }
}

/// runtime 事件别名。
pub type PanelEvent = PanelOutput;

/// 显示操作结果报告。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowReport {
    pub outer: Rect,
    pub monitor: Option<MonitorInfo>,
    pub visible: bool,
    pub foreground: bool,
    pub topmost: bool,
    pub activation: ShowActivation,
    pub animated: bool,
}

/// 置顶切换核验报告。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinReport {
    pub requested: bool,
    pub topmost: bool,
    pub verified: bool,
    pub changed: bool,
}

/// 程序调整外框/尺寸后的报告。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameReport {
    pub outer: Rect,
    pub monitor: Option<MonitorInfo>,
    pub topmost: bool,
}

/// 面板状态快照，供 runtime 查询实际状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelSnapshot {
    pub visibility: Visibility,
    pub settled_visibility: Visibility,
    pub pin_requested: bool,
    /// 只反映用户图钉；边缘悬停的临时置顶层不计入。
    pub pinned: bool,
    pub dock: Option<DockTarget>,
    pub current_outer: Option<Rect>,
    pub indicator_visible: bool,
    pub fullscreen_suppressed: bool,
}
