//! 04E-2 设置页通用标签：仅绘制通用设置内容并上报意图。
//! 不直接操作系统或写文件；设置持久化、自启动、热键注册与更新检查由协调者处理。

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    canvas, div, fill, point, px, rgba, size, Bounds, Context, CursorStyle, DispatchPhase, Div,
    EventEmitter, FocusHandle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Render, Stateful, Subscription, Task, Window,
};
use keyden_core::settings::{Language, Settings, ThemeMode};

use crate::platform::windows::accelerator;
use crate::ui::theme::{
    button_border_color, filled_accent, hover_color, mix, muted_color, on_accent_color,
    panel_muted_color, separator_color, switch_track_color, track_color, InteractionGuard, Theme,
    TEXT_FONT_FAMILY,
};

/// 面板字体族：统一引用主题的微软雅黑常量。
const FONT_FAMILY: &str = TEXT_FONT_FAMILY;
/// 基准字号。
const FONT_SIZE: f32 = 13.;
/// 正文行高。
const LINE_HEIGHT: f32 = 18.;
/// 卡片圆角。
const CARD_RADIUS: f32 = 12.;
/// 卡片内边距。
const CARD_PADDING: f32 = 12.;
/// 内容左右内边距。
const CONTENT_PADDING_X: f32 = 12.;
/// 内容上下内边距。
const CONTENT_PADDING_Y: f32 = 12.;
/// 内容底部留白，保证最后一个控件完整滚入视口。
const CONTENT_PADDING_BOTTOM: f32 = 16.;
/// 卡片间距。
const CARD_GAP: f32 = 10.;
/// 卡片内分组间距。
const GROUP_GAP: f32 = 12.;
/// 组内标签与控件间距。
const GROUP_LABEL_GAP: f32 = 6.;
/// 行内间距。
const ROW_GAP: f32 = 10.;
/// 按钮高度。
const BUTTON_HEIGHT: f32 = 32.;
/// 按钮圆角。
const BUTTON_RADIUS: f32 = 9.;
/// 按钮左右内边距。
const BUTTON_PADDING_X: f32 = 12.;
/// 分段控件外框圆角。
const SEGMENT_RADIUS: f32 = 10.;
/// 分段选项圆角。
const SEGMENT_ITEM_RADIUS: f32 = 7.;
/// 分段控件最小高度。
const SEGMENT_MIN_HEIGHT: f32 = 34.;
/// 开关宽度。
const SWITCH_WIDTH: f32 = 40.;
/// 开关高度。
const SWITCH_HEIGHT: f32 = 22.;
/// 开关圆角。
const SWITCH_RADIUS: f32 = 11.;
/// 开关内边距与滑块间距。
const SWITCH_INSET: f32 = 2.;
/// 开关滑块直径。
const SWITCH_THUMB: f32 = 18.;
/// 滑块热区高度。
const SLIDER_HEIGHT: f32 = 26.;
/// 滑块左右内边距，避免外环贴住焦点描边。
const SLIDER_INSET_X: f32 = 8.;
/// 滑轨高度。
const SLIDER_TRACK_HEIGHT: f32 = 4.;
/// 滑轨圆角。
const SLIDER_TRACK_RADIUS: f32 = 2.;
/// 滑块外环半径。
const SLIDER_THUMB_RADIUS: f32 = 8.;
/// 滑块内圆半径。
const SLIDER_THUMB_INNER: f32 = 6.;
/// 字号下限。
const FONT_MIN: f64 = 0.85;
/// 字号上限。
const FONT_MAX: f64 = 1.30;
/// 字号步进。
const FONT_STEP: f64 = 0.05;
/// 字号防抖毫秒数。
const FONT_DEBOUNCE_MS: u64 = 200;
/// 通用页焦点停靠点：4 个页内控件 + 返回设置标签。
const GENERAL_FOCUS_COUNT: usize = 5;
/// 紧凑高度上限（逻辑像素）：340×400 等小窗口启用紧凑分组留白。
const COMPACT_HEIGHT_MAX: f32 = 420.;
/// 紧凑模式卡片内边距。
const COMPACT_CARD_PADDING: f32 = 10.;
/// 紧凑模式卡片内分组纵向间距。
const COMPACT_GROUP_GAP: f32 = 8.;
/// 紧凑模式分组标签与控件间距。
const COMPACT_GROUP_LABEL_GAP: f32 = 4.;
/// 手动排序值。
const SORT_MANUAL: &str = "manual";
/// 名称排序值。
const SORT_NAME: &str = "name";

/// 恢复默认窗口位置请求；独立事件避免扩展 GeneralEvent 影响既有订阅与匹配。
pub(crate) struct ResetWindowPosition;

/// 通用标签对外事件。
pub enum GeneralEvent {
    /// 切换主题模式。
    Theme(ThemeMode),
    /// 切换语言模式。
    Language(Language),
    /// 字号滑块停止后提交的缩放值。
    Font(f64),
    /// 切换排序模式。
    Sort(String),
    /// 切换开机自启。
    Autostart(bool),
    /// 切换热键开关或录制到新组合键。
    Hotkey { enabled: bool, accel: String },
    /// 请求检查更新。
    Update,
    /// 打开项目主页。
    Home,
    /// 打开新版本发布页。
    Release,
}

/// 固定中英文文案。
#[derive(Clone, Copy)]
struct Labels {
    theme: &'static str,
    theme_system: &'static str,
    theme_light: &'static str,
    theme_dark: &'static str,
    language: &'static str,
    lang_system: &'static str,
    font_size: &'static str,
    sort_order: &'static str,
    sort_manual: &'static str,
    sort_name: &'static str,
    sort_hint: &'static str,
    sort_hint_compact: &'static str,
    launch_at_login: &'static str,
    global_hotkey: &'static str,
    hotkey_record_enable: &'static str,
    hotkey_change: &'static str,
    hotkey_unset: &'static str,
    hotkey_current: &'static str,
    hotkey_hint: &'static str,
    hotkey_cancel_hint: &'static str,
    cli_title: &'static str,
    cli_hint: &'static str,
    about: &'static str,
    updates: &'static str,
    version: &'static str,
    check_update: &'static str,
    view_on_github: &'static str,
    view_release: &'static str,
    reset_window_position: &'static str,
}

impl Labels {
    fn new(zh: bool) -> Self {
        if zh {
            Self {
                theme: "主题",
                theme_system: "跟随系统",
                theme_light: "浅色",
                theme_dark: "深色",
                language: "语言",
                lang_system: "跟随系统",
                font_size: "字体大小",
                sort_order: "排序方式",
                sort_manual: "手动排序",
                sort_name: "按名称（A-Z）",
                sort_hint: "手动排序时可在列表中拖拽调整",
                sort_hint_compact: "手动排序时可拖拽调整",
                launch_at_login: "开机自启",
                global_hotkey: "全局热键",
                hotkey_record_enable: "录制并启用快捷键",
                hotkey_change: "更改",
                hotkey_unset: "未设置",
                hotkey_current: "当前组合键",
                hotkey_hint: "按下想要的组合键",
                hotkey_cancel_hint: "按 Esc 取消",
                cli_title: "命令行工具",
                cli_hint: "执行 cargo build -p keyden-cli 生成 keyden.exe，加入 PATH 即可使用",
                about: "关于",
                updates: "更新",
                version: "版本",
                check_update: "检查更新",
                view_on_github: "GitHub 主页",
                view_release: "查看新版本",
                reset_window_position: "恢复默认窗口位置",
            }
        } else {
            Self {
                theme: "Theme",
                theme_system: "System",
                theme_light: "Light",
                theme_dark: "Dark",
                language: "Language",
                lang_system: "System",
                font_size: "Font Size",
                sort_order: "Sort Order",
                sort_manual: "Manual",
                sort_name: "By name (A-Z)",
                sort_hint: "Drag accounts in the list to reorder when Manual is selected",
                sort_hint_compact: "Drag to reorder in Manual mode",
                launch_at_login: "Launch at login",
                global_hotkey: "Global Hotkey",
                hotkey_record_enable: "Record and enable shortcut",
                hotkey_change: "Change",
                hotkey_unset: "Not set",
                hotkey_current: "Current shortcut",
                hotkey_hint: "Press the desired key combination",
                hotkey_cancel_hint: "Esc to cancel",
                cli_title: "CLI",
                cli_hint: "Build keyden.exe with cargo build -p keyden-cli, then add it to PATH",
                about: "About",
                updates: "Updates",
                version: "Version",
                check_update: "Check for Updates",
                view_on_github: "View on GitHub",
                view_release: "View Release",
                reset_window_position: "Reset Window Position",
            }
        }
    }
}

/// 录制热键时只保留受支持的修饰键状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ModifierState {
    ctrl: bool,
    alt: bool,
    shift: bool,
    super_key: bool,
    function: bool,
}

/// 热键录制入口的三种界面状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HotkeyAction {
    /// 录制中：显示提示与 Esc 取消。
    Recording,
    /// 已启用：显示当前组合键与「更改」。
    Change,
    /// 未启用：明确提示录制会同时启用快捷键。
    RecordEnable,
}

