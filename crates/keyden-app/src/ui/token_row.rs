//! 账户行纯绘制：头像、验证码、次行身份、最右细环倒计时与 1 秒对勾反馈。
//! 外部负责元素 ID、整行点击与拖拽等交互；本模块不访问数据、不产生业务副作用。

use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    canvas, div, linear_color_stop, linear_gradient, point, px, rgba, AnyElement, Background,
    FontWeight, LineCap, LineJoin, MouseButton, Path, PathBuilder, PathStyle, StrokeOptions,
};

use super::overlays;
use super::theme::{avatar_hues, mix, with_alpha, Theme};
use crate::services::codes::grouped;

/// 账户行展示数据。
pub struct Row {
    /// 头像首字母来源与身份标题。
    pub title: String,
    /// 次行文案；服务商分组内已去除重复服务商标题。
    pub secondary: String,
    pub code: Option<String>,
    pub remaining: i32,
    pub period: i32,
    pub copied: bool,
    pub pinned: bool,
    pub high_contrast: bool,
    pub base_size: f32,
    /// 在真实投影连续账户段中的位置，决定连续底面圆角与分隔线。
    pub edges: RowEdges,
    /// 界面语言，用于精确秒数提示。
    pub zh: bool,
}

/// 账户行在组内的首尾位置。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowEdges {
    pub first: bool,
    pub last: bool,
}

/// 所有可见文字统一使用 Microsoft YaHei；仅图标字体与矢量路径例外。
const FONT_REGULAR: &str = "Microsoft YaHei";
/// 图标字体族。
const FONT_ICON: &str = "Segoe MDL2 Assets";
/// 置顶图标字形。
const PIN_GLYPH: &str = "\u{e718}";
/// 工具提示显示延迟（毫秒）。
const TOOLTIP_DELAY_MS: u64 = 500;

/// 100% 字号下账户行高度。
const ROW_HEIGHT: f32 = 68.;
/// 行水平内边距。
const ROW_PADDING_X: f32 = 12.;
/// 行垂直内边距。
const ROW_PADDING_Y: f32 = 12.;
/// 连续组圆角。
const GROUP_RADIUS: f32 = 14.;
/// 头像、信息列与右侧列之间的间距。
const ROW_GAP: f32 = 12.;
/// 头像边长。
const AVATAR_SIZE: f32 = 36.;
/// 头像圆角。
const AVATAR_RADIUS: f32 = 10.;
/// 头像首字母字号。
const AVATAR_TEXT_SIZE: f32 = 15.;
/// 验证码字号（行内主角）。
const CODE_SIZE: f32 = 20.;
/// 验证码行高。
const CODE_LINE_HEIGHT: f32 = 26.;
/// 信息列次行字号。
const SECONDARY_SIZE: f32 = 12.;
/// 信息列次行行高。
const SECONDARY_LINE_HEIGHT: f32 = 16.;
/// 验证码与次行之间的间距。
const INFO_GAP: f32 = 2.;
/// 置顶图标字号。
const PIN_SIZE: f32 = 10.;
/// 置顶图标行高。
const PIN_LINE_HEIGHT: f32 = 14.;
/// 右侧固定列宽，对勾/圆环切换时保持不变。
const RING_COLUMN: f32 = 40.;
/// 圆环直径。
const RING_SIZE: f32 = 38.;
/// 圆环线宽。
const RING_STROKE: f32 = 2.2;
/// 圆环数字相对基础字号的比例。
const RING_TEXT_RATIO: f32 = 0.96;
/// 圆环数字最小字号。
const RING_FONT_MIN: f32 = 8.5;
/// 圆环数字最大字号。
const RING_FONT_MAX: f32 = 17.;
/// 圆环内文字在直径去掉双侧描边后的总留白（100% 字号逻辑像素，随行缩放）。
const RING_TEXT_PADDING: f32 = 8.;
/// Microsoft YaHei 数字/单位文字墨迹的半高比例（实测约 0.39em，取 0.40 保守考虑圆弧）。
const RING_TEXT_HALF_HEIGHT_RATIO: f32 = 0.40;

/// 实际字体测量得到的 Microsoft YaHei 字宽比例（40px 实测 / 40）。
const YAHENG_DIGIT_RATIO: f32 = 0.5864;
const YAHENG_SPACE_RATIO: f32 = 0.296;
const YAHENG_DOT_RATIO: f32 = 0.2407;
const YAHENG_M_RATIO: f32 = 0.937;
const YAHENG_H_RATIO: f32 = 0.6157;
const YAHENG_D_RATIO: f32 = 0.6396;
const YAHENG_S_RATIO: f32 = 0.4629;
const YAHENG_Y_RATIO: f32 = 0.5293;
const YAHENG_DASH_RATIO: f32 = 1.0801;
const YAHENG_FALLBACK_RATIO: f32 = 0.6;

/// 浅色账户次行文字。
const ACCOUNT_LIGHT: u32 = 0x5c5e70ff;
/// 深色账户次行文字。
const ACCOUNT_DARK: u32 = 0xb9bbd0ff;
/// 浅色次要文字。
const MUTED_LIGHT: u32 = 0x5c5e70ff;
/// 深色次要文字。
const MUTED_DARK: u32 = 0xa8aabdff;
/// 深色正常倒计时使用更亮的强调色。
const TIMER_NORMAL_DARK: u32 = 0xa4a2ffff;
/// 浅色警告色。
const WARNING_LIGHT: u32 = 0x955500ff;
/// 深色警告色。
const WARNING_DARK: u32 = 0xffc46aff;
/// 浅色临期色。
const CRITICAL_LIGHT: u32 = 0xb42318ff;
/// 深色临期色。
const CRITICAL_DARK: u32 = 0xff908cff;
/// 浅色圆环轨道色。
const TRACK_LIGHT: u32 = 0xe5e7f0ff;
/// 深色圆环轨道色。
const TRACK_DARK: u32 = 0x343648ff;
/// 浅色复制成功色。
const COPIED_LIGHT: u32 = 0x137a42ff;
/// 深色复制成功色。
const COPIED_DARK: u32 = 0x55dd94ff;
/// 分隔线浅色。
const DIVIDER_LIGHT: u32 = 0xe8eaf2ff;
/// 分隔线深色。
const DIVIDER_DARK: u32 = 0x35374aff;

/// 悬停淡入淡出时长（毫秒）。
const FADE_DURATION_MS: u32 = 120;
/// 按下与松开时长（毫秒）。
const PRESS_DURATION_MS: u32 = 80;

/// 倒计时状态。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TimerUrgency {
    Idle,
    Normal,
    Warning,
    Critical,
}

/// 倒计时配色。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TimerColors {
    text: u32,
    track: u32,
    fill: u32,
}

/// 行悬停/按下强度（0..=1）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct RowSurface {
    hover: f32,
    press: f32,
}

/// 头像配色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AvatarColors {
    bg_a: u32,
    bg_b: u32,
    text: u32,
}

/// 行缩放系数；非有限基础字号回退 1。
fn row_scale(base_size: f32) -> f32 {
    if base_size.is_finite() {
        (base_size / 13.).clamp(0.5, 2.)
    } else {
        1.
    }
}

