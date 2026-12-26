//! 账户行纯绘制：头像、验证码、次行身份、最右细环倒计时与 1 秒对勾反馈。
//! 外部负责元素 ID、整行点击与拖拽等交互；本模块不访问数据、不产生业务副作用。

mod avatar;
mod metrics;

use std::rc::Rc;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    anchored, canvas, deferred, div, point, px, rgba, AnyElement, FontWeight, LineCap, LineJoin,
    MouseButton, Path, PathBuilder, PathStyle, StrokeOptions,
};

use super::overlays;
use super::theme::{
    self, avatar_hues, mix, with_alpha, Theme, ICON_FONT_FAMILY as FONT_ICON,
    TEXT_FONT_FAMILY as FONT_REGULAR, TOOLTIP_DELAY_MS,
};
use crate::services::codes::grouped;
pub use avatar::avatar;
use avatar::VectorCache;
pub use metrics::{row_height, Presentation};
use metrics::{MeasuredRow, Ring};

/// 账户行展示数据。
pub struct Row {
    /// 快照与分组决定的只读身份，内部缓存最近一次测量结果。
    pub identity: Rc<Presentation>,
    pub compact: bool,
    pub selected: bool,
    pub highlighted: bool,
    pub show_identity: bool,
    pub detail_above: bool,
    pub width: f32,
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

const PIN_GLYPH: &str = "\u{e718}";
const GROUP_RADIUS: f32 = 12.;
const PIN_SIZE: f32 = 10.;
const PIN_LINE_HEIGHT: f32 = 14.;
const FADE_DURATION_MS: u32 = 90;
const PRESS_DURATION_MS: u32 = 50;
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
    if (hours * 10.).round() < 100. {
        format!("{hours:.1}h")
    } else if hours.round() < 1000. {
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
    let text = match urgency {
        TimerUrgency::Idle => theme::muted_color(dark),
        TimerUrgency::Normal => theme::source_color(dark),
        TimerUrgency::Warning => theme::warning_color(dark),
        TimerUrgency::Critical => theme::danger_color(dark),
    };
    TimerColors {
        text,
        track: theme::track_color(dark),
        fill: if period > 0 { text } else { 0 },
    }
}

fn pin_color(theme: Theme, dark: bool, high_contrast: bool) -> u32 {
    if high_contrast {
        theme.text
    } else {
        theme::source_color(dark)
    }
}

fn copied_check_color(theme: Theme, dark: bool, high_contrast: bool) -> u32 {
    if high_contrast {
        theme.text
    } else {
        theme::success_color(dark)
    }
}

/// 悬停与按下仅改变底色，键盘选择另绘制固定的内侧强调线。
fn row_surface_color(theme: Theme, dark: bool, high_contrast: bool, surface: RowSurface) -> u32 {
    let hover = blend_strength(surface.hover);
    let press = blend_strength(surface.press);
    let target = if high_contrast {
        theme.text
    } else {
        theme.accent
    };
    let weight = if high_contrast {
        0.10
    } else if dark {
        0.12
    } else {
        0.08
    };
    mix(theme.card, target, (hover + press) * weight * 0.6)
}

fn divider_color(dark: bool, high_contrast: bool, theme: Theme) -> u32 {
    if high_contrast {
        theme.text
    } else {
        theme::separator_color(dark)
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
    avatar: VectorCache,
}

impl HighlightState {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
            model: HighlightModel::new(),
            avatar: VectorCache::default(),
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

/// 选中和短时强调不改变列宽、文字位置以及命中区域。
fn row_with_surface(
    data: Row,
    measured: &MeasuredRow,
    theme: Theme,
    dark: bool,
    surface: RowSurface,
    row_id: usize,
    vector_cache: VectorCache,
) -> gpui::Div {
    let Row {
        identity,
        code,
        remaining,
        period,
        copied,
        pinned,
        high_contrast,
        base_size,
        edges,
        zh,
        selected,
        highlighted,
        compact,
        width,
        show_identity,
        detail_above,
    } = data;
    let scale = row_scale(base_size);
    let columns = measured.columns;
    let height = row_height(base_size, compact);
    let avatar = measured.avatar.render(
        columns.avatar_size,
        theme,
        high_contrast,
        Some(vector_cache),
    );
    let account_color = if high_contrast {
        theme.text
    } else {
        theme::muted_color(dark)
    };
    let mut main = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .justify_center()
        .items_start()
        .gap(px(2. * scale))
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .font_family(FONT_REGULAR)
                .text_size(px(columns.code_size))
                .line_height(px(measured.code_line))
                .font_weight(FontWeight::BOLD)
                .text_color(rgba(theme.text))
                .child(display_code(code.as_deref())),
        );

    if !identity.text.is_empty() || pinned {
        let mut detail = div()
            .w_full()
            .flex_none()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4. * scale));
        if pinned {
            detail = detail.child(
                div()
                    .flex_none()
                    .font_family(FONT_ICON)
                    .w(px(PIN_SIZE * scale))
                    .text_size(px(PIN_SIZE * scale))
                    .line_height(px(PIN_LINE_HEIGHT * scale))
                    .text_color(rgba(pin_color(theme, dark, high_contrast)))
                    .child(PIN_GLYPH),
            );
        }
        if !identity.text.is_empty() {
            detail = detail.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(FONT_REGULAR)
                    .text_size(px(columns.secondary_size))
                    .line_height(px(measured.secondary_line))
                    .text_color(rgba(account_color))
                    .child(measured.secondary.clone()),
            );
        }
        main = main.child(detail);
    }

    let shortened = identity.text != measured.secondary;
    let mut info = main.id(("account-info", row_id));
    if shortened {
        let hint = measured.detail.clone();
        info = info
            .tooltip_show_delay(std::time::Duration::from_millis(TOOLTIP_DELAY_MS))
            .tooltip(move |_window, cx| {
                overlays::tooltip_view(hint.to_string(), theme, dark, high_contrast, base_size, cx)
            });
    }
    let side = div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(px(columns.ring.column))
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
            columns.ring,
        ));

    let surface_color = selection_color(theme, dark, high_contrast, surface, selected, highlighted);
    let (tl, tr, br, bl) = corner_radii(edges, GROUP_RADIUS);
    let mut row = div()
        .relative()
        .w_full()
        .h(px(height))
        .px(px(columns.padding))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(columns.gap))
        .overflow_hidden()
        .rounded_tl(px(tl))
        .rounded_tr(px(tr))
        .rounded_br(px(br))
        .rounded_bl(px(bl))
        .bg(rgba(surface_color))
        .font_family(FONT_REGULAR)
        .child(avatar)
        .child(info)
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
        row = row.child(
            div()
                .absolute()
                .left(px(columns.padding + columns.avatar_size + columns.gap))
                .right(px(columns.padding))
                .bottom_0()
                .h(px(1.))
                .bg(rgba(divider_color(dark, high_contrast, theme))),
        );
    }
    let accent = if high_contrast {
        theme.text
    } else {
        theme.accent
    };
    if selected {
        row = row.child(
            div()
                .absolute()
                .left(px(2.))
                .top(px(8.))
                .bottom(px(8.))
                .w(px(2.))
                .bg(rgba(accent)),
        );
    }
    if highlighted || (selected && high_contrast) {
        row = row.child(
            div()
                .absolute()
                .top(px(2.))
                .bottom(px(2.))
                .left(px(2.))
                .right(px(2.))
                .rounded(px(8.))
                .border_1()
                .border_color(rgba(accent)),
        );
    }
    // 浮层位于当前行次行位置。锚点采用行尾的本地原点，避免把行高叠加两次。
    if selected && show_identity && shortened {
        let detail = div()
            .w(px(width))
            .px(px(8.))
            .py(px(3.))
            .rounded(px(8.))
            .border_1()
            .border_color(rgba(accent))
            .bg(rgba(theme.card | 0xff))
            .font_family(FONT_REGULAR)
            .text_color(rgba(theme.text))
            .text_size(px(columns.secondary_size))
            .line_height(px(measured.secondary_line))
            .whitespace_normal()
            .child(measured.detail.clone());
        let (corner, offset) = if detail_above {
            (gpui::Anchor::BottomLeft, -height)
        } else {
            (
                gpui::Anchor::TopLeft,
                (height - measured.secondary_line - 8.).min(height * 0.56) - height,
            )
        };
        return div().relative().w_full().child(row).child(deferred(
            anchored()
                .position_mode(gpui::AnchoredPositionMode::Local)
                .anchor(corner)
                .position(point(px(0.), px(offset)))
                .snap_to_window()
                .child(detail),
        ));
    }
    row
}