/// 录制中优先显示录制态；否则按当前启用状态区分「更改」与「录制并启用」。
fn hotkey_action(recording: bool, enabled: bool) -> HotkeyAction {
    if recording {
        HotkeyAction::Recording
    } else if enabled {
        HotkeyAction::Change
    } else {
        HotkeyAction::RecordEnable
    }
}

/// 热键录制结果。
#[derive(Clone, Debug, PartialEq, Eq)]
enum HotkeyCapture {
    /// 继续录制，忽略当前按键。
    Ignore,
    /// Esc 取消录制。
    Cancel,
    /// 通过 accelerator::parse 校验的规范组合键文本。
    Accel(String),
}

/// 夹紧字号到 0.85..1.30；非有限值回退到 1.0。
fn clamp_font(scale: f64) -> f64 {
    if !scale.is_finite() {
        return 1.0;
    }
    scale.clamp(FONT_MIN, FONT_MAX)
}

/// 夹紧后对齐到 0.05 步进，并消除浮点尾差。
fn snap_font(scale: f64) -> f64 {
    let clamped = clamp_font(scale);
    ((clamped * 20.0).round() / 20.0).clamp(FONT_MIN, FONT_MAX)
}

/// 归一化滑块轨道比例到夹紧字号。
fn font_from_fraction(fraction: f64) -> f64 {
    let fraction = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };
    // 9 个步进区间映射到 0..=9 档，档位中点向上取整，避免先缩放再减 0.85 的二进制误差。
    let level = (fraction * 9.0).round() as i32;
    let scaled = FONT_MIN + level as f64 * FONT_STEP;
    (scaled * 100.0).round() / 100.0
}

/// 字号映射到 0..1 的滑块位置。
fn font_fraction(scale: f64) -> f32 {
    ((clamp_font(scale) - FONT_MIN) / (FONT_MAX - FONT_MIN)) as f32
}

/// 当前字号对应的 0..=9 档位。
fn font_level(scale: f64) -> i32 {
    (((snap_font(scale) - FONT_MIN) / FONT_STEP).round() as i32).clamp(0, 9)
}

/// 键盘调整滑块档位：方向键移动一档，Home/End 直达两端。
fn stepped_level(current: i32, key: &str) -> Option<i32> {
    let current = current.clamp(0, 9);
    match key {
        "left" | "down" => Some((current - 1).clamp(0, 9)),
        "right" | "up" => Some((current + 1).clamp(0, 9)),
        "home" => Some(0),
        "end" => Some(9),
        _ => None,
    }
}

/// 分段控件键盘步进：左右方向键循环，Home/End 直达两端。
fn segmented_step(key: &str, current: usize, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let current = current.min(count - 1);
    match key {
        "left" | "up" => Some((current + count - 1) % count),
        "right" | "down" => Some((current + 1) % count),
        "home" => Some(0),
        "end" => Some(count - 1),
        _ => None,
    }
}

/// 主题模式在分段控件中的顺序。
fn theme_index(mode: ThemeMode) -> usize {
    match mode {
        ThemeMode::System => 0,
        ThemeMode::Light => 1,
        ThemeMode::Dark => 2,
    }
}

/// 分段下标到主题模式；越界返回 None。
fn theme_at(index: usize) -> Option<ThemeMode> {
    match index {
        0 => Some(ThemeMode::System),
        1 => Some(ThemeMode::Light),
        2 => Some(ThemeMode::Dark),
        _ => None,
    }
}

/// 语言模式在分段控件中的顺序。
fn language_index(language: Language) -> usize {
    match language {
        Language::System => 0,
        Language::ZhCn => 1,
        Language::En => 2,
    }
}

/// 分段下标到语言模式；越界返回 None。
fn language_at(index: usize) -> Option<Language> {
    match index {
        0 => Some(Language::System),
        1 => Some(Language::ZhCn),
        2 => Some(Language::En),
        _ => None,
    }
}

/// 排序模式在分段控件中的顺序；未知历史值视为未选中手动项。
fn sort_index(current: &str) -> usize {
    if current == SORT_NAME {
        1
    } else {
        0
    }
}

/// 视口高度是否进入紧凑模式；非有限高度回退常规模式。
fn compact_height(viewport_height: f32) -> bool {
    viewport_height.is_finite() && viewport_height <= COMPACT_HEIGHT_MAX
}

/// 是否需要立即提交字号：鼠标拖动中，或键盘/防抖产生了待提交值。
fn should_commit_font(slider_dragging: bool, font_pending: Option<f64>) -> bool {
    slider_dragging || font_pending.is_some()
}

/// 通用页焦点循环：Tab 向后、Shift+Tab 向前，无焦点时按方向落到首尾；
/// 第 5 个停靠点（索引 4）表示返回设置标签栏。
fn next_focus_target(current: Option<usize>, count: usize, backward: bool) -> usize {
    if count == 0 {
        return 0;
    }
    match current {
        Some(index) if index < count => {
            if backward {
                (index + count - 1) % count
            } else {
                (index + 1) % count
            }
        }
        _ => {
            if backward {
                count - 1
            } else {
                0
            }
        }
    }
}

/// 圆周定位比例夹紧到 0..1。
fn slider_fraction(x: f32, origin_x: f32, width: f32) -> f64 {
    if !(width > 0.0) {
        return 0.0;
    }
    (((x - origin_x) / width) as f64).clamp(0.0, 1.0)
}

/// 窗口坐标下的矩形区域（滑块轨道或绘制时捕获的可见裁剪区）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct SliderRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl SliderRect {
    fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// 有限坐标且宽高为正才视为有效矩形。
    fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }

    /// 点是否在矩形内（含边界，与原轨道命中判断保持一致）；空/非法矩形不命中。
    fn contains(&self, x: f32, y: f32) -> bool {
        self.is_valid()
            && x.is_finite()
            && y.is_finite()
            && x >= self.x
            && x <= self.x + self.width
            && y >= self.y
            && y <= self.y + self.height
    }
}

/// 计算滑块轨道与可见裁剪区的交集；完全遮挡、非法或退化时返回 None。
fn visible_slider_rect(track: SliderRect, clip: SliderRect) -> Option<SliderRect> {
    if !track.is_valid() || !clip.is_valid() {
        return None;
    }
    let left = track.x.max(clip.x);
    let top = track.y.max(clip.y);
    let right = (track.x + track.width).min(clip.x + clip.width);
    let bottom = (track.y + track.height).min(clip.y + clip.height);
    let width = right - left;
    let height = bottom - top;
    if width > 0.0 && height > 0.0 {
        Some(SliderRect::new(left, top, width, height))
    } else {
        None
    }
}

/// MouseDown 命中：指针必须同时在原始轨道与实际可见裁剪区内；
/// 命中时返回轨道内归一化位置。拖出与松手不复用此判断。
fn slider_press_fraction(x: f32, y: f32, track: SliderRect, clip: SliderRect) -> Option<f64> {
    if !track.contains(x, y) {
        return None;
    }
    let visible = visible_slider_rect(track, clip)?;
    if !visible.contains(x, y) {
        return None;
    }
    Some(slider_fraction(x, track.x, track.width))
}

/// 规范化受支持键码；非字母数字或 F1..F24 返回 None。
fn canonical_key(key: &str) -> Option<String> {
    let bytes = key.as_bytes();
    if bytes.len() == 1 {
        let byte = bytes[0];
        if byte.is_ascii_alphabetic() {
            return Some((byte.to_ascii_uppercase() as char).to_string());
        }
        if byte.is_ascii_digit() {
            return Some((byte as char).to_string());
        }
        return None;
    }
    if bytes.len() >= 2 && (bytes[0] == b'F' || bytes[0] == b'f') {
        return Some(format!("F{}", &key[1..]));
    }
    None
}

/// 将一次按键转换并校验为热键录制结果；不读取或保存原始输入文本。
fn capture_hotkey(mods: ModifierState, key: &str) -> HotkeyCapture {
    if key.eq_ignore_ascii_case("escape") {
        return HotkeyCapture::Cancel;
    }
    if mods.function {
        return HotkeyCapture::Ignore;
    }
    let Some(key) = canonical_key(key) else {
        return HotkeyCapture::Ignore;
    };
    let mut parts: Vec<&str> = Vec::new();
    if mods.ctrl {
        parts.push("Ctrl");
    }
    if mods.alt {
        parts.push("Alt");
    }
    if mods.shift {
        parts.push("Shift");
    }
    if mods.super_key {
        parts.push("Super");
    }
    let candidate = if parts.is_empty() {
        key
    } else {
        format!("{}+{}", parts.join("+"), key)
    };
    if accelerator::parse(&candidate).is_ok() {
        HotkeyCapture::Accel(candidate)
    } else {
        HotkeyCapture::Ignore
    }
}

/// 仅当目标合法且与当前不同时返回下一排序模式，保证互斥选项不重复上报。
fn sort_choice(current: &str, target: &str) -> Option<String> {
    if target != SORT_MANUAL && target != SORT_NAME {
        return None;
    }
    if current == target {
        return None;
    }
    Some(target.to_owned())
}