/// 校验码展示文案：6–8 位纯数字按段分组并保留前导零，空值显示占位横线。
fn display_code(code: Option<&str>) -> String {
    code.map(grouped).unwrap_or_else(|| "------".to_owned())
}

/// 紧凑带单位时长：四位及以内秒数直接显示，更长周期依次压缩为小时/天/年，
/// 保证 85% 字号与 i32::MAX 周期仍能放入圆环。
fn compact_duration(seconds: i32) -> String {
    let seconds = seconds.max(0);
    if seconds <= 9999 {
        return seconds.to_string();
    }
    let hours = f64::from(seconds) / 3600.;
    if hours < 10. {
        format!("{hours:.1}h")
    } else if hours < 1000. {
        format!("{hours:.0}h")
    } else {
        let days = (f64::from(seconds) / 86400.).round();
        if days < 1000. {
            format!("{days:.0}d")
        } else {
            let years = (f64::from(seconds) / 31_557_600.).round();
            format!("{years:.0}y")
        }
    }
}

/// 圆环内文案：正常周期显示秒数，超长周期显示紧凑时长，无效周期显示横线。
fn ring_label(remaining: i32, period: i32) -> String {
    if period > 0 {
        compact_duration(remaining)
    } else {
        "—".to_owned()
    }
}

/// 精确秒数提示文案；悬停圆环时展示完整剩余秒数。
fn ring_tooltip_text(remaining: i32, period: i32, zh: bool) -> String {
    if period <= 0 {
        if zh {
            "无效周期".to_owned()
        } else {
            "Invalid period".to_owned()
        }
    } else if zh {
        format!("{} 秒", remaining.max(0))
    } else {
        format!("{} seconds", remaining.max(0))
    }
}

/// 倒计时紧急级别：≤5 秒临期，≤10 秒警告。
fn timer_urgency(remaining: i32, period: i32) -> TimerUrgency {
    if period <= 0 {
        TimerUrgency::Idle
    } else if remaining <= 5 {
        TimerUrgency::Critical
    } else if remaining <= 10 {
        TimerUrgency::Warning
    } else {
        TimerUrgency::Normal
    }
}

/// 剩余比例，夹在 0..=1；无周期时为 0。
fn countdown_progress(remaining: i32, period: i32) -> f32 {
    if period > 0 {
        (remaining as f32 / period as f32).clamp(0., 1.)
    } else {
        0.
    }
}

/// 按实际字体字宽估算文本宽度（逻辑像素）。
fn estimated_text_width(text: &str, font_size: f32) -> f32 {
    let em: f32 = text
        .chars()
        .map(|character| match character {
            '0'..='9' => YAHENG_DIGIT_RATIO,
            ' ' => YAHENG_SPACE_RATIO,
            '.' => YAHENG_DOT_RATIO,
            'm' => YAHENG_M_RATIO,
            'h' => YAHENG_H_RATIO,
            'd' => YAHENG_D_RATIO,
            's' => YAHENG_S_RATIO,
            'y' => YAHENG_Y_RATIO,
            '—' => YAHENG_DASH_RATIO,
            _ => YAHENG_FALLBACK_RATIO,
        })
        .sum();
    em * font_size
}

/// 圆环中心处去掉双侧描边后的可用宽度（再减去总内留白）。
#[cfg(test)]
fn ring_center_width_limit(base_size: f32) -> f32 {
    let scale = row_scale(base_size);
    (RING_SIZE - 2. * RING_STROKE - RING_TEXT_PADDING) * scale
}

/// 指定字号下圆环内侧的可用文字宽度：以文字墨迹半高处圆弧弦宽计算，
/// 确保缩放后四位数字与长周期标签不会贴近描边。
fn ring_text_width_limit(base_size: f32, font_size: f32) -> f32 {
    let scale = row_scale(base_size);
    let inner_radius = ((RING_SIZE - 2. * RING_STROKE) * 0.5 * scale).max(0.);
    let half_height = font_size * RING_TEXT_HALF_HEIGHT_RATIO;
    let squared = inner_radius * inner_radius - half_height * half_height;
    let chord = if squared > 0. {
        2. * squared.sqrt()
    } else {
        0.
    };
    (chord - RING_TEXT_PADDING * scale).max(0.)
}

/// 圆环字号：随基础字号缩放；1–3 位与可容纳的单位标签保持正常字号，
/// 四位数字与超长标签按实际字体宽度和圆弧弦宽逐步压缩，最低保留可读字宽。
fn ring_font_size(base_size: f32, label: &str) -> f32 {
    let base = (base_size * RING_TEXT_RATIO).clamp(RING_FONT_MIN, RING_FONT_MAX);
    let fits = |font: f32| {
        estimated_text_width(label, font) <= ring_text_width_limit(base_size, font) + 1e-4
    };
    if fits(base) {
        return base;
    }
    if !fits(RING_FONT_MIN) {
        return RING_FONT_MIN;
    }
    // 字号增大时文字变宽且弧内弦宽变窄，单调二分求最大可容纳字号。
    let mut low = RING_FONT_MIN;
    let mut high = base;
    for _ in 0..16 {
        let middle = (low + high) * 0.5;
        if fits(middle) {
            low = middle;
        } else {
            high = middle;
        }
    }
    low
}

/// 行高度：所有状态保持同一高度，保证连续组与虚拟列表测量稳定。
fn row_height(base_size: f32) -> f32 {
    let scale = row_scale(base_size);
    (main_content_height(base_size, true) + 2. * ROW_PADDING_Y * scale).max(ROW_HEIGHT * scale)
}

/// 信息列内容高度（不含行内边距）。
fn main_content_height(base_size: f32, has_secondary: bool) -> f32 {
    let scale = row_scale(base_size);
    let content = CODE_LINE_HEIGHT
        + if has_secondary {
            INFO_GAP + SECONDARY_LINE_HEIGHT
        } else {
            0.
        };
    content * scale
}

/// 连续组四角圆角：仅首行上圆角、末行下圆角，单行四角。
fn corner_radii(edges: RowEdges, radius: f32) -> (f32, f32, f32, f32) {
    let top = if edges.first { radius } else { 0. };
    let bottom = if edges.last { radius } else { 0. };
    (top, top, bottom, bottom)
}

/// 末行省略分隔线，其余行从文字列起始位置内缩绘制。
fn shows_divider(edges: RowEdges) -> bool {
    !edges.last
}

/// 倒计时配色：临期使用红色与红色弧，高对比度仅用系统文字色与透明度层级。
fn timer_colors(
    remaining: i32,
    period: i32,
    theme: Theme,
    dark: bool,
    high_contrast: bool,
) -> TimerColors {
    let urgency = timer_urgency(remaining, period);
    if high_contrast {
        return TimerColors {
            text: theme.text,
            track: with_alpha(theme.text, 0x40),
            fill: if period > 0 { theme.text } else { 0x00000000 },
        };
    }
    let track = if dark { TRACK_DARK } else { TRACK_LIGHT };
    match urgency {
        TimerUrgency::Idle => TimerColors {
            text: if dark { MUTED_DARK } else { MUTED_LIGHT },
            track,
            fill: 0x00000000,
        },
        TimerUrgency::Normal => {
            let color = if dark {
                TIMER_NORMAL_DARK
            } else {
                theme.accent
            };
            TimerColors {
                text: color,
                track,
                fill: color,
            }
        }
        TimerUrgency::Warning => {
            let color = if dark { WARNING_DARK } else { WARNING_LIGHT };
            TimerColors {
                text: color,
                track,
                fill: color,
            }
        }
        TimerUrgency::Critical => {
            let color = if dark { CRITICAL_DARK } else { CRITICAL_LIGHT };
            TimerColors {
                text: color,
                track,
                fill: color,
            }
        }
    }
}