fn selection_color(
    theme: Theme,
    dark: bool,
    high_contrast: bool,
    surface: RowSurface,
    selected: bool,
    highlighted: bool,
) -> u32 {
    let base = row_surface_color(theme, dark, high_contrast, surface);
    if !(selected || highlighted) || high_contrast {
        return base;
    }
    let tint = match (dark, highlighted) {
        (true, true) => 0.145,
        (true, false) => 0.12,
        (false, true) => 0.10,
        (false, false) => 0.075,
    };
    // 限制强调叠层，保留临期数字和次行文字的对比度。
    mix(
        theme.card,
        theme.accent,
        tint + 0.03 * surface.hover + 0.025 * surface.press,
    )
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
    metrics: Ring,
) -> AnyElement {
    let scale = row_scale(base_size);
    let diameter = metrics.diameter;
    let stroke = metrics.stroke;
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
    let font = metrics.font_size(&label);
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
                .font_weight(FontWeight::BOLD)
                .text_size(px(font))
                .line_height(px(font * 1.12))
                .text_color(rgba(colors.text))
                .child(label),
        );

    let mut ring = ring;
    if period > 0 {
        ring = ring
            .tooltip_show_delay(std::time::Duration::from_millis(TOOLTIP_DELAY_MS))
            .tooltip(move |_window, cx| {
                overlays::tooltip_view(
                    ring_tooltip_text(remaining, period, zh),
                    theme,
                    dark,
                    high_contrast,
                    base_size,
                    cx,
                )
            });
    }
    ring.into_any()
}