/// 当前排序值是否选中指定选项。
fn is_sort_selected(current: &str, target: &str) -> bool {
    (target == SORT_MANUAL || target == SORT_NAME) && current == target
}

/// 通用设置视图。
pub struct GeneralView {
    settings: Settings,
    autostart: bool,
    theme: Theme,
    dark: bool,
    zh: bool,
    focus_handle: gpui::FocusHandle,
    theme_focus: FocusHandle,
    language_focus: FocusHandle,
    sort_focus: FocusHandle,
    slider_focus: FocusHandle,
    return_focus: Option<FocusHandle>,
    recording: bool,
    slider_dragging: bool,
    font_value: f64,
    font_pending: Option<f64>,
    /// 仅用于在重新拖动或刷新时取消防抖定时器。
    _font_task: Option<Task<()>>,
    /// 首次渲染时订阅录制焦点失焦与窗口失活，用于立即结束录制。
    blur_subscription: Option<Subscription>,
    activation_subscription: Option<Subscription>,
    status_message: String,
    release: bool,
}

impl GeneralView {
    /// 创建设置通用页视图。
    pub fn new(
        settings: Settings,
        autostart: bool,
        theme: Theme,
        dark: bool,
        zh: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let font_value = clamp_font(settings.font_scale);
        Self {
            settings,
            autostart,
            theme,
            dark,
            zh,
            focus_handle: cx.focus_handle(),
            theme_focus: cx.focus_handle(),
            language_focus: cx.focus_handle(),
            sort_focus: cx.focus_handle(),
            slider_focus: cx.focus_handle(),
            return_focus: None,
            recording: false,
            slider_dragging: false,
            font_value,
            font_pending: None,
            _font_task: None,
            blur_subscription: None,
            activation_subscription: None,
            status_message: String::new(),
            release: false,
        }
    }

    /// 用协调者给出的权威状态刷新显示；用于成功同步与失败回滚。
    pub fn refresh(
        &mut self,
        settings: Settings,
        autostart: bool,
        theme: Theme,
        dark: bool,
        zh: bool,
        cx: &mut Context<Self>,
    ) {
        self.font_value = clamp_font(settings.font_scale);
        self.settings = settings;
        self.autostart = autostart;
        self.theme = theme;
        self.dark = dark;
        self.zh = zh;
        self.slider_dragging = false;
        self.font_pending = None;
        self._font_task = None;
        cx.notify();
    }

    /// 记录设置标签栏的返回焦点，供 Tab 从页内回到标签栏。
    pub(super) fn set_return_focus(&mut self, handle: FocusHandle) {
        self.return_focus = Some(handle);
    }

    /// 标签聚焦后按 Tab 进入通用页：向后取首项，向前取末项（滑块）。
    pub(super) fn focus_content(
        &mut self,
        backward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = if backward {
            &self.slider_focus
        } else {
            &self.theme_focus
        };
        window.focus(handle, cx);
    }

    /// 在页内 4 个控件与设置标签栏之间循环；返回 false 时保留事件不消费。
    fn focus_next_control(
        &mut self,
        backward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let handles = [
            &self.theme_focus,
            &self.language_focus,
            &self.sort_focus,
            &self.slider_focus,
        ];
        let current = handles.iter().position(|handle| handle.is_focused(window));
        let target = next_focus_target(current, GENERAL_FOCUS_COUNT, backward);
        if target < handles.len() {
            window.focus(handles[target], cx);
            true
        } else if let Some(return_focus) = self.return_focus.as_ref() {
            window.focus(return_focus, cx);
            true
        } else {
            false
        }
    }

    /// 热键录制是否仍在进行且组件持有焦点；失焦即失效，避免残留录制态。
    pub fn recording(&self, window: &Window) -> bool {
        self.recording && self.focus_handle.is_focused(window)
    }

    /// 字号滑块是否正在鼠标拖动。
    pub fn dragging(&self) -> bool {
        self.slider_dragging
    }

    /// 是否存在尚未提交的字号编辑值。
    pub fn editing(&self) -> bool {
        self.font_pending.is_some()
    }

    /// 读取通用页交互保护条件：热键录制、滑块拖动与挂起字号编辑。
    pub fn interaction_guard(&self, window: &Window) -> InteractionGuard {
        InteractionGuard {
            recording: self.recording(window),
            dragging: self.dragging(),
            editing: self.editing(),
            ..InteractionGuard::default()
        }
    }

    /// 通用页是否处于任一交互保护状态。
    #[allow(dead_code)] // 供集成运行时读取，本树仅单测覆盖。
    pub fn interaction_protected(&self, window: &Window) -> bool {
        self.interaction_guard(window).protected()
    }

    /// 离开标签页或切换子页时结束临时交互，避免录制/拖动状态残留。
    pub(super) fn cancel_interactions(&mut self, cx: &mut Context<Self>) {
        let recording = self.recording;
        self.recording = false;
        self.finish_font_drag(cx);
        if recording {
            cx.notify();
        }
    }

    /// 展示更新检查结果；release 为真时显示 Release 按钮。
    pub fn status(&mut self, message: String, release: bool, cx: &mut Context<Self>) {
        self.status_message = message;
        self.release = release;
        cx.notify();
    }

    fn pick_theme(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        let was_recording = std::mem::take(&mut self.recording);
        if self.settings.theme == mode {
            if was_recording {
                cx.notify();
            }
            return;
        }
        self.settings.theme = mode;
        cx.emit(GeneralEvent::Theme(mode));
        cx.notify();
    }

    fn pick_language(&mut self, language: Language, cx: &mut Context<Self>) {
        let was_recording = std::mem::take(&mut self.recording);
        if self.settings.language == language {
            if was_recording {
                cx.notify();
            }
            return;
        }
        self.settings.language = language;
        cx.emit(GeneralEvent::Language(language));
        cx.notify();
    }

    fn pick_sort(&mut self, target: &'static str, cx: &mut Context<Self>) {
        let was_recording = std::mem::take(&mut self.recording);
        let Some(mode) = sort_choice(&self.settings.sort_mode, target) else {
            if was_recording {
                cx.notify();
            }
            return;
        };
        self.settings.sort_mode = mode.clone();
        cx.emit(GeneralEvent::Sort(mode));
        cx.notify();
    }

    fn toggle_autostart(&mut self, cx: &mut Context<Self>) {
        self.recording = false;
        self.autostart = !self.autostart;
        cx.emit(GeneralEvent::Autostart(self.autostart));
        cx.notify();
    }

    fn toggle_hotkey(&mut self, cx: &mut Context<Self>) {
        self.recording = false;
        self.settings.hotkey_enabled = !self.settings.hotkey_enabled;
        cx.emit(GeneralEvent::Hotkey {
            enabled: self.settings.hotkey_enabled,
            accel: self.settings.hotkey_accel.clone(),
        });
        cx.notify();
    }