/// 置顶图标颜色：高对比度跟随文字色，深色使用更亮的强调色。
fn pin_color(theme: Theme, dark: bool, high_contrast: bool) -> u32 {
    if high_contrast {
        theme.text
    } else if dark {
        TIMER_NORMAL_DARK
    } else {
        theme.accent
    }
}

/// 复制成功对勾颜色：高对比度使用系统文字色。
fn copied_check_color(theme: Theme, dark: bool, high_contrast: bool) -> u32 {
    if high_contrast {
        theme.text
    } else if dark {
        COPIED_DARK
    } else {
        COPIED_LIGHT
    }
}

/// 悬停与按下混合后的行底色，保留主题卡片原有的透明通道。
fn row_surface_color(theme: Theme, dark: bool, high_contrast: bool, surface: RowSurface) -> u32 {
    let hover = blend_strength(surface.hover);
    let press = blend_strength(surface.press);
    let target = if high_contrast {
        theme.text
    } else if dark {
        theme.accent
    } else {
        theme.accent
    };
    let (hover_weight, press_weight) = if high_contrast {
        (0.15, 0.15)
    } else if dark {
        (0.16, 0.12)
    } else {
        (0.10, 0.08)
    };
    let hovered = mix(theme.card, target, hover * hover_weight);
    mix(hovered, target, press * press_weight)
}

/// 分组内相邻行分隔线颜色。
fn divider_color(dark: bool, high_contrast: bool, theme: Theme) -> u32 {
    if high_contrast {
        theme.text
    } else if dark {
        DIVIDER_DARK
    } else {
        DIVIDER_LIGHT
    }
}

/// 清理非有限或越界的混合强度。
fn blend_strength(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0., 1.)
    } else {
        0.
    }
}

/// HSL 转 0xRRGGBBAA，用于生成低饱和头像底色与可读文字色。
fn hsl_to_rgba(hue_deg: u32, saturation: f32, lightness: f32) -> u32 {
    let s = blend_strength(saturation);
    let l = blend_strength(lightness);
    let hue = (hue_deg % 360) as f32 / 360.;
    let channel = |t: f32| -> u32 {
        let q = if l < 0.5 { l * (1. + s) } else { l + s - l * s };
        let p = 2. * l - q;
        let hue_to_rgb = |mut t: f32| -> f32 {
            if t < 0. {
                t += 1.;
            }
            if t > 1. {
                t -= 1.;
            }
            if t < 1. / 6. {
                p + (q - p) * 6. * t
            } else if t < 1. / 2. {
                q
            } else if t < 2. / 3. {
                p + (q - p) * (2. / 3. - t) * 6.
            } else {
                p
            }
        };
        let value = if s <= f32::EPSILON { l } else { hue_to_rgb(t) };
        (value.clamp(0., 1.) * 255.).round() as u32
    };
    let r = channel(hue + 1. / 3.);
    let g = channel(hue);
    let b = channel(hue - 1. / 3.);
    (r << 24) | (g << 16) | (b << 8) | 0xff
}

/// 头像配色：低饱和底色配可读的深/浅文字色；高对比度使用系统色。
fn avatar_palette(title: &str, dark: bool, high_contrast: bool, theme: Theme) -> AvatarColors {
    if high_contrast {
        return AvatarColors {
            bg_a: theme.card,
            bg_b: theme.card,
            text: theme.text,
        };
    }
    let (hue_a, hue_b) = avatar_hues(title);
    if dark {
        AvatarColors {
            bg_a: hsl_to_rgba(hue_a, 0.30, 0.27),
            bg_b: hsl_to_rgba(hue_b, 0.26, 0.23),
            text: hsl_to_rgba(hue_a, 0.55, 0.82),
        }
    } else {
        AvatarColors {
            bg_a: hsl_to_rgba(hue_a, 0.38, 0.90),
            bg_b: hsl_to_rgba(hue_b, 0.32, 0.86),
            text: hsl_to_rgba(hue_a, 0.55, 0.25),
        }
    }
}

/// 线性过渡值；仅保存数值与相对毫秒时间。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tween {
    from: f32,
    to: f32,
    start_ms: u64,
    duration_ms: u32,
}

impl Tween {
    const fn settled(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            start_ms: 0,
            duration_ms: 0,
        }
    }

    fn to(from: f32, to: f32, now_ms: u64, duration_ms: u32, animate: bool) -> Self {
        if !animate || duration_ms == 0 || (from - to).abs() <= f32::EPSILON {
            return Self {
                from: to,
                to,
                start_ms: now_ms,
                duration_ms: 0,
            };
        }
        Self {
            from,
            to,
            start_ms: now_ms,
            duration_ms,
        }
    }

    fn value(&self, now_ms: u64) -> f32 {
        if self.duration_ms == 0 {
            return self.to;
        }
        let elapsed = now_ms.saturating_sub(self.start_ms);
        if elapsed >= u64::from(self.duration_ms) {
            return self.to;
        }
        let progress = elapsed as f32 / self.duration_ms as f32;
        self.from + (self.to - self.from) * progress
    }

    fn active(&self, now_ms: u64) -> bool {
        self.duration_ms > 0 && now_ms.saturating_sub(self.start_ms) < u64::from(self.duration_ms)
    }

    fn retarget(&mut self, now_ms: u64, to: f32, duration_ms: u32, animate: bool) {
        let from = self.value(now_ms);
        *self = Self::to(from, to, now_ms, duration_ms, animate);
    }
}

/// 单行悬停/按下动画模型；纯数值状态，不含账户或验证码。
#[derive(Clone, Copy, Debug)]
struct HighlightModel {
    hovered: bool,
    pressed: bool,
    hover: Tween,
    press: Tween,
}

impl HighlightModel {
    const fn new() -> Self {
        Self {
            hovered: false,
            pressed: false,
            hover: Tween::settled(0.),
            press: Tween::settled(0.),
        }
    }

    /// 处理悬停进入或离开；离开时同时取消按下态。
    fn hover(&mut self, now_ms: u64, entered: bool, animate: bool) -> bool {
        if entered {
            if self.hovered {
                return false;
            }
            self.hovered = true;
            self.hover.retarget(now_ms, 1., FADE_DURATION_MS, animate);
            true
        } else {
            if !self.hovered && !self.pressed {
                return false;
            }
            self.hovered = false;
            self.pressed = false;
            self.hover.retarget(now_ms, 0., FADE_DURATION_MS, animate);
            self.press.retarget(now_ms, 0., PRESS_DURATION_MS, animate);
            true
        }
    }

    /// 处理左键按下与松开。
    fn press(&mut self, now_ms: u64, down: bool, animate: bool) -> bool {
        if down {
            if self.pressed {
                return false;
            }
            self.pressed = true;
            self.press.retarget(now_ms, 1., PRESS_DURATION_MS, animate);
            true
        } else {
            if !self.pressed {
                return false;
            }
            self.pressed = false;
            self.press.retarget(now_ms, 0., PRESS_DURATION_MS, animate);
            true
        }
    }