/// 构造带悬停底色动画的账户行；返回带独立悬停事件的整行元素。
pub fn enhanced_row(
    mut data: Row,
    theme: Theme,
    dark: bool,
    animate: bool,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
    id: usize,
) -> AnyElement {
    data.show_identity &= window.last_input_was_keyboard();
    let measured = data.identity.measure(&data, window, theme, dark);
    let animate = animate && !data.high_contrast;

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

    let vector_cache = state.read(cx).avatar.clone();
    let row = row_with_surface(data, &measured, theme, dark, surface, id, vector_cache);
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
        theme::palette(false, false)
    }

    fn dark_theme() -> Theme {
        theme::palette(true, false)
    }

    #[test]
    fn fade_endpoints_at_90ms_and_retarget_from_current() {
        let mut model = HighlightModel::new();
        assert!(model.hover(1_000, true, true));
        assert_close(model.hover.value(1_000), 0.);
        assert_close(model.hover.value(1_045), 0.5);
        assert_close(model.hover.value(1_090), 1.);
        assert!(model.snapshot(1_089, true).animating);
        assert!(!model.snapshot(1_090, true).animating);

        assert!(model.hover(2_000, false, true));
        assert_close(model.hover.value(2_000), 1.);
        assert_close(model.hover.value(2_045), 0.5);
        assert_close(model.hover.value(2_090), 0.);
        assert!(model.snapshot(2_089, true).animating);
        assert!(!model.snapshot(2_090, true).animating);

        assert!(model.hover(3_000, true, true));
        assert_close(model.hover.value(3_045), 0.5);
        assert!(model.hover(3_045, false, true));
        assert_close(model.hover.value(3_045), 0.5);
        assert_close(model.hover.value(3_090), 0.25);
        assert_close(model.hover.value(3_135), 0.);
    }

    #[test]
    fn press_endpoints_at_50ms() {
        let mut model = HighlightModel::new();
        assert!(model.hover(0, true, true));
        assert!(model.press(0, true, true));
        assert_close(model.press.value(0), 0.);
        assert_close(model.press.value(25), 0.5);
        assert_close(model.press.value(50), 1.);
        assert!(model.press.active(49));
        assert!(!model.press.active(50));

        assert!(model.press(100, false, true));
        assert_close(model.press.value(100), 1.);
        assert_close(model.press.value(125), 0.5);
        assert_close(model.press.value(150), 0.);
        assert!(model.press.active(149));
        assert!(!model.press.active(150));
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
        assert_eq!(GROUP_RADIUS, 12.);
        assert_eq!(
            corner_radii(
                RowEdges {
                    first: true,
                    last: false
                },
                GROUP_RADIUS
            ),
            (12., 12., 0., 0.)
        );
        assert_eq!(
            corner_radii(
                RowEdges {
                    first: false,
                    last: false
                },
                GROUP_RADIUS
            ),
            (0., 0., 0., 0.)
        );
        assert_eq!(
            corner_radii(
                RowEdges {
                    first: false,
                    last: true
                },
                GROUP_RADIUS
            ),
            (0., 0., 12., 12.)
        );
        assert_eq!(
            corner_radii(
                RowEdges {
                    first: true,
                    last: true
                },
                GROUP_RADIUS
            ),
            (12., 12., 12., 12.)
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
            assert!(contrast(theme::muted_color(false), light.card) >= 4.5);
            assert!(contrast(theme::muted_color(true), dark.card) >= 4.5);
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
        assert_eq!(copied_light, 0x15804bff);
        assert_eq!(copied_dark, 0x59dfa0ff);
        assert!(contrast(copied_light, light.card) >= 4.5);
        assert!(contrast(copied_dark, dark.card) >= 4.5);
        assert_eq!(copied_check_color(light, false, true), light.text);
        assert_eq!(copied_check_color(dark, true, true), dark.text);
    }

    #[test]
    fn selected_rows_remain_legible_on_solid_and_glass_when_pressed() {
        for dark in [false, true] {
            for glass in [false, true] {
                let theme = theme::palette(dark, glass);
                let composite = |bg, fg| mix(bg, fg, (fg & 255) as f32 / 255.);
                let desktop = if dark { 0xffffffff } else { 0x000000ff };
                let panel = composite(desktop, theme.panel);
                let hovered = RowSurface {
                    hover: 1.,
                    press: 0.,
                };
                let unselected = selection_color(theme, dark, false, hovered, false, false);
                let selected = selection_color(theme, dark, false, hovered, true, false);
                assert_ne!(selected, unselected);
                let highlight = selection_color(
                    theme,
                    dark,
                    false,
                    RowSurface {
                        hover: 1.,
                        press: 1.,
                    },
                    true,
                    true,
                );
                let background = composite(panel, highlight);
                for remaining in [11, 10, 6, 5, 4, 3, 1] {
                    let colors = timer_colors(remaining, 30, theme, dark, false);
                    assert!(contrast(background, colors.text) >= 4.5);
                }
                assert!(contrast(background, theme::muted_color(dark)) >= 4.5);
                assert!(contrast(background, theme.accent) >= 3.);
                assert!(contrast(background, theme::success_color(dark)) >= 3.);
            }
        }
    }

    #[test]
    fn hover_and_press_surfaces_preserve_alpha_and_borderless_groups() {
        let light = theme::palette(false, true);
        let dark = theme::palette(true, true);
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