    /// 开始录制并聚焦当前组件，使 on_key_down 接收按键。
    fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recording = true;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// 录制态捕获按键；非录制态在页内 4 个控件与设置标签栏之间用 Tab/Shift+Tab 循环焦点。
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.is_held {
            return;
        }
        if !self.recording {
            if event.keystroke.key.as_str() == "tab"
                && self.focus_next_control(event.keystroke.modifiers.shift, window, cx)
            {
                cx.stop_propagation();
            }
            return;
        }
        if !self.focus_handle.is_focused(window) {
            return;
        }
        let mods = ModifierState {
            ctrl: event.keystroke.modifiers.control,
            alt: event.keystroke.modifiers.alt,
            shift: event.keystroke.modifiers.shift,
            super_key: event.keystroke.modifiers.platform,
            function: event.keystroke.modifiers.function,
        };
        let capture = capture_hotkey(mods, &event.keystroke.key);
        cx.stop_propagation();
        match capture {
            HotkeyCapture::Cancel => {
                self.recording = false;
                cx.notify();
            }
            HotkeyCapture::Accel(accel) => {
                self.recording = false;
                self.settings.hotkey_accel = accel.clone();
                self.settings.hotkey_enabled = true;
                cx.emit(GeneralEvent::Hotkey {
                    enabled: true,
                    accel,
                });
                cx.notify();
            }
            HotkeyCapture::Ignore => {}
        }
    }

    /// 更新滑块实时预览并重置 200ms 防抖定时器。
    fn set_font_preview(&mut self, value: f64, cx: &mut Context<Self>) {
        self.recording = false;
        let value = snap_font(value);
        self.font_value = value;
        self.font_pending = Some(value);
        self._font_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(FONT_DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.emit_font(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// 取出待提交字号并发出一次 Font 事件。
    fn emit_font(&mut self, cx: &mut Context<Self>) {
        if let Some(scale) = self.font_pending.take() {
            self.settings.font_scale = scale;
            cx.emit(GeneralEvent::Font(scale));
        }
    }

    /// 松手或离开通用页：取消防抖并立即提交一次挂起字号。
    fn finish_font_drag(&mut self, cx: &mut Context<Self>) {
        if !should_commit_font(self.slider_dragging, self.font_pending) {
            return;
        }
        self.slider_dragging = false;
        self._font_task = None;
        self.emit_font(cx);
        cx.notify();
    }

    /// 键盘调整字号：按档位移动并沿用防抖提交。
    fn step_font_with_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(level) = stepped_level(font_level(self.font_value), key) else {
            return false;
        };
        let value = font_from_fraction(level as f64 / 9.0);
        if (snap_font(self.font_value) - value).abs() > f64::EPSILON {
            self.set_font_preview(value, cx);
        }
        true
    }

    fn card(&self, compact: bool) -> Div {
        let glass = (self.theme.card & 0xff) != 0xff;
        let padding = if compact {
            COMPACT_CARD_PADDING
        } else {
            CARD_PADDING
        };
        div()
            .flex_none()
            .w_full()
            .p(px(padding))
            .rounded(px(CARD_RADIUS))
            .when(glass, |d| {
                d.border_1().border_color(rgba(separator_color(self.dark)))
            })
            .bg(rgba(self.theme.card))
            .flex()
            .flex_col()
            .gap(px(ROW_GAP))
    }

    fn group_label(&self, text: &'static str) -> Div {
        div()
            .w_full()
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(rgba(muted_color(self.dark)))
            .child(text)
    }

    fn group(&self, label: &'static str, control: impl IntoElement, compact: bool) -> Div {
        let label_gap = if compact {
            COMPACT_GROUP_LABEL_GAP
        } else {
            GROUP_LABEL_GAP
        };
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(label_gap))
            .child(self.group_label(label))
            .child(control)
    }

    /// 纯视觉开关：状态由所在整行按钮承载，点击区域覆盖整行。
    fn switch_visual(&self, on: bool) -> Div {
        let track = if on {
            self.theme.accent
        } else {
            switch_track_color(self.dark)
        };
        div()
            .flex_none()
            .w(px(SWITCH_WIDTH))
            .h(px(SWITCH_HEIGHT))
            .p(px(SWITCH_INSET))
            .flex()
            .flex_row()
            .items_center()
            .when(on, |d| d.justify_end())
            .when(!on, |d| d.justify_start())
            .rounded(px(SWITCH_RADIUS))
            .bg(rgba(track))
            .child(
                div()
                    .w(px(SWITCH_THUMB))
                    .h(px(SWITCH_THUMB))
                    .rounded(px(SWITCH_THUMB / 2.))
                    .bg(rgba(0xffff_ffff)),
            )
    }

    /// 整行可点击的布尔开关行；标签与开关同一热区，悬停有反馈。
    fn toggle_row(
        &self,
        id: &'static str,
        label: &'static str,
        on: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let hover = hover_color(self.dark);
        div()
            .id(id)
            .occlude()
            .flex_none()
            .w_full()
            .min_h(px(30.))
            .py(px(3.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(ROW_GAP))
            .rounded(px(8.))
            .cursor(CursorStyle::PointingHand)
            .hover(move |style| style.bg(rgba(hover)))
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
            .child(div().flex_1().min_w_0().whitespace_normal().child(label))
            .child(self.switch_visual(on))
    }

    fn button(
        &self,
        id: &'static str,
        label: String,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let dark = self.dark;
        let theme = self.theme;
        let hover = hover_color(dark);
        div()
            .id(id)
            .occlude()
            .flex_none()
            .min_w_0()
            .h(px(BUTTON_HEIGHT))
            .px(px(BUTTON_PADDING_X))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(BUTTON_RADIUS))
            .border_1()
            .border_color(rgba(button_border_color(dark)))
            .bg(rgba(theme.input))
            .text_size(px(FONT_SIZE))
            .text_color(rgba(theme.text))
            .cursor(CursorStyle::PointingHand)
            .hover(move |style| style.bg(rgba(hover)))
            .active(|style| style.opacity(0.88))
            .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
            .child(div().min_w_0().truncate().child(label))
    }

    fn row(label: &'static str, control: impl IntoElement) -> Div {
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(ROW_GAP))
            .child(div().flex_1().min_w_0().whitespace_normal().child(label))
            .child(control)
    }

    /// 单个分段选项的视觉状态：强调色填充表示当前选中，未选中保持正文对比度。
    fn segment_item(&self, id: &'static str, label: &'static str, selected: bool) -> Stateful<Div> {
        let theme = self.theme;
        let dark = self.dark;
        let hover = segment_hover_color(dark);
        div()
            .id(id)
            .flex_1()
            .min_w_0()
            .px(px(6.))
            .py(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(SEGMENT_ITEM_RADIUS))
            .text_size(px(12.))
            .line_height(px(16.))
            .cursor(CursorStyle::PointingHand)
            .when(selected, |d| {
                d.bg(rgba(filled_accent(theme, dark)))
                    .text_color(rgba(on_accent_color()))
                    .font_weight(FontWeight::BOLD)
            })
            .when(!selected, |d| {
                d.text_color(rgba(theme.text))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |style| style.bg(rgba(hover)))
            })
            .child(label)
    }

    fn segmented_container(
        &self,
        id: &'static str,
        focus: &FocusHandle,
        tab_index: isize,
        focused: bool,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .w_full()
            .min_h(px(SEGMENT_MIN_HEIGHT))
            .p(px(2.))
            .flex()
            .flex_row()
            .rounded(px(SEGMENT_RADIUS))
            .border_1()
            .border_color(rgba(if focused {
                self.theme.accent
            } else {
                0x0000_0000
            }))
            .bg(rgba(track_color(self.dark)))
            .track_focus(focus)
            .tab_index(tab_index)
    }

    fn theme_group(
        &self,
        labels: &Labels,
        compact: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let focused = self.theme_focus.is_focused(window);
        let selected = theme_index(self.settings.theme);
        let mut container = self
            .segmented_container("general-theme-group", &self.theme_focus, 0, focused)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if let Some(next) = segmented_step(
                    event.keystroke.key.as_str(),
                    theme_index(this.settings.theme),
                    3,
                ) {
                    cx.stop_propagation();
                    if let Some(mode) = theme_at(next) {
                        this.pick_theme(mode, cx);
                    }
                }
            }));
        for (index, (label, mode)) in [
            (labels.theme_system, ThemeMode::System),
            (labels.theme_light, ThemeMode::Light),
            (labels.theme_dark, ThemeMode::Dark),
        ]
        .into_iter()
        .enumerate()
        {
            let id = [
                "general-theme-system",
                "general-theme-light",
                "general-theme-dark",
            ][index];
            let option = self
                .segment_item(id, label, index == selected)
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.theme_focus, cx);
                    this.pick_theme(mode, cx);
                }));
            container = container.child(option);
        }
        self.group(labels.theme, container, compact)
    }

    fn language_group(
        &self,
        labels: &Labels,
        compact: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let focused = self.language_focus.is_focused(window);
        let selected = language_index(self.settings.language);
        let mut container = self
            .segmented_container("general-language-group", &self.language_focus, 1, focused)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if let Some(next) = segmented_step(
                    event.keystroke.key.as_str(),
                    language_index(this.settings.language),
                    3,
                ) {
                    cx.stop_propagation();
                    if let Some(language) = language_at(next) {
                        this.pick_language(language, cx);
                    }
                }
            }));
        for (index, (label, language)) in [
            (labels.lang_system, Language::System),
            ("简体中文", Language::ZhCn),
            ("English", Language::En),
        ]
        .into_iter()
        .enumerate()
        {
            let id = ["general-lang-system", "general-lang-zh", "general-lang-en"][index];
            let option = self
                .segment_item(id, label, index == selected)
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.language_focus, cx);
                    this.pick_language(language, cx);
                }));
            container = container.child(option);
        }
        self.group(labels.language, container, compact)
    }

    fn sort_group(
        &self,
        labels: &Labels,
        compact: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let focused = self.sort_focus.is_focused(window);
        let mut container = self
            .segmented_container("general-sort-group", &self.sort_focus, 2, focused)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let current = sort_index(&this.settings.sort_mode);
                if let Some(next) = segmented_step(event.keystroke.key.as_str(), current, 2) {
                    cx.stop_propagation();
                    let target = if next == 0 { SORT_MANUAL } else { SORT_NAME };
                    this.pick_sort(target, cx);
                }
            }));
        for (index, (label, target)) in [
            (labels.sort_manual, SORT_MANUAL),
            (labels.sort_name, SORT_NAME),
        ]
        .into_iter()
        .enumerate()
        {
            let id = ["general-sort-manual", "general-sort-name"][index];
            let option = self
                .segment_item(
                    id,
                    label,
                    is_sort_selected(&self.settings.sort_mode, target),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.sort_focus, cx);
                    this.pick_sort(target, cx);
                }));
            container = container.child(option);
        }
        let hint_text = if compact {
            labels.sort_hint_compact
        } else {
            labels.sort_hint
        };
        let label_gap = if compact {
            COMPACT_GROUP_LABEL_GAP
        } else {
            GROUP_LABEL_GAP
        };
        let hint = div()
            .w_full()
            .text_size(px(11.))
            .line_height(px(16.))
            .text_color(rgba(muted_color(self.dark)))
            .whitespace_normal()
            .child(hint_text);
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(label_gap))
            .child(self.group_label(labels.sort_order))
            .child(container)
            .child(hint)
    }

    fn font_group(
        &self,
        labels: &Labels,
        compact: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let muted = muted_color(self.dark);
        let percent = (self.font_value * 100.0).round() as i32;
        let row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .line_height(px(20.))
                    .text_color(rgba(muted))
                    .child("A"),
            )
            .child(self.slider(window, cx))
            .child(
                div()
                    .flex_none()
                    .text_size(px(17.))
                    .line_height(px(20.))
                    .text_color(rgba(muted))
                    .child("A"),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(42.))
                    .flex()
                    .flex_row()
                    .justify_end()
                    .text_color(rgba(muted))
                    .child(format!("{percent}%")),
            );
        self.group(labels.font_size, row, compact)
    }

    fn slider(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let accent = self.theme.accent;
        let track = track_color(self.dark);
        let fraction = font_fraction(self.font_value);
        let focused = self.slider_focus.is_focused(window);
        let this = cx.weak_entity();
        let down_this = this.clone();
        let move_this = this.clone();
        let up_this = this;
        let down_focus = self.slider_focus.clone();
        div()
            .id("general-font-slider")
            .flex_1()
            .min_w_0()
            .h(px(SLIDER_HEIGHT))
            .px(px(SLIDER_INSET_X))
            .relative()
            .rounded(px(8.))
            .border_1()
            .border_color(rgba(if focused { accent } else { 0x0000_0000 }))
            .track_focus(&self.slider_focus)
            .tab_index(3)
            .cursor(CursorStyle::PointingHand)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if this.step_font_with_key(event.keystroke.key.as_str(), cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _, cx| this.finish_font_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _, cx| this.finish_font_drag(cx)),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _cx| {
                        let origin_x = bounds.origin.x.as_f32();
                        let origin_y = bounds.origin.y.as_f32();
                        let width = bounds.size.width.as_f32();
                        let height = bounds.size.height.as_f32();
                        // 捕获绘制时实际生效的裁剪区（滚动容器遮住滑块时剔除不可见命中）。
                        let content_mask = window.content_mask().bounds;
                        let clip = SliderRect::new(
                            content_mask.origin.x.as_f32(),
                            content_mask.origin.y.as_f32(),
                            content_mask.size.width.as_f32(),
                            content_mask.size.height.as_f32(),
                        );
                        if width > 0.0 {
                            let center_y = origin_y + height * 0.5;
                            let track_y = center_y - SLIDER_TRACK_HEIGHT * 0.5;
                            let track_bounds = Bounds::new(
                                point(px(origin_x), px(track_y)),
                                size(px(width), px(SLIDER_TRACK_HEIGHT)),
                            );
                            window.paint_quad(
                                fill(track_bounds, rgba(track))
                                    .corner_radii(px(SLIDER_TRACK_RADIUS)),
                            );
                            let thumb_x = origin_x + width * fraction;
                            let filled = (thumb_x - origin_x).max(0.0);
                            if filled > 0.0 {
                                let fill_bounds = Bounds::new(
                                    point(px(origin_x), px(track_y)),
                                    size(px(filled), px(SLIDER_TRACK_HEIGHT)),
                                );
                                window.paint_quad(
                                    fill(fill_bounds, rgba(accent))
                                        .corner_radii(px(SLIDER_TRACK_RADIUS)),
                                );
                            }
                            let outer = SLIDER_THUMB_RADIUS;
                            let outer_bounds = Bounds::new(
                                point(px(thumb_x - outer), px(center_y - outer)),
                                size(px(outer * 2.), px(outer * 2.)),
                            );
                            window.paint_quad(
                                fill(outer_bounds, rgba(0xffff_ffff)).corner_radii(px(outer)),
                            );
                            let inner = SLIDER_THUMB_INNER;
                            let inner_bounds = Bounds::new(
                                point(px(thumb_x - inner), px(center_y - inner)),
                                size(px(inner * 2.), px(inner * 2.)),
                            );
                            window.paint_quad(
                                fill(inner_bounds, rgba(accent)).corner_radii(px(inner)),
                            );
                        }
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                            if phase != DispatchPhase::Capture || event.button != MouseButton::Left
                            {
                                return;
                            }
                            let track = SliderRect::new(origin_x, origin_y, width, height);
                            let Some(fraction) = slider_press_fraction(
                                event.position.x.as_f32(),
                                event.position.y.as_f32(),
                                track,
                                clip,
                            ) else {
                                return;
                            };
                            let value = font_from_fraction(fraction);
                            let _ = down_this.update(cx, |view, cx| {
                                view.slider_dragging = true;
                                view.set_font_preview(value, cx);
                            });
                            window.focus(&down_focus, cx);
                        });
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
                            if phase != DispatchPhase::Capture
                                || !event.dragging()
                                || !(width > 0.0)
                            {
                                return;
                            }
                            let value = font_from_fraction(slider_fraction(
                                event.position.x.as_f32(),
                                origin_x,
                                width,
                            ));
                            let _ = move_this.update(cx, |view, cx| {
                                if view.slider_dragging {
                                    view.set_font_preview(value, cx);
                                }
                            });
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
                            if phase != DispatchPhase::Capture || event.button != MouseButton::Left
                            {
                                return;
                            }
                            let _ = up_this.update(cx, |view, cx| {
                                view.finish_font_drag(cx);
                            });
                        });
                    },
                )
                .size_full(),
            )
    }

    fn choices_card(
        &self,
        labels: &Labels,
        compact: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let gap = if compact {
            COMPACT_GROUP_GAP
        } else {
            GROUP_GAP
        };
        self.card(compact)
            .gap(px(gap))
            .child(self.theme_group(labels, compact, window, cx))
            .child(self.language_group(labels, compact, window, cx))
            .child(self.sort_group(labels, compact, window, cx))
            .child(self.font_group(labels, compact, window, cx))
    }

    /// 当前组合键展示：微软雅黑、单行截断，窄屏不撑开布局；未设置时使用弱化正文色。
    fn hotkey_value(&self, text: &str, unset: bool) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(12.))
            .line_height(px(18.))
            .when(!unset, |d| d.font_weight(FontWeight::MEDIUM))
            .text_color(rgba(if unset {
                muted_color(self.dark)
            } else {
                self.theme.text
            }))
            .child(text.to_owned())
    }

    fn hotkey_card(&self, labels: &Labels, window: &Window, cx: &mut Context<Self>) -> Div {
        let recording = self.recording && self.focus_handle.is_focused(window);
        let accel = self.settings.hotkey_accel.trim().to_owned();
        let action = hotkey_action(recording, self.settings.hotkey_enabled);
        let record_control = match action {
            HotkeyAction::Recording => div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    self.button(
                        "general-hotkey-record",
                        labels.hotkey_hint.to_owned(),
                        cx,
                        |this, window, cx| this.start_recording(window, cx),
                    )
                    .w_full()
                    .border_color(rgba(self.theme.accent))
                    .bg(rgba(accent_tint(self.theme, self.dark)))
                    .font_weight(FontWeight::BOLD),
                )
                .child(
                    div()
                        .w_full()
                        .text_size(px(11.))
                        .line_height(px(16.))
                        .text_color(rgba(muted_color(self.dark)))
                        .child(labels.hotkey_cancel_hint),
                ),
            HotkeyAction::Change => {
                let change = self.button(
                    "general-hotkey-record",
                    labels.hotkey_change.to_owned(),
                    cx,
                    |this, window, cx| this.start_recording(window, cx),
                );
                let value = if accel.is_empty() {
                    self.hotkey_value(labels.hotkey_unset, true)
                } else {
                    self.hotkey_value(&accel, false)
                };
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(value)
                    .child(change)
            }
            HotkeyAction::RecordEnable => {
                let enable = self
                    .button(
                        "general-hotkey-record",
                        labels.hotkey_record_enable.to_owned(),
                        cx,
                        |this, window, cx| this.start_recording(window, cx),
                    )
                    .w_full();
                let mut column = div().w_full().flex().flex_col().gap(px(6.));
                if !accel.is_empty() {
                    // 关闭开关后仍展示已保存组合键，录制按钮明确“并启用”。
                    column = column.child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .line_height(px(16.))
                                    .text_color(rgba(muted_color(self.dark)))
                                    .child(labels.hotkey_current),
                            )
                            .child(self.hotkey_value(&accel, false)),
                    );
                }
                column.child(enable)
            }
        };
        self.card(false)
            .child(self.toggle_row(
                "general-autostart-switch",
                labels.launch_at_login,
                self.autostart,
                cx,
                |this, cx| this.toggle_autostart(cx),
            ))
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(self.toggle_row(
                        "general-hotkey-switch",
                        labels.global_hotkey,
                        self.settings.hotkey_enabled,
                        cx,
                        |this, cx| this.toggle_hotkey(cx),
                    ))
                    .child(record_control),
            )
    }

    fn cli_block(&self, labels: &Labels) -> Div {
        let secondary = panel_muted_color(self.dark);
        div()
            .flex_none()
            .w_full()
            .px(px(4.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .w_full()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgba(secondary))
                    .child(labels.cli_title),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .whitespace_normal()
                    .text_color(rgba(secondary))
                    .child("keyden get GitHub · keyden list"),
            )
            .child(
                div()
                    .w_full()
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .whitespace_normal()
                    .text_color(rgba(secondary))
                    .child(labels.cli_hint),
            )
    }

    fn about_card(&self, labels: &Labels, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let muted = muted_color(self.dark);
        let version = div()
            .flex_none()
            .text_color(rgba(muted))
            .child(format!("v{}", env!("CARGO_PKG_VERSION")));
        let update = self.button(
            "general-update",
            labels.check_update.to_owned(),
            cx,
            |this, _, cx| {
                this.recording = false;
                cx.emit(GeneralEvent::Update);
            },
        );
        let mut card = self
            .card(false)
            .gap(px(10.))
            .child(
                div()
                    .w_full()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgba(muted))
                    .child(labels.about),
            )
            .child(Self::row(labels.version, version))
            .child(Self::row(labels.updates, update));
        if !self.status_message.is_empty() {
            card = card.child(
                div()
                    .w_full()
                    .whitespace_normal()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(rgba(theme.accent))
                    .child(self.status_message.clone()),
            );
        }
        let home = self
            .button(
                "general-home",
                labels.view_on_github.to_owned(),
                cx,
                |this, _, cx| {
                    this.recording = false;
                    cx.emit(GeneralEvent::Home);
                },
            )
            .w_full();
        let links = if self.release {
            let release = self
                .button(
                    "general-release",
                    labels.view_release.to_owned(),
                    cx,
                    |this, _, cx| {
                        this.recording = false;
                        cx.emit(GeneralEvent::Release);
                    },
                )
                .w_full();
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().child(home))
                .child(div().flex_1().min_w_0().child(release))
        } else {
            div().w_full().flex().flex_row().items_center().child(home)
        };
        card.child(links)
    }

    /// 低调的恢复默认窗口位置入口：无边框弱化文字按钮，点击只发出独立事件。
    fn reset_window_button(&self, labels: &Labels, cx: &mut Context<Self>) -> Div {
        let dark = self.dark;
        let hover = hover_color(dark);
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_row()
            .justify_end()
            .child(
                div()
                    .id("general-reset-window-position")
                    .occlude()
                    .h(px(BUTTON_HEIGHT))
                    .px(px(BUTTON_PADDING_X))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(BUTTON_RADIUS))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(rgba(muted_color(dark)))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |style| style.bg(rgba(hover)))
                    .active(|style| style.opacity(0.88))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.recording = false;
                        cx.emit(ResetWindowPosition);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(labels.reset_window_position),
                    ),
            )
    }
}