    fn snapshot(&self, now_ms: u64, animate: bool) -> HighlightSnapshot {
        if !animate {
            return HighlightSnapshot {
                hover: self.hover.to,
                press: self.press.to,
                animating: false,
            };
        }
        HighlightSnapshot {
            hover: self.hover.value(now_ms),
            press: self.press.value(now_ms),
            animating: self.hover.active(now_ms) || self.press.active(now_ms),
        }
    }

    /// 关闭动画时立即落到当前目标，不保留正在进行的过渡。
    fn settle(&mut self) -> bool {
        let hover = Tween::settled(self.hover.to);
        let press = Tween::settled(self.press.to);
        let changed = self.hover != hover || self.press != press;
        self.hover = hover;
        self.press = press;
        changed
    }
}

/// 单帧悬停/按下参数。
#[derive(Clone, Copy, Debug)]
struct HighlightSnapshot {
    hover: f32,
    press: f32,
    animating: bool,
}

/// 每行稳定状态：单调时钟起点与纯动画模型。每个可见行只保留这一处动画时钟。
struct HighlightState {
    origin: Instant,
    model: HighlightModel,
}

impl HighlightState {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
            model: HighlightModel::new(),
        }
    }

    fn now_ms(&self) -> u64 {
        self.origin.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }
}

/// 圆环进度弧几何：返回起点（顶部）、终点与是否大弧；无进度返回 None。
fn ring_arc_geometry(center: (f32, f32), radius: f32, progress: f32) -> Option<(f32, f32, bool)> {
    if !progress.is_finite() || progress <= 0. {
        return None;
    }
    let progress = progress.clamp(0., 1.);
    let angle = -std::f32::consts::FRAC_PI_2 + progress * std::f32::consts::TAU;
    let end_x = center.0 + radius * angle.cos();
    let end_y = center.1 + radius * angle.sin();
    Some((end_x, end_y, progress > 0.5))
}

/// 构建圆环描边路径构造器。
fn stroke_builder(width: f32) -> PathBuilder {
    PathBuilder::stroke(px(width)).with_style(PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }))
}

/// 构建路径；失败时输出固定消息并跳过本条路径。
fn finish_path(builder: PathBuilder) -> Option<Path> {
    match builder.build() {
        Ok(path) => Some(path),
        Err(_) => {
            eprintln!("keyden: 账户行路径构建失败");
            None
        }
    }
}

/// 在圆环 bounds 内绘制轨道与进度弧。
fn paint_ring(
    bounds: gpui::Bounds<gpui::Pixels>,
    progress: f32,
    track: u32,
    fill: u32,
    stroke_width: f32,
    window: &mut gpui::Window,
) {
    let size = bounds.size.width.as_f32();
    if size <= stroke_width * 2. {
        return;
    }
    let center = (
        bounds.origin.x.as_f32() + size * 0.5,
        bounds.origin.y.as_f32() + size * 0.5,
    );
    let radius = (size - stroke_width) * 0.5;
    let radii = point(px(radius), px(radius));
    let top = point(px(center.0), px(center.1 - radius));
    let bottom = point(px(center.0), px(center.1 + radius));

    // 轨道：完整闭合圆环。
    let mut track_builder = stroke_builder(stroke_width);
    track_builder.move_to(top);
    track_builder.arc_to(radii, px(0.), false, true, bottom);
    track_builder.arc_to(radii, px(0.), false, true, top);
    if let Some(path) = finish_path(track_builder) {
        window.paint_path(path, rgba(track));
    }

    if progress <= 0. || fill & 0xff == 0 {
        return;
    }
    let mut arc_builder = stroke_builder(stroke_width);
    arc_builder.move_to(top);
    if progress >= 0.999 {
        // 满环用两段半圆闭合，避免起终点重合时 arc_to 退化。
        arc_builder.arc_to(radii, px(0.), false, true, bottom);
        arc_builder.arc_to(radii, px(0.), false, true, top);
    } else if let Some((end_x, end_y, large_arc)) = ring_arc_geometry(center, radius, progress) {
        arc_builder.arc_to(radii, px(0.), large_arc, true, point(px(end_x), px(end_y)));
    }
    if let Some(path) = finish_path(arc_builder) {
        window.paint_path(path, rgba(fill));
    }
}

/// 在环位置绘制成功对勾，复用同一尺寸与中心。
fn paint_check(
    bounds: gpui::Bounds<gpui::Pixels>,
    color: u32,
    stroke_width: f32,
    window: &mut gpui::Window,
) {
    let size = bounds.size.width.as_f32();
    if size <= 0. {
        return;
    }
    let left = bounds.origin.x.as_f32();
    let top = bounds.origin.y.as_f32();
    let point_at = |x: f32, y: f32| point(px(left + x * size), px(top + y * size));
    let mut builder = stroke_builder(stroke_width);
    builder.move_to(point_at(0.27, 0.52));
    builder.line_to(point_at(0.43, 0.68));
    builder.line_to(point_at(0.74, 0.33));
    if let Some(path) = finish_path(builder) {
        window.paint_path(path, rgba(color));
    }
}

/// 构造账户行；仅负责绘制，不附加 ID 或事件监听。
pub fn row(data: Row, theme: Theme, dark: bool) -> gpui::Div {
    row_with_surface(data, theme, dark, RowSurface::default(), usize::MAX)
}

/// 带悬停/按下底色的账户行实现；`row` 保持空闲态兼容。
fn row_with_surface(
    data: Row,
    theme: Theme,
    dark: bool,
    surface: RowSurface,
    row_id: usize,
) -> gpui::Div {
    let Row {
        mut title,
        mut secondary,
        code,
        remaining,
        period,
        copied,
        pinned,
        high_contrast,
        base_size,
        edges,
        zh,
    } = data;
    let scale = row_scale(base_size);

    // 清理换行；异常数据不撑高行，也不在界面中显示控制字符。
    title.retain(|character| !matches!(character, '\n' | '\r'));
    secondary.retain(|character| !matches!(character, '\n' | '\r'));
    secondary = secondary.trim().to_owned();
    let has_secondary = !secondary.is_empty();

    let initial = title
        .chars()
        .next()
        .map(|character| character.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".to_owned());

    let avatar_colors = avatar_palette(&title, dark, high_contrast, theme);
    let avatar_bg = if high_contrast {
        Background::from(rgba(avatar_colors.bg_a))
    } else {
        linear_gradient(
            135.,
            linear_color_stop(rgba(avatar_colors.bg_a), 0.0),
            linear_color_stop(rgba(avatar_colors.bg_b), 1.0),
        )
    };
    let mut avatar = div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(AVATAR_SIZE * scale))
        .rounded(px(AVATAR_RADIUS * scale))
        .bg(avatar_bg)
        .font_family(FONT_REGULAR)
        .font_weight(FontWeight::BOLD)
        .text_size(px(AVATAR_TEXT_SIZE * scale))
        .line_height(px(AVATAR_TEXT_SIZE * 1.2 * scale))
        .text_color(rgba(avatar_colors.text))
        .child(initial);
    if high_contrast {
        avatar = avatar.border_1().border_color(rgba(theme.text));
    }

    let account_color = if high_contrast {
        theme.text
    } else if dark {
        ACCOUNT_DARK
    } else {
        ACCOUNT_LIGHT
    };
    let code_text = display_code(code.as_deref());

    let code_line = div()
        .flex_none()
        .whitespace_nowrap()
        .font_family(FONT_REGULAR)
        .text_size(px(CODE_SIZE * scale))
        .line_height(px(CODE_LINE_HEIGHT * scale))
        .font_weight(FontWeight::BOLD)
        .text_color(rgba(theme.text))
        .child(code_text);

    let mut main = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .justify_center()
        .items_start()
        .gap(px(INFO_GAP * scale))
        .child(code_line);

    if has_secondary || pinned {
        let mut secondary_row = div()
            .w_full()
            .flex_none()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4. * scale));
        if pinned {
            secondary_row = secondary_row.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(FONT_ICON)
                    .text_size(px(PIN_SIZE * scale))
                    .line_height(px(PIN_LINE_HEIGHT * scale))
                    .text_color(rgba(pin_color(theme, dark, high_contrast)))
                    .child(PIN_GLYPH),
            );
        }
        if has_secondary {
            secondary_row = secondary_row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(FONT_REGULAR)
                    .text_size(px(SECONDARY_SIZE * scale))
                    .line_height(px(SECONDARY_LINE_HEIGHT * scale))
                    .text_color(rgba(account_color))
                    .child(secondary),
            );
        }
        main = main.child(secondary_row);
    }

    // 右侧圆环/对勾固定在同一列，状态切换不改变列宽。
    let side = div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(px(RING_COLUMN * scale))
        .child(ring_or_check(
            row_id,
            remaining,
            period,
            copied,
            theme,
            dark,
            high_contrast,
            base_size,
            zh,
        ));

    let surface_color = row_surface_color(theme, dark, high_contrast, surface);
    let (tl, tr, br, bl) = corner_radii(edges, GROUP_RADIUS * scale);
    let mut row = div()
        .w_full()
        .h(px(row_height(base_size)))
        .px(px(ROW_PADDING_X * scale))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(ROW_GAP * scale))
        .overflow_hidden()
        .rounded_tl(px(tl))
        .rounded_tr(px(tr))
        .rounded_br(px(br))
        .rounded_bl(px(bl))
        .bg(rgba(surface_color))
        .font_family(FONT_REGULAR)
        .child(avatar)
        .child(main)
        .child(side);

    if high_contrast {
        row = row.border_l_1().border_r_1().border_color(rgba(theme.text));
        if edges.first {
            row = row.border_t_1();
        }
        if edges.last {
            row = row.border_b_1();
        }
    }

    if shows_divider(edges) {
        let divider = divider_color(dark, high_contrast, theme);
        row = row.relative().child(
            div()
                .absolute()
                .left(px((ROW_PADDING_X + AVATAR_SIZE + ROW_GAP) * scale))
                .right(px(ROW_PADDING_X * scale))
                .bottom_0()
                .h(px(1.))
                .bg(rgba(divider)),
        );
    }

    row
}

/// 圆环或对勾区域；两种状态占用同一尺寸与位置。
fn ring_or_check(
    row_id: usize,
    remaining: i32,
    period: i32,
    copied: bool,
    theme: Theme,
    dark: bool,
    high_contrast: bool,
    base_size: f32,
    zh: bool,
) -> AnyElement {
    let scale = row_scale(base_size);
    let diameter = RING_SIZE * scale;
    let stroke = RING_STROKE * scale;
    if copied {
        let color = copied_check_color(theme, dark, high_contrast);
        return canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                paint_check(bounds, color, 2.2 * scale, window);
            },
        )
        .size(px(diameter))
        .into_any();
    }

    let label = ring_label(remaining, period);
    let font = ring_font_size(base_size, &label);
    let colors = timer_colors(remaining, period, theme, dark, high_contrast);
    let progress = countdown_progress(remaining, period);
    let ring = div()
        .id(("account-ring", row_id))
        .relative()
        .flex_none()
        .size(px(diameter))
        .flex()
        .items_center()
        .justify_center()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    paint_ring(bounds, progress, colors.track, colors.fill, stroke, window);
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        )
        .child(
            div()
                .font_family(FONT_REGULAR)
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(font))
                .line_height(px(font * 1.12))
                .text_color(rgba(colors.text))
                .child(label),
        );

    let mut ring = ring;
    if period > 0 {
        let hint = ring_tooltip_text(remaining, period, zh);
        ring = ring
            .tooltip_show_delay(std::time::Duration::from_millis(TOOLTIP_DELAY_MS))
            .tooltip(move |_window, cx| {
                overlays::tooltip_view(hint.clone(), theme, dark, high_contrast, cx)
            });
    }
    ring.into_any()
}