impl EventEmitter<GeneralEvent> for GeneralView {}
impl EventEmitter<ResetWindowPosition> for GeneralView {}

impl Render for GeneralView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let labels = Labels::new(self.zh);
        // 失焦保护：订阅组件焦点离开与窗口失活，立即结束热键录制，避免残留捕获态。
        if self.blur_subscription.is_none() {
            let handle = self.focus_handle.clone();
            self.blur_subscription = Some(cx.on_blur(&handle, window, |this, _window, cx| {
                if this.recording {
                    this.recording = false;
                    cx.notify();
                }
            }));
        }
        if self.activation_subscription.is_none() {
            self.activation_subscription =
                Some(cx.observe_window_activation(window, |this, window, cx| {
                    if !window.is_window_active() && this.recording {
                        this.recording = false;
                        cx.notify();
                    }
                }));
        }
        // 录制态依赖焦点，焦点离开后立即清除并恢复普通键盘/保护行为。
        if self.recording && !self.focus_handle.is_focused(window) {
            self.recording = false;
        }
        let compact = compact_height(window.viewport_size().height.as_f32());
        let body = div()
            .id("general-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .px(px(CONTENT_PADDING_X))
            .pt(px(CONTENT_PADDING_Y))
            .pb(px(CONTENT_PADDING_BOTTOM))
            .flex()
            .flex_col()
            .gap(px(CARD_GAP))
            .child(self.choices_card(&labels, compact, window, cx))
            .child(self.hotkey_card(&labels, window, cx))
            .child(self.reset_window_button(&labels, cx))
            .child(self.cli_block(&labels))
            .child(self.about_card(&labels, cx));

        div()
            .id("general-view")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus_handle)
            .font_family(FONT_FAMILY)
            .text_size(px(FONT_SIZE))
            .line_height(px(LINE_HEIGHT))
            .text_color(rgba(theme.text))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(body)
    }
}