/// 构造带悬停底色动画的账户行；返回带独立悬停事件的整行元素。
pub fn enhanced_row(
    data: Row,
    theme: Theme,
    dark: bool,
    animate: bool,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
    id: usize,
) -> AnyElement {
    if data.high_contrast {
        return row(data, theme, dark).into_any();
    }

    let state = window.use_keyed_state(("enhanced-row-highlight", id), cx, |_, _| {
        HighlightState::new()
    });
    if !animate {
        state.update(cx, |state, _| {
            state.model.settle();
        });
    }

    let snapshot = {
        let state = state.read(cx);
        state.model.snapshot(state.now_ms(), animate)
    };
    if snapshot.animating {
        window.request_animation_frame();
    }
    let surface = RowSurface {
        hover: snapshot.hover.clamp(0., 1.),
        press: snapshot.press.clamp(0., 1.),
    };

    let hover_state = state.clone();
    let down_state = state.clone();
    let up_state = state.clone();
    let up_out_state = state.clone();

    let row = row_with_surface(data, theme, dark, surface, id);
    div()
        .relative()
        .w_full()
        .id(("account-row-surface", id))
        .on_hover(move |hovered: &bool, _window, cx| {
            hover_state.update(cx, |state, cx| {
                let now_ms = state.now_ms();
                if state.model.hover(now_ms, *hovered, animate) {
                    cx.notify();
                }
            });
        })
        .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
            down_state.update(cx, |state, cx| {
                let now_ms = state.now_ms();
                if state.model.press(now_ms, true, animate) {
                    cx.notify();
                }
            });
        })
        .on_mouse_up(MouseButton::Left, move |_, _window, cx| {
            up_state.update(cx, |state, cx| {
                let now_ms = state.now_ms();
                if state.model.press(now_ms, false, animate) {
                    cx.notify();
                }
            });
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _window, cx| {
            up_out_state.update(cx, |state, cx| {
                let now_ms = state.now_ms();
                if state.model.press(now_ms, false, animate) {
                    cx.notify();
                }
            });
        })
        .child(row)
        .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "actual={actual}, expected={expected}"
        );
    }

    fn luminance(color: u32) -> f32 {
        let channel = |shift: u32| {
            let value = ((color >> shift) & 0xff) as f32 / 255.;
            if value <= 0.03928 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(24) + 0.7152 * channel(16) + 0.0722 * channel(8)
    }

    fn contrast(foreground: u32, background: u32) -> f32 {
        let a = luminance(foreground);
        let b = luminance(background);
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn light_theme() -> Theme {
        Theme {
            panel: 0xf2f3f7ff,
            card: 0xffffffff,
            input: 0xf4f5faff,
            text: 0x1d1d2bff,
            code: 0xf0f1f8ff,
            accent: 0x5856d6ff,
        }
    }

    fn dark_theme() -> Theme {
        Theme {
            panel: 0x1c1d26ff,
            card: 0x262735ff,
            input: 0x2b2d3dff,
            text: 0xf2f3f8ff,
            code: 0x1f2130ff,
            accent: 0x7c7af0ff,
        }
    }

    #[test]
    fn fade_endpoints_at_120ms_and_retarget_from_current() {
        let mut model = HighlightModel::new();
        assert!(model.hover(1_000, true, true));
        assert_close(model.hover.value(1_000), 0.);
        assert_close(model.hover.value(1_060), 0.5);
        assert_close(model.hover.value(1_120), 1.);
        assert!(model.snapshot(1_119, true).animating);
        assert!(!model.snapshot(1_120, true).animating);

        assert!(model.hover(2_000, false, true));
        assert_close(model.hover.value(2_000), 1.);
        assert_close(model.hover.value(2_060), 0.5);
        assert_close(model.hover.value(2_120), 0.);
        assert!(model.snapshot(2_119, true).animating);
        assert!(!model.snapshot(2_120, true).animating);

        // 快速反向操作从当前进度接续。
        assert!(model.hover(3_000, true, true));
        assert_close(model.hover.value(3_060), 0.5);
        assert!(model.hover(3_060, false, true));
        assert_close(model.hover.value(3_060), 0.5);
        assert_close(model.hover.value(3_120), 0.25);
        assert_close(model.hover.value(3_180), 0.);
    }

    #[test]
    fn press_endpoints_at_80ms() {
        let mut model = HighlightModel::new();
        assert!(model.hover(0, true, true));
        assert!(model.press(0, true, true));
        assert_close(model.press.value(0), 0.);
        assert_close(model.press.value(40), 0.5);
        assert_close(model.press.value(80), 1.);
        assert!(model.press.active(79));
        assert!(!model.press.active(80));

        assert!(model.press(100, false, true));
        assert_close(model.press.value(100), 1.);
        assert_close(model.press.value(140), 0.5);
        assert_close(model.press.value(180), 0.);
        assert!(model.press.active(179));
        assert!(!model.press.active(180));
    }

    #[test]
    fn disabled_animation_snaps_without_frames() {
        let mut model = HighlightModel::new();
        assert!(model.hover(100, true, false));
        let hovered = model.snapshot(100, false);
        assert_close(hovered.hover, 1.);
        assert_close(hovered.press, 0.);
        assert!(!hovered.animating);

        assert!(model.press(110, true, false));
        let pressed = model.snapshot(110, false);
        assert_close(pressed.press, 1.);
        assert!(!pressed.animating);

        assert!(model.hover(120, false, false));
        let left = model.snapshot(120, false);
        assert_close(left.hover, 0.);
        assert_close(left.press, 0.);
        assert!(!left.animating);

        // 关闭动画时 settle 立即结束所有过渡。
        assert!(model.hover(200, true, true));
        assert!(model.press(200, true, true));
        assert!(model.settle());
        assert!(!model.snapshot(200, true).animating);
        assert_close(model.snapshot(200, true).hover, 1.);
        assert_close(model.snapshot(200, true).press, 1.);
        assert!(!model.settle());
    }

    #[test]
    fn code_display_preserves_leading_zeros_and_segments() {
        assert_eq!(display_code(Some("012345")), "012 345");
        assert_eq!(display_code(Some("0001234")), "0001 234");
        assert_eq!(display_code(Some("00001234")), "0000 1234");
        assert_eq!(display_code(Some("000000")), "000 000");
        assert_eq!(display_code(Some("12345")), "12345");
        assert_eq!(display_code(Some("123456789")), "123456789");
        assert_eq!(display_code(Some("12a456")), "12a456");
        assert_eq!(display_code(None), "------");
    }

    #[test]
    fn timer_urgency_thresholds() {
        assert_eq!(timer_urgency(30, 0), TimerUrgency::Idle);
        assert_eq!(timer_urgency(30, -1), TimerUrgency::Idle);
        assert_eq!(timer_urgency(0, 30), TimerUrgency::Critical);
        assert_eq!(timer_urgency(-1, 30), TimerUrgency::Critical);
        assert_eq!(timer_urgency(1, 30), TimerUrgency::Critical);
        assert_eq!(timer_urgency(5, 30), TimerUrgency::Critical);
        assert_eq!(timer_urgency(6, 30), TimerUrgency::Warning);
        assert_eq!(timer_urgency(10, 30), TimerUrgency::Warning);
        assert_eq!(timer_urgency(11, 30), TimerUrgency::Normal);
        assert_eq!(timer_urgency(3541, 3600), TimerUrgency::Normal);
    }

    #[test]
    fn countdown_progress_clamps_and_ring_label_handles_long_periods() {
        assert_close(countdown_progress(30, 0), 0.);
        assert_close(countdown_progress(30, -5), 0.);
        assert_close(countdown_progress(0, 30), 0.);
        assert_close(countdown_progress(-3, 30), 0.);
        assert_close(countdown_progress(15, 30), 0.5);
        assert_close(countdown_progress(30, 30), 1.);
        assert_close(countdown_progress(60, 30), 1.);

        // 1–4 位秒数直接显示，长周期使用紧凑带单位时长；无效周期显示横线。
        assert_eq!(ring_label(5, 30), "5");
        assert_eq!(ring_label(24, 30), "24");
        assert_eq!(ring_label(3541, 3600), "3541");
        assert_eq!(ring_label(9999, 36000), "9999");
        assert_eq!(ring_label(10_000, 36_000), "2.8h");
        assert_eq!(ring_label(36_000, 36_000), "10h");
        assert_eq!(ring_label(100_000, 100_000), "28h");
        assert_eq!(ring_label(3600 * 1000, 3600 * 1000), "42d");
        assert_eq!(ring_label(999 * 86400, 999 * 86400), "999d");
        assert_eq!(ring_label(1000 * 86400, 1000 * 86400), "3y");
        assert_eq!(ring_label(i32::MAX, i32::MAX), "68y");
        assert_eq!(ring_label(30, 0), "—");
        assert_eq!(ring_label(-5, 30), "0");
        assert_eq!(ring_tooltip_text(3541, 3600, true), "3541 秒");
        assert_eq!(ring_tooltip_text(3541, 3600, false), "3541 seconds");
        assert_eq!(ring_tooltip_text(30, 0, true), "无效周期");
        assert_eq!(ring_tooltip_text(30, 0, false), "Invalid period");
    }

    #[test]
    fn measured_yahei_widths_fit_narrow_panel_and_ring() {
        // 340 窗口减去列表左右 10px 与 6px 滚动条后的账户行宽度。
        let row_width = 340. - 20. - 6.;
        for base in [11., 13., 17.] {
            let scale = row_scale(base);
            let main = row_width
                - 2. * ROW_PADDING_X * scale
                - AVATAR_SIZE * scale
                - ROW_GAP * scale
                - RING_COLUMN * scale;
            for code in ["012345", "0001234", "00001234", "99999999"] {
                let text = display_code(Some(code));
                let width = estimated_text_width(&text, CODE_SIZE * scale);
                assert!(
                    width <= main,
                    "code {code} clipped at base={base}: {width} > {main}"
                );
            }
            for label in [
                "0", "24", "3561", "9999", "2.8h", "10h", "28h", "42d", "999d", "999h", "68y",
            ] {
                let font = ring_font_size(base, label);
                let width = estimated_text_width(label, font);
                let limit = ring_text_width_limit(base, font);
                assert!(
                    width <= limit + 0.05,
                    "ring label {label} overflow at base={base}: {width} > {limit}"
                );
                assert!(font >= RING_FONT_MIN);
            }
            assert!(ring_text_width_limit(base, ring_font_size(base, "3561")) > 0.);
        }
        // 实测字宽比例：8 位带分隔验证码宽度约 4.9873em，不再使用 Consolas 0.62 估算。
        assert_close(estimated_text_width("0000 1234", 20.), 99.744);
        assert_close(estimated_text_width("0", 40.), 23.456);
    }

    #[test]
    fn ring_progress_and_labels_preserve_remaining_and_period_semantics() {
        // 1 秒周期剩 1 秒仍是满环；其余比例直接由 remaining / period 计算。
        assert_close(countdown_progress(1, 1), 1.);
        assert_close(countdown_progress(1, 30), 1. / 30.);
        assert_close(countdown_progress(5, 30), 5. / 30.);
        assert_close(countdown_progress(3561, 3600), 3561. / 3600.);
        assert_eq!(ring_label(1, 1), "1");
        assert_eq!(ring_label(1, 30), "1");
        assert_eq!(ring_label(5, 30), "5");
        assert_eq!(ring_label(3561, 3600), "3561");
        // 精确秒数提示不因四位压缩或长周期紧凑格式而改变。
        assert_eq!(ring_tooltip_text(1, 1, true), "1 秒");
        assert_eq!(ring_tooltip_text(3561, 3600, false), "3561 seconds");
        assert_eq!(
            ring_tooltip_text(i32::MAX, i32::MAX, true),
            format!("{} 秒", i32::MAX)
        );
    }

    #[test]
    fn four_digit_timer_keeps_inner_padding_at_85_100_130_percent() {
        let label = ring_label(3561, 3600);
        assert_eq!(label, "3561");
        for base in [11., 13., 17.] {
            let scale = row_scale(base);
            let font = ring_font_size(base, &label);
            let normal = (base * RING_TEXT_RATIO).clamp(RING_FONT_MIN, RING_FONT_MAX);
            let width = estimated_text_width(&label, font);
            let arc_limit = ring_text_width_limit(base, font);
            let center_limit = ring_center_width_limit(base);
            let inner_without_stroke = (RING_SIZE - 2. * RING_STROKE) * scale;
            assert!(font < normal, "four digits should shrink at base={base}");
            assert!(font >= RING_FONT_MIN);
            assert!(
                width <= arc_limit + 0.01,
                "four digit overflow at base={base}: {width} > {arc_limit}"
            );
            // 圆弧内留白不小于约 8 个逻辑像素（随字号缩放），且考虑文字半高弦宽。
            assert!(arc_limit <= center_limit + 1e-4);
            assert!(
                inner_without_stroke - width >= RING_TEXT_PADDING * scale - 0.01,
                "four digit inner padding too small at base={base}: {} < {}",
                inner_without_stroke - width,
                RING_TEXT_PADDING * scale
            );
        }
    }

    #[test]
    fn one_to_three_digit_timers_keep_normal_font_at_all_scales() {
        for base in [11., 13., 17.] {
            let normal = (base * RING_TEXT_RATIO).clamp(RING_FONT_MIN, RING_FONT_MAX);
            for label in ["1", "24", "356", "999"] {
                let font = ring_font_size(base, label);
                assert_close(font, normal);
                let width = estimated_text_width(label, font);
                let limit = ring_text_width_limit(base, font);
                assert!(
                    width <= limit + 0.01,
                    "{label} overflow at base={base}: {width} > {limit}"
                );
            }
        }
    }

    #[test]
    fn compact_long_periods_fit_at_85_percent_and_i32_max() {
        let labels = [
            ring_label(10_000, 36_000),
            ring_label(36_000, 36_000),
            ring_label(100_000, 100_000),
            ring_label(999 * 86400, 999 * 86400),
            ring_label(3600 * 1000, 3600 * 1000),
            ring_label(i32::MAX, i32::MAX),
        ];
        assert_eq!(ring_label(i32::MAX, i32::MAX), "68y");
        for base in [11., 13., 17.] {
            for label in &labels {
                assert!(
                    label.chars().count() <= 4,
                    "compact label too long: {label}"
                );
                let font = ring_font_size(base, label.as_str());
                let width = estimated_text_width(label.as_str(), font);
                let limit = ring_text_width_limit(base, font);
                assert!(font >= RING_FONT_MIN);
                assert!(
                    width <= limit + 0.01,
                    "compact {label} overflow at base={base}: {width} > {limit}"
                );
            }
        }
    }

    #[test]
    fn row_heights_and_ring_column_stay_stable_across_font_scales() {
        for base in [11., 13., 17.] {
            let scale = row_scale(base);
            let height = row_height(base);
            assert_close(height, ROW_HEIGHT * scale);
            let main = main_content_height(base, true);
            assert!(main + 2. * ROW_PADDING_Y * scale <= height + 1e-4);
            assert!(AVATAR_SIZE * scale <= height);
            assert!(RING_SIZE * scale <= height);
            assert_close(row_height(base), row_height(base));
            // 圆环列宽只依赖字号缩放，不随复制成功/剩余秒数变化。
            assert_close(RING_COLUMN * scale, 40. * scale);
        }
        assert_close(row_height(13.), 68.);
        assert_close(row_height(f32::NAN), 68.);
    }

    #[test]
    fn ring_arc_geometry_starts_at_top_and_clamps() {
        assert!(ring_arc_geometry((0., 0.), 10., 0.).is_none());
        assert!(ring_arc_geometry((0., 0.), 10., -1.).is_none());
        assert!(ring_arc_geometry((0., 0.), 10., f32::NAN).is_none());
        let (x, y, large) = ring_arc_geometry((0., 0.), 10., 0.25).unwrap();
        assert_close(x, 10.);
        assert_close(y, 0.);
        assert!(!large);
        let (x, y, large) = ring_arc_geometry((0., 0.), 10., 0.5).unwrap();
        assert_close(x, 0.);
        assert_close(y, 10.);
        assert!(!large);
        let (x, y, large) = ring_arc_geometry((0., 0.), 10., 0.75).unwrap();
        assert_close(x, -10.);
        assert_close(y, 0.);
        assert!(large);
        let (x, y, large) = ring_arc_geometry((0., 0.), 10., 1.).unwrap();
        assert_close(x, 0.);
        assert_close(y, -10.);
        assert!(large);
    }

    #[test]
    fn row_edges_map_to_continuous_group_corners() {
        assert_eq!(
            corner_radii(
                RowEdges {
                    first: true,
                    last: false
                },
                14.
            ),
            (14., 14., 0., 0.)
        );
        assert_eq!(
            corner_radii(
                RowEdges {
                    first: false,
                    last: false
                },
                14.
            ),
            (0., 0., 0., 0.)
        );
        assert_eq!(
            corner_radii(
                RowEdges {
                    first: false,
                    last: true
                },
                14.
            ),
            (0., 0., 14., 14.)
        );
        assert_eq!(
            corner_radii(
                RowEdges {
                    first: true,
                    last: true
                },
                14.
            ),
            (14., 14., 14., 14.)
        );
        assert!(shows_divider(RowEdges {
            first: true,
            last: false
        }));
        assert!(shows_divider(RowEdges {
            first: false,
            last: false
        }));
        assert!(!shows_divider(RowEdges {
            first: false,
            last: true
        }));
        assert!(!shows_divider(RowEdges {
            first: true,
            last: true
        }));
    }

    #[test]
    fn timer_colors_are_distinct_and_legible() {
        let light = light_theme();
        let dark = dark_theme();
        for (theme, is_dark) in [(light, false), (dark, true)] {
            let normal = timer_colors(30, 30, theme, is_dark, false);
            let warning = timer_colors(8, 30, theme, is_dark, false);
            let critical = timer_colors(3, 30, theme, is_dark, false);
            let idle = timer_colors(0, 0, theme, is_dark, false);
            assert_ne!(normal.text, warning.text);
            assert_ne!(warning.text, critical.text);
            assert_ne!(normal.text, idle.text);
            assert_eq!(normal.fill, normal.text);
            assert_eq!(warning.fill, warning.text);
            assert_eq!(critical.fill, critical.text);
            assert_eq!(idle.fill & 0xff, 0);
            for colors in [normal, warning, critical, idle] {
                assert!(contrast(colors.text, theme.card) >= 4.5);
                assert_ne!(colors.track, colors.text);
            }
            assert!(contrast(normal.fill, theme.card) >= 3.0);
            assert!(contrast(warning.fill, theme.card) >= 3.0);
            assert!(contrast(critical.fill, theme.card) >= 3.0);
            assert!(contrast(ACCOUNT_LIGHT, light.card) >= 4.5);
            assert!(contrast(ACCOUNT_DARK, dark.card) >= 4.5);
            assert!(contrast(divider_color(is_dark, false, theme), theme.card) < 1.6);
        }
        let hc = timer_colors(3, 30, light, false, true);
        assert_eq!(hc.text, light.text);
        assert_eq!(hc.fill, light.text);
        assert_ne!(hc.track & 0xff, 0);
        let hc_idle = timer_colors(30, 0, light, false, true);
        assert_eq!(hc_idle.fill & 0xff, 0);
    }

    #[test]
    fn copied_check_and_pin_colors_follow_theme() {
        let light = light_theme();
        let dark = dark_theme();
        assert_eq!(pin_color(light, false, true), light.text);
        assert_ne!(pin_color(light, false, false), light.text);
        assert!(contrast(pin_color(light, false, false), light.card) >= 4.5);
        assert!(contrast(pin_color(dark, true, false), dark.card) >= 4.5);

        let copied_light = copied_check_color(light, false, false);
        let copied_dark = copied_check_color(dark, true, false);
        assert_eq!(copied_light, COPIED_LIGHT);
        assert_eq!(copied_dark, COPIED_DARK);
        assert!(contrast(copied_light, light.card) >= 4.5);
        assert!(contrast(copied_dark, dark.card) >= 4.5);
        assert_eq!(copied_check_color(light, false, true), light.text);
        assert_eq!(copied_check_color(dark, true, true), dark.text);
    }

    #[test]
    fn hover_and_press_surfaces_preserve_alpha_and_borderless_groups() {
        let light = Theme {
            panel: 0xf2f3f7d1,
            card: 0xffffffd6,
            input: 0xf4f5faff,
            text: 0x1d1d2bff,
            code: 0xf0f1f8ff,
            accent: 0x5856d6ff,
        };
        let dark = Theme {
            panel: 0x1c1d26db,
            card: 0x262735e6,
            input: 0x2b2d3dff,
            text: 0xf2f3f8ff,
            code: 0x1f2130ff,
            accent: 0x7c7af0ff,
        };
        for (theme, is_dark) in [(light, false), (dark, true)] {
            let idle = row_surface_color(theme, is_dark, false, RowSurface::default());
            assert_eq!(idle, theme.card);
            let hover = row_surface_color(
                theme,
                is_dark,
                false,
                RowSurface {
                    hover: 1.,
                    press: 0.,
                },
            );
            let press = row_surface_color(
                theme,
                is_dark,
                false,
                RowSurface {
                    hover: 1.,
                    press: 1.,
                },
            );
            assert_ne!(hover, idle);
            assert_ne!(press, hover);
            assert_ne!(press, idle);
            assert_eq!(idle & 0xff, theme.card & 0xff);
            assert_eq!(hover & 0xff, theme.card & 0xff);
            assert_eq!(press & 0xff, theme.card & 0xff);
            assert_eq!(
                row_surface_color(theme, is_dark, false, RowSurface::default()),
                theme.card
            );
        }
        // 高对比度仍使用系统文字色叠层并保留既有底色。
        let hc = light_theme();
        let hovered = row_surface_color(
            hc,
            false,
            true,
            RowSurface {
                hover: 1.,
                press: 0.,
            },
        );
        let pressed = row_surface_color(
            hc,
            false,
            true,
            RowSurface {
                hover: 1.,
                press: 1.,
            },
        );
        assert_ne!(hovered, hc.card);
        assert_ne!(pressed, hovered);
        assert_close(blend_strength(f32::NAN), 0.);
        assert_close(blend_strength(-1.), 0.);
        assert_close(blend_strength(2.), 1.);
    }

    #[test]
    fn avatar_palette_is_low_saturation_and_readable() {
        for title in ["GitHub", "Google", "Microsoft", "中文服务商", "A"] {
            for dark in [false, true] {
                let theme = if dark { dark_theme() } else { light_theme() };
                let colors = avatar_palette(title, dark, false, theme);
                assert_ne!(colors.bg_a, colors.text);
                assert_ne!(colors.bg_b, colors.text);
                assert!(contrast(colors.text, colors.bg_a) >= 4.5);
                assert!(contrast(colors.text, colors.bg_b) >= 4.5);
                // 低饱和底色：三通道最大最小差值不应接近高饱和纯色。
                let chroma = |color: u32| {
                    let r = ((color >> 24) & 0xff) as i32;
                    let g = ((color >> 16) & 0xff) as i32;
                    let b = ((color >> 8) & 0xff) as i32;
                    r.max(g).max(b) - r.min(g).min(b)
                };
                assert!(chroma(colors.bg_a) < 140);
                assert!(chroma(colors.bg_b) < 140);
            }
            let hc = avatar_palette(title, false, true, light_theme());
            assert_eq!(hc.bg_a, light_theme().card);
            assert_eq!(hc.bg_b, light_theme().card);
            assert_eq!(hc.text, light_theme().text);
        }
        // 非法色值仍被夹紧到合法范围。
        let _ = hsl_to_rgba(400, 2., -1.);
        let _ = hsl_to_rgba(0, f32::NAN, f32::INFINITY);
    }
}