/// 录制中的按钮底色：强调色低透明度叠在卡片上。
fn accent_tint(theme: Theme, dark: bool) -> u32 {
    if dark {
        mix(theme.card | 0xff, theme.accent, 0.22)
    } else {
        mix(theme.card | 0xff, theme.accent, 0.12)
    }
}

fn segment_hover_color(dark: bool) -> u32 {
    if dark {
        0xffffff14
    } else {
        0x0000000f
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::contrast_ratio;

    fn mods(ctrl: bool, alt: bool, shift: bool, super_key: bool) -> ModifierState {
        ModifierState {
            ctrl,
            alt,
            shift,
            super_key,
            function: false,
        }
    }

    #[test]
    fn font_scale_clamps_to_range() {
        assert_eq!(clamp_font(0.5), 0.85);
        assert_eq!(clamp_font(0.85), 0.85);
        assert_eq!(clamp_font(1.0), 1.0);
        assert_eq!(clamp_font(1.30), 1.30);
        assert_eq!(clamp_font(2.0), 1.30);
        assert_eq!(clamp_font(f64::NAN), 1.0);
        assert_eq!(clamp_font(f64::INFINITY), 1.0);
        assert_eq!(clamp_font(f64::NEG_INFINITY), 1.0);
        assert_eq!(font_from_fraction(0.0), 0.85);
        assert_eq!(font_from_fraction(1.0), 1.30);
        assert_eq!(font_from_fraction(-1.0), 0.85);
        assert_eq!(font_from_fraction(2.0), 1.30);
        assert_eq!(font_fraction(0.5), 0.0);
        assert_eq!(font_fraction(2.0), 1.0);
        assert!((font_fraction(1.30) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn font_scale_snaps_to_step() {
        assert_eq!(snap_font(0.84), 0.85);
        assert_eq!(snap_font(0.87), 0.85);
        assert_eq!(snap_font(0.88), 0.90);
        assert_eq!(snap_font(1.0), 1.0);
        assert_eq!(snap_font(1.20), 1.20);
        assert_eq!(snap_font(1.30), 1.30);
        assert_eq!(snap_font(2.0), 1.30);
        assert_eq!(font_from_fraction(0.5), 1.10);
        assert_eq!(slider_fraction(50.0, 0.0, 100.0), 0.5);
        assert_eq!(slider_fraction(-5.0, 0.0, 0.0), 0.0);
    }

    #[test]
    fn font_from_fraction_rounds_midpoint_up() {
        assert_eq!(font_from_fraction(0.499), 1.05);
        assert_eq!(font_from_fraction(0.501), 1.10);
        assert_eq!(font_from_fraction(0.5), 1.10);
    }

    #[test]
    fn font_slider_keyboard_steps_clamp_and_jump() {
        assert_eq!(font_level(0.85), 0);
        assert_eq!(font_level(1.0), 3);
        assert_eq!(font_level(1.30), 9);
        assert_eq!(font_level(1.0), 3);
        assert_eq!(stepped_level(0, "left"), Some(0));
        assert_eq!(stepped_level(9, "right"), Some(9));
        assert_eq!(stepped_level(3, "right"), Some(4));
        assert_eq!(stepped_level(3, "up"), Some(4));
        assert_eq!(stepped_level(3, "left"), Some(2));
        assert_eq!(stepped_level(3, "down"), Some(2));
        assert_eq!(stepped_level(3, "home"), Some(0));
        assert_eq!(stepped_level(3, "end"), Some(9));
        assert_eq!(stepped_level(3, "a"), None);
        assert_eq!(font_from_fraction(9.0 / 9.0), 1.30);
        assert_eq!(font_from_fraction(4.0 / 9.0), 1.05);
        assert_eq!(font_from_fraction(5.0 / 9.0), 1.10);
    }

    #[test]
    fn slider_click_is_ignored_when_occluded_and_partially_occluded() {
        // 340×400：滑块滚到标签栏后方，轨道 (28,70,176,24) 完全位于可见区之外。
        let track = SliderRect::new(28., 70., 176., 24.);
        let behind_tab_bar = SliderRect::new(12., 96., 316., 300.);
        assert_eq!(visible_slider_rect(track, behind_tab_bar), None);
        assert_eq!(
            slider_press_fraction(170., 70., track, behind_tab_bar),
            None,
            "点击被标签栏遮住的滑块坐标不得触发字号变更"
        );

        // 部分遮挡：标签栏下缘遮住轨道上半部，仅 y=84..94 可见。
        let partial = SliderRect::new(12., 84., 316., 300.);
        assert_eq!(
            visible_slider_rect(track, partial),
            Some(SliderRect::new(28., 84., 176., 10.))
        );
        // 隐藏段（包括 Sync 标签的 170,70）全部忽略。
        assert_eq!(slider_press_fraction(170., 70., track, partial), None);
        assert_eq!(slider_press_fraction(170., 83.9, track, partial), None);
        // 可见段命中，且位置按原始完整轨道计算，而不是按裁剪后的窄条。
        let pressed = slider_press_fraction(170., 88., track, partial).expect("可见段应命中");
        assert!((pressed - slider_fraction(170., 28., 176.)).abs() < 1e-9);
        assert_eq!(slider_press_fraction(28., 88., track, partial), Some(0.0));
        assert_eq!(slider_press_fraction(204., 88., track, partial), Some(1.0));
        // 可见段边界包含，越界即拒绝。
        assert!(slider_press_fraction(170., 84., track, partial).is_some());
        assert!(slider_press_fraction(170., 94., track, partial).is_some());
        assert_eq!(slider_press_fraction(170., 94.1, track, partial), None);
        assert_eq!(slider_press_fraction(27.9, 88., track, partial), None);
        assert_eq!(slider_press_fraction(204.1, 88., track, partial), None);
    }

    #[test]
    fn slider_visible_and_edge_clicks_map_to_expected_fraction() {
        let track = SliderRect::new(28., 70., 176., 24.);
        let full = SliderRect::new(0., 0., 340., 400.);
        assert_eq!(visible_slider_rect(track, full), Some(track));
        // 中点为 50%，对应字号档位 1.10；四边与四角按包含边界处理。
        let middle = slider_press_fraction(116., 82., track, full).expect("中点应命中");
        assert_eq!(middle, 0.5);
        assert_eq!(font_from_fraction(middle), 1.10);
        assert_eq!(slider_press_fraction(28., 70., track, full), Some(0.0));
        assert_eq!(slider_press_fraction(204., 94., track, full), Some(1.0));
        for (x, y) in [(27.9, 82.), (204.1, 82.), (116., 69.9), (116., 94.1)] {
            assert_eq!(
                slider_press_fraction(x, y, track, full),
                None,
                "轨道外 ({x},{y}) 不应命中"
            );
        }

        // 横向部分遮挡：裁剪到 x=50..100，可见点击仍按原轨道映射。
        let side_clip = SliderRect::new(50., 0., 50., 400.);
        assert_eq!(
            visible_slider_rect(track, side_clip),
            Some(SliderRect::new(50., 70., 50., 24.))
        );
        assert!(slider_press_fraction(60., 80., track, side_clip).is_some());
        assert!(slider_press_fraction(50., 80., track, side_clip).is_some());
        assert!(slider_press_fraction(100., 80., track, side_clip).is_some());
        assert_eq!(slider_press_fraction(100.1, 80., track, side_clip), None);
        assert_eq!(slider_press_fraction(30., 80., track, side_clip), None);

        // 退化情况不命中且不 panic。
        assert_eq!(
            visible_slider_rect(SliderRect::new(28., 70., 0., 24.), full),
            None
        );
        assert_eq!(
            visible_slider_rect(track, SliderRect::new(0., 0., 0., 400.)),
            None
        );
        assert_eq!(
            visible_slider_rect(track, SliderRect::new(100., 0., -10., 400.)),
            None
        );
        assert_eq!(
            visible_slider_rect(track, SliderRect::new(f32::NAN, 0., 340., 400.)),
            None
        );
        assert_eq!(slider_press_fraction(f32::NAN, 82., track, full), None);
    }

    #[test]
    fn slider_drag_out_release_and_keyboard_are_not_gated_by_clip() {
        let track = SliderRect::new(28., 70., 176., 24.);
        let partial = SliderRect::new(12., 84., 316., 300.);
        assert!(slider_press_fraction(116., 88., track, partial).is_some());
        // 拖出轨道两侧（包括进入被遮挡区）时 Move 仍直接夹紧到字号上下限。
        assert_eq!(
            font_from_fraction(slider_fraction(track.x - 80., track.x, track.width)),
            FONT_MIN
        );
        assert_eq!(
            font_from_fraction(slider_fraction(
                track.x + track.width + 80.,
                track.x,
                track.width
            )),
            FONT_MAX
        );
        // 松手/离开只依赖拖动或挂起值，不重新做可见命中校验。
        assert!(should_commit_font(true, Some(1.05)));
        assert!(should_commit_font(false, Some(1.10)));
        // 键盘调节独立于鼠标裁剪区。
        assert_eq!(stepped_level(font_level(1.0), "right"), Some(4));
        assert_eq!(stepped_level(font_level(1.0), "left"), Some(2));
        assert_eq!(stepped_level(9, "right"), Some(9));
    }

    #[test]
    fn leaving_general_commits_pending_font_without_drag() {
        // 仅键盘调节或防抖尚未触发时，切换标签也必须立即提交挂起字号。
        assert!(!should_commit_font(false, None));
        assert!(should_commit_font(false, Some(1.10)));
        assert!(should_commit_font(true, None));
        assert!(should_commit_font(true, Some(1.15)));
    }

    #[test]
    fn focus_cycle_returns_to_settings_tabs_from_both_ends() {
        assert_eq!(next_focus_target(None, GENERAL_FOCUS_COUNT, false), 0);
        assert_eq!(next_focus_target(None, GENERAL_FOCUS_COUNT, true), 4);
        assert_eq!(next_focus_target(Some(0), GENERAL_FOCUS_COUNT, false), 1);
        assert_eq!(next_focus_target(Some(1), GENERAL_FOCUS_COUNT, false), 2);
        assert_eq!(next_focus_target(Some(2), GENERAL_FOCUS_COUNT, false), 3);
        // 最后一个控件 Tab 返回设置标签，不再绕回第一个控件形成闭环。
        assert_eq!(next_focus_target(Some(3), GENERAL_FOCUS_COUNT, false), 4);
        // 第一个控件 Shift+Tab 直接返回设置标签，其余反向逐个回退。
        assert_eq!(next_focus_target(Some(0), GENERAL_FOCUS_COUNT, true), 4);
        assert_eq!(next_focus_target(Some(1), GENERAL_FOCUS_COUNT, true), 0);
        assert_eq!(next_focus_target(Some(3), GENERAL_FOCUS_COUNT, true), 2);
        assert_eq!(next_focus_target(Some(9), GENERAL_FOCUS_COUNT, false), 0);
        assert_eq!(next_focus_target(Some(0), 0, false), 0);
        // 完整路径：标签 Tab 进入内容首项（0），连续 Tab 经过 1、2、3 后回到标签。
        let mut current = Some(0);
        let mut visited = vec![0];
        loop {
            let next = next_focus_target(current, GENERAL_FOCUS_COUNT, false);
            if next == 4 {
                break;
            }
            visited.push(next);
            current = Some(next);
        }
        assert_eq!(visited, vec![0, 1, 2, 3]);
    }

    #[test]
    fn segmented_controls_move_wrap_and_map_to_settings() {
        assert_eq!(segmented_step("right", 0, 3), Some(1));
        assert_eq!(segmented_step("right", 2, 3), Some(0));
        assert_eq!(segmented_step("left", 0, 3), Some(2));
        assert_eq!(segmented_step("down", 1, 2), Some(0));
        assert_eq!(segmented_step("up", 1, 2), Some(0));
        assert_eq!(segmented_step("home", 2, 3), Some(0));
        assert_eq!(segmented_step("end", 0, 3), Some(2));
        assert_eq!(segmented_step("enter", 0, 3), None);
        assert_eq!(segmented_step("right", 0, 0), None);

        // 主题互斥映射：每个下标只对应一个模式，且往返一致。
        for (index, mode) in [
            (0, ThemeMode::System),
            (1, ThemeMode::Light),
            (2, ThemeMode::Dark),
        ] {
            assert_eq!(theme_at(index), Some(mode));
            assert_eq!(theme_index(mode), index);
        }
        assert_eq!(theme_at(3), None);

        for (index, language) in [
            (0, Language::System),
            (1, Language::ZhCn),
            (2, Language::En),
        ] {
            assert_eq!(language_at(index), Some(language));
            assert_eq!(language_index(language), index);
        }
        assert_eq!(language_at(3), None);

        assert_eq!(sort_index("manual"), 0);
        assert_eq!(sort_index("name"), 1);
        assert_eq!(sort_index("legacy"), 0);
        // 单次按键只改变一项，且始终落在互斥选项内。
        let next = segmented_step("right", sort_index("manual"), 2).expect("应可切换");
        assert_eq!(
            sort_index(if next == 0 { SORT_MANUAL } else { SORT_NAME }),
            1
        );
    }

    #[test]
    fn selected_segment_and_accent_tint_keep_contrast() {
        for dark in [false, true] {
            let theme = crate::ui::theme::palette(dark, false);
            let ratio = contrast_ratio(filled_accent(theme, dark), on_accent_color());
            assert!(ratio >= 4.5, "dark={dark} ratio={ratio}");
            let tinted = accent_tint(theme, dark);
            let text_ratio = contrast_ratio(tinted, theme.text);
            assert!(text_ratio >= 4.5, "dark={dark} tinted ratio={text_ratio}");
            // 未选中分段文字在轨道底色上保持正文可读。
            let track_ratio = contrast_ratio(track_color(dark), theme.text);
            assert!(track_ratio >= 4.5, "dark={dark} track ratio={track_ratio}");
        }
    }

    #[test]
    fn hotkey_capture_accepts_supported_combinations() {
        assert_eq!(
            capture_hotkey(mods(true, false, true, false), "k"),
            HotkeyCapture::Accel("Ctrl+Shift+K".to_owned())
        );
        assert_eq!(
            capture_hotkey(mods(true, true, true, true), "1"),
            HotkeyCapture::Accel("Ctrl+Alt+Shift+Super+1".to_owned())
        );
        assert_eq!(
            capture_hotkey(mods(true, false, false, false), "f24"),
            HotkeyCapture::Accel("Ctrl+F24".to_owned())
        );
        assert_eq!(
            capture_hotkey(mods(false, true, false, false), "F1"),
            HotkeyCapture::Accel("Alt+F1".to_owned())
        );
        for capture in [
            capture_hotkey(mods(true, false, true, false), "k"),
            capture_hotkey(mods(true, true, true, true), "9"),
            capture_hotkey(mods(false, false, false, true), "f9"),
        ] {
            match capture {
                HotkeyCapture::Accel(accel) => {
                    assert!(accelerator::parse(&accel).is_ok(), "{accel} 应通过校验")
                }
                other => panic!("应录制成功：{other:?}"),
            }
        }
    }

    #[test]
    fn hotkey_capture_cancels_and_ignores_invalid() {
        assert_eq!(
            capture_hotkey(mods(false, false, false, false), "escape"),
            HotkeyCapture::Cancel
        );
        assert_eq!(
            capture_hotkey(mods(true, false, false, false), "Escape"),
            HotkeyCapture::Cancel
        );
        for key in ["k", "1", "f1", "ctrl", "shift", "alt", "super"] {
            assert_eq!(
                capture_hotkey(mods(false, false, false, false), key),
                HotkeyCapture::Ignore,
                "{key} 缺少修饰键或为纯修饰键应忽略"
            );
        }
        for key in ["space", "enter", "f0", "f25", "f01", "中", "+", "ab"] {
            assert_eq!(
                capture_hotkey(mods(true, false, false, false), key),
                HotkeyCapture::Ignore,
                "{key} 非受支持键码应忽略"
            );
        }
        let mut function_mod = mods(true, false, false, false);
        function_mod.function = true;
        assert_eq!(capture_hotkey(function_mod, "k"), HotkeyCapture::Ignore);
    }

    #[test]
    fn hotkey_entry_reflects_enabled_state_and_keeps_recording_priority() {
        // 关闭时按钮明确“录制并启用”；已启用时显示当前组合键 + 「更改」。
        assert_eq!(hotkey_action(false, false), HotkeyAction::RecordEnable);
        assert_eq!(hotkey_action(false, true), HotkeyAction::Change);
        // 录制态优先于开关状态，提示与 Esc 取消不被其他状态覆盖。
        assert_eq!(hotkey_action(true, false), HotkeyAction::Recording);
        assert_eq!(hotkey_action(true, true), HotkeyAction::Recording);
        // Esc 仍被识别为取消录制，不落入 Accel。
        assert_eq!(
            capture_hotkey(mods(false, false, false, false), "escape"),
            HotkeyCapture::Cancel
        );
    }

    #[test]
    fn sort_mode_choices_are_mutually_exclusive() {
        assert_eq!(sort_choice("manual", "name"), Some("name".to_owned()));
        assert_eq!(sort_choice("name", "manual"), Some("manual".to_owned()));
        assert_eq!(sort_choice("manual", "manual"), None);
        assert_eq!(sort_choice("name", "name"), None);
        assert_eq!(sort_choice("manual", "invalid"), None);
        assert_eq!(sort_choice("invalid", "manual"), Some("manual".to_owned()));
        for mode in ["manual", "name", "invalid"] {
            assert!(!(is_sort_selected(mode, "manual") && is_sort_selected(mode, "name")));
        }
        assert!(is_sort_selected("manual", "manual"));
        assert!(!is_sort_selected("manual", "name"));
        assert!(!is_sort_selected("invalid", "manual"));
    }

    #[test]
    fn labels_keep_choices_and_switches_bilingual() {
        let zh = Labels::new(true);
        let en = Labels::new(false);
        assert_eq!(zh.theme, "主题");
        assert_eq!(en.theme, "Theme");
        assert_eq!(zh.sort_manual, "手动排序");
        assert_eq!(en.sort_manual, "Manual");
        assert_ne!(zh.sort_hint, en.sort_hint);
        assert_ne!(zh.updates, en.updates);
        assert_ne!(zh.view_release, en.view_release);
        assert_ne!(zh.hotkey_cancel_hint, en.hotkey_cancel_hint);
        assert_eq!(zh.hotkey_record_enable, "录制并启用快捷键");
        assert!(en.hotkey_record_enable.contains("enable"));
        assert!(zh.hotkey_record_enable.contains("启用"));
        assert_eq!(zh.hotkey_change, "更改");
        assert_eq!(en.hotkey_change, "Change");
        assert_ne!(zh.hotkey_record_enable, zh.hotkey_change);
        assert_ne!(zh.hotkey_unset, en.hotkey_unset);
        assert_ne!(zh.hotkey_current, en.hotkey_current);
        for label in [
            zh.hotkey_record_enable,
            en.hotkey_record_enable,
            zh.hotkey_change,
            en.hotkey_change,
            zh.hotkey_unset,
            en.hotkey_unset,
            zh.hotkey_current,
            en.hotkey_current,
        ] {
            assert!(!label.is_empty());
        }
        assert_ne!(zh.view_on_github, en.view_on_github);
        // 版本发布链接不再与主页同名。
        assert_ne!(zh.view_release, zh.view_on_github);
        assert_ne!(en.view_release, en.view_on_github);
    }

    #[test]
    fn compact_general_choices_fit_slider_and_keep_bottom_margin() {
        assert!(compact_height(400.));
        assert!(compact_height(420.));
        assert!(!compact_height(560.));
        assert!(!compact_height(f32::NAN));
        assert!(!compact_height(f32::INFINITY));
        // 340×400 下设置页头部 52 + 标签栏 36，正文视口为 312。
        let body_viewport = 400. - 52. - 36.;
        let label = 16.;
        let compact = 2. * COMPACT_CARD_PADDING
            + 2. * (label + COMPACT_GROUP_LABEL_GAP + SEGMENT_MIN_HEIGHT)
            + (label
                + COMPACT_GROUP_LABEL_GAP
                + SEGMENT_MIN_HEIGHT
                + COMPACT_GROUP_LABEL_GAP
                + 16.)
            + (label + COMPACT_GROUP_LABEL_GAP + SLIDER_HEIGHT)
            + 3. * COMPACT_GROUP_GAP;
        let used = CONTENT_PADDING_Y + compact + CONTENT_PADDING_BOTTOM;
        assert!(
            used <= body_viewport,
            "compact used={used} viewport={body_viewport}"
        );
        assert!(
            body_viewport - used >= 12.,
            "compact slider should keep bottom margin"
        );
        // 常规模式保持原间距，说明紧凑模式确实减少了纵向占用。
        let normal = 2. * CARD_PADDING
            + 2. * (label + GROUP_LABEL_GAP + SEGMENT_MIN_HEIGHT)
            + (label + GROUP_LABEL_GAP + SEGMENT_MIN_HEIGHT + GROUP_LABEL_GAP + 16. * 2.)
            + (label + GROUP_LABEL_GAP + SLIDER_HEIGHT)
            + 3. * GROUP_GAP;
        assert!(CONTENT_PADDING_Y + normal + CONTENT_PADDING_BOTTOM > body_viewport);
        // 精简排序提示仍完整表达排序方式且双语可用。
        let zh = Labels::new(true);
        let en = Labels::new(false);
        assert!(en.sort_hint_compact.len() < en.sort_hint.len());
        assert!(en.sort_hint_compact.contains("Manual"));
        assert!(!zh.sort_hint_compact.is_empty());
        assert_ne!(zh.sort_hint_compact, en.sort_hint_compact);
    }

    #[test]
    fn reset_window_position_entry_is_low_key_and_bilingual() {
        let zh = Labels::new(true);
        let en = Labels::new(false);
        assert_eq!(zh.reset_window_position, "恢复默认窗口位置");
        assert_eq!(en.reset_window_position, "Reset Window Position");
        assert_ne!(zh.reset_window_position, en.reset_window_position);
        assert!(!zh.reset_window_position.is_empty());
        assert!(!en.reset_window_position.is_empty());
    }
}
