//! 主面板固定底栏：添加、窗口图钉、分组菜单、设置，以及中央空白拖动区。
//! 常态只保留四个图标与空白拖动区；临时消息/同步状态在中间区域短暂显示。

use std::time::Duration;

use gpui::{
    canvas, div, point, px, rgba, AnyElement, Bounds, ClickEvent, Context, CursorStyle, Div,
    FontWeight, LineCap, LineJoin, Path, PathBuilder, PathStyle, Pixels, Stateful, StrokeOptions,
    Window,
};

use super::super::theme::with_alpha;
use super::*;

/// 底栏高度。
pub(super) const FOOTER_HEIGHT: f32 = 46.;
/// 底栏左右内边距。
const FOOTER_PADDING_X: f32 = 12.;
/// 图标按钮点击区边长。
const FOOTER_BUTTON_SIZE: f32 = 32.;
/// 图标绘制边长。
const FOOTER_ICON_SIZE: f32 = 20.;
/// 左右按钮组内间距。
const FOOTER_BUTTON_GAP: f32 = 2.;
/// 图标工具提示延迟（毫秒）。
const FOOTER_TOOLTIP_DELAY_MS: u64 = 500;
/// 四个图标共用 20×20 画布，描边中心线覆盖 16×16，外沿为 17.5×17.5。
const CENTER: f32 = FOOTER_ICON_SIZE / 2.;
const RADIUS: f32 = 8.;
const STROKE: f32 = 1.5;
const MIN: f32 = CENTER - RADIUS;
const MAX: f32 = CENTER + RADIUS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FooterIcon {
    Add,
    Pin { filled: bool },
    Group,
    Settings,
}

/// 直立图钉的顶边、钉座和针尖分别对齐画布上、左、右、下四边的内缩线。
const PIN_BASE_Y: f32 = 12.5;
const PIN_BODY: [(f32, f32); 12] = [
    (5., MIN),
    (15., MIN),
    (15., 4.5),
    (13., 4.5),
    (13.5, 8.5),
    (MAX, 11.5),
    (MAX, PIN_BASE_Y),
    (MIN, PIN_BASE_Y),
    (MIN, 11.5),
    (6.5, 8.5),
    (7., 4.5),
    (5., 4.5),
];
const PIN_TIP: (f32, f32) = (CENTER, MAX);

fn stroke_builder(width: f32) -> PathBuilder {
    PathBuilder::stroke(px(width)).with_style(PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }))
}

fn finish_path(builder: PathBuilder) -> Option<Path> {
    match builder.build() {
        Ok(path) => Some(path),
        Err(_) => {
            eprintln!("keyden: 底栏图标路径构建失败");
            None
        }
    }
}

/// 底栏统一以矢量路径绘制，避免字体字形的边距和基线影响对齐。
fn paint_footer_icon(kind: FooterIcon, color: u32, bounds: Bounds<Pixels>, window: &mut Window) {
    let scale = bounds.size.width.as_f32() / FOOTER_ICON_SIZE;
    if scale <= 0. {
        return;
    }
    let pt = |x: f32, y: f32| bounds.origin + point(px(x * scale), px(y * scale));
    let mut paint = |builder| {
        if let Some(path) = finish_path(builder) {
            window.paint_path(path, rgba(color));
        }
    };
    let circle = |path: &mut PathBuilder, x: f32, y: f32, r: f32| {
        let radii = point(px(r * scale), px(r * scale));
        path.move_to(pt(x, y - r));
        path.arc_to(radii, px(0.), false, true, pt(x, y + r));
        path.arc_to(radii, px(0.), false, true, pt(x, y - r));
        path.close();
    };
    let mut outline = stroke_builder(STROKE * scale);
    match kind {
        FooterIcon::Add => {
            circle(&mut outline, CENTER, CENTER, RADIUS);
            outline.move_to(pt(CENTER, 6.));
            outline.line_to(pt(CENTER, 14.));
            outline.move_to(pt(6., CENTER));
            outline.line_to(pt(14., CENTER));
        }
        FooterIcon::Pin { filled } => {
            let trace = |path: &mut PathBuilder| {
                let (x, y) = PIN_BODY[0];
                path.move_to(pt(x, y));
                for &(x, y) in &PIN_BODY[1..] {
                    path.line_to(pt(x, y));
                }
                path.close();
            };
            // 置顶只填充钉身，保留同一条外轮廓，切换时尺寸不变。
            if filled {
                let mut body = PathBuilder::fill();
                trace(&mut body);
                paint(body);
            }
            trace(&mut outline);
            outline.move_to(pt(CENTER, PIN_BASE_Y));
            outline.line_to(pt(PIN_TIP.0, PIN_TIP.1));
        }
        FooterIcon::Group => {
            let mut dots = PathBuilder::fill();
            let dot_radius = STROKE;
            let offset = dot_radius - STROKE / 2.;
            for y in [MIN + offset, CENTER, MAX - offset] {
                circle(&mut dots, MIN + offset, y, dot_radius);
                outline.move_to(pt(7., y));
                outline.line_to(pt(MAX, y));
            }
            paint(dots);
        }
        FooterIcon::Settings => {
            // 以四个正向齿尖对齐其他图标，八齿间留出清晰的凹口。
            let gear_point = |angle: f32, radius: f32| {
                let (sin, cos) = angle.to_radians().sin_cos();
                pt(CENTER + radius * cos, CENTER + radius * sin)
            };
            for tooth in 0..8 {
                let angle = tooth as f32 * 45.;
                let start = gear_point(angle - 8., RADIUS);
                if tooth == 0 {
                    outline.move_to(start);
                } else {
                    outline.line_to(start);
                }
                outline.line_to(gear_point(angle + 8., RADIUS));
                outline.line_to(gear_point(angle + 13., 6.25));
                outline.line_to(gear_point(angle + 32., 6.25));
            }
            outline.close();
            circle(&mut outline, CENTER, CENTER, 2.75);
        }
    }
    paint(outline);
}

fn footer_icon_child(icon: FooterIcon, color: u32) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_footer_icon(icon, color, bounds, window),
    )
    .size(px(FOOTER_ICON_SIZE))
    .into_any()
}

/// 底栏按钮配色集合。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FooterButtonColors {
    bg: u32,
    hover: u32,
    active: u32,
    border: Option<u32>,
}

/// 计算底栏按钮配色：图钉置顶态使用实心图标与淡强调底，其余状态保持中性。
fn footer_button_colors(
    pinned_active: bool,
    kind_is_pin: bool,
    theme: theme::Theme,
    dark: bool,
    high_contrast: bool,
    hover_color: u32,
    active_color: u32,
) -> FooterButtonColors {
    if pinned_active && kind_is_pin {
        if high_contrast {
            FooterButtonColors {
                bg: with_alpha(theme.text, 0x2e),
                hover: with_alpha(theme.text, 0x40),
                active: with_alpha(theme.text, 0x52),
                border: Some(theme.text),
            }
        } else {
            FooterButtonColors {
                bg: with_alpha(theme.accent, if dark { 0x2e } else { 0x1f }),
                hover: with_alpha(theme.accent, if dark { 0x3a } else { 0x2b }),
                active: with_alpha(theme.accent, if dark { 0x48 } else { 0x38 }),
                border: None,
            }
        }
    } else {
        FooterButtonColors {
            bg: 0x00000000,
            hover: hover_color,
            active: active_color,
            border: None,
        }
    }
}

/// 底栏工具提示仅在无菜单/弹层且未处于点击撤销窗口时允许挂载；
/// 返回 false 时 GPUI 会清掉已显示与待出现的提示，重新允许后按悬停正常显示。
fn footer_tooltips_allowed(overlay_open: bool, menu_open: bool, suppressed: bool) -> bool {
    !overlay_open && !menu_open && !suppressed
}

impl Panel {
    /// 底栏图标按钮：32×32 点击区、线性图标、约 500ms 延迟本地化提示。
    fn footer_button(
        &self,
        index: usize,
        tooltip_text: &'static str,
        icon: AnyElement,
        colors: FooterButtonColors,
        allow_tooltip: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let hover_bg = rgba(colors.hover);
        let active_bg = rgba(colors.active);
        let mut button = div()
            .id([
                "footer-add-button",
                "footer-pin-button",
                "footer-group-button",
                "footer-settings-button",
            ][index])
            .track_focus(&self.footer_focus[index])
            .tab_index(0)
            .focus_visible(|s| s.border_2().border_color(rgba(self.theme.accent)))
            .occlude()
            .flex_none()
            .size(px(FOOTER_BUTTON_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(rgba(colors.bg))
            .cursor(CursorStyle::PointingHand)
            .hover(move |style| style.bg(hover_bg))
            .active(move |style| style.bg(active_bg));
        if allow_tooltip {
            let theme = self.theme;
            let dark = self.dark;
            let high_contrast = self.high_contrast;
            let hint = tooltip_text.to_owned();
            let base_size = self.font_size() as f32;
            button = button
                .tooltip_show_delay(Duration::from_millis(FOOTER_TOOLTIP_DELAY_MS))
                .tooltip(move |_window, cx| {
                    overlays::tooltip_view(hint.clone(), theme, dark, high_contrast, base_size, cx)
                });
        }
        button = button
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                on_click(this, event, window, cx);
            }))
            .child(icon);
        if let Some(border) = colors.border {
            button = button.border_1().border_color(rgba(border));
        }
        button
    }

    /// 固定底部：左侧添加/图钉，右侧分组/设置，中间空白区可拖动；
    /// 临时消息与同步状态仅在存在时显示，常态保持空白。
    pub(super) fn render_footer(&self, cx: &mut Context<Self>) -> Div {
        let cloud = self.cloud.read(cx);
        let (busy, message) = (cloud.busy(), cloud.message());
        let source = footer_status_source(self.toast.is_some(), busy, message);
        let (status_text, status_color, is_toast) = match source {
            FooterStatusSource::Toast => match self.toast.as_ref() {
                Some(toast) => (toast.text, self.toast_color(toast.kind), true),
                None => ("", self.muted_color(), false),
            },
            FooterStatusSource::Sync => {
                let text = if busy {
                    if self.zh {
                        "正在同步"
                    } else {
                        "Syncing"
                    }
                } else {
                    preferences::sync_message(message, self.zh)
                };
                (text, self.muted_color(), false)
            }
            FooterStatusSource::Idle if self.nav.hint.is_some() && self.nav.row().is_some() => (
                self.localize("↑↓ 选择　Enter 复制"),
                self.muted_color(),
                false,
            ),
            FooterStatusSource::Idle => ("", self.muted_color(), false),
        };
        let response = self.copy.current().map(|v| v.response);
        let (status_text, status_color, is_toast) = match response {
            Some(Response::Expiring) if self.toast.is_none() => (
                self.localize("已复制，即将刷新"),
                self.toast_color(ToastKind::Warning),
                true,
            ),
            Some(Response::Refreshed) if self.toast.is_none() => (
                self.localize("验证码已刷新，请重新复制"),
                self.toast_color(ToastKind::Warning),
                true,
            ),
            _ => (status_text, status_color, is_toast),
        };

        let separator = self.separator_color();
        let hover_color = self.hover_color();
        let active_color = self.active_color();
        let accent = self.theme.accent;
        let text_color = self.theme.text;
        let muted = self.muted_color();
        let dark = self.dark;
        let high_contrast = self.high_contrast;
        let allow_tooltips = footer_tooltips_allowed(
            self.overlay_open(),
            self.menu_open,
            self.footer_tooltip_hidden,
        );

        let drag_inset_x = FOOTER_PADDING_X + FOOTER_BUTTON_SIZE * 2. + FOOTER_BUTTON_GAP + 3.;
        let size = (self.font_size() as f32 - 2.).max(10.);
        let mut drag_region = div()
            .id("footer-drag-region")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .left(px(drag_inset_x))
            .right(px(drag_inset_x));
        if !self.overlay_open() && !self.copy.waiting() {
            drag_region = drag_region.window_control_area(gpui::WindowControlArea::Drag);
        }
        if let Some(wait) = self.copy.current().filter(|_| self.copy.waiting()) {
            let ready = wait.response == Response::Ready;
            let generation = wait.generation;
            let remaining = wait.moment.period - self.now % wait.moment.period;
            let label = if ready {
                self.localize("新码已就绪，确认复制").to_owned()
            } else if self.zh {
                format!("等待 {remaining} 秒 · 取消")
            } else {
                format!("{remaining}s · Cancel")
            };
            drag_region = drag_region.child(
                div()
                    .id(ElementId::NamedInteger(
                        if ready {
                            "wait-confirm".into()
                        } else {
                            "wait-cancel".into()
                        },
                        generation,
                    ))
                    .track_focus(&self.wait_focus)
                    .tab_index(0)
                    .focus_visible(|s| s.border_2().border_color(rgba(self.theme.accent)))
                    .cursor_pointer()
                    .text_color(rgba(self.theme.accent))
                    .text_size(px(size))
                    .line_height(px(size + 3.))
                    .text_center()
                    .min_h(px(32.))
                    .flex()
                    .items_center()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let Some(current) =
                            this.copy.current().filter(|v| v.generation == generation)
                        else {
                            return;
                        };
                        if ready && current.response == Response::Ready {
                            let id = current.id.clone();
                            let revision = current.revision;
                            this.copy_account_by_id(&id, revision, cx);
                        } else {
                            this.cancel_wait();
                        }
                        this.focus_search(window, cx);
                    }))
                    .child(label),
            );
        } else if !status_text.is_empty() {
            drag_region = drag_region.child(
                div()
                    .min_w_0()
                    .text_center()
                    .whitespace_normal()
                    .line_clamp(2)
                    .font_family(FONT_FAMILY)
                    .text_size(px(size))
                    .line_height(px(size + 3.))
                    .font_weight(if is_toast {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgba(status_color))
                    .child(status_text),
            );
        }

        let add_icon = footer_icon_child(FooterIcon::Add, accent);
        let add_colors = footer_button_colors(
            false,
            false,
            self.theme,
            dark,
            high_contrast,
            hover_color,
            active_color,
        );
        let tooltip_add = self.localize("添加账户");
        let add_button = self.footer_button(
            0,
            tooltip_add,
            add_icon,
            add_colors,
            allow_tooltips,
            cx,
            |this, _event, _window, cx| {
                this.dismiss_footer_tooltips(cx);
                let _ = this.tx.try_send(Action::Add);
            },
        );

        let pin_icon_color = if self.window_pinned {
            if high_contrast {
                self.theme.text
            } else {
                accent
            }
        } else {
            muted
        };
        let pin_icon = footer_icon_child(
            FooterIcon::Pin {
                filled: self.window_pinned,
            },
            pin_icon_color,
        );
        let pin_colors = footer_button_colors(
            self.window_pinned,
            true,
            self.theme,
            dark,
            high_contrast,
            hover_color,
            active_color,
        );
        let tooltip_pin = if self.window_pinned {
            self.localize("取消窗口置顶")
        } else {
            self.localize("窗口置顶")
        };
        let pin_button = self.footer_button(
            1,
            tooltip_pin,
            pin_icon,
            pin_colors,
            allow_tooltips,
            cx,
            |this, event, window, cx| {
                this.dismiss_footer_tooltips(cx);
                if !matches!(event, ClickEvent::Keyboard(_)) {
                    this.focus_search(window, cx);
                }
                // 只发出请求；实际层级由运行时设置后通过 set_window_pinned 回填。
                cx.emit(ToggleWindowPin);
            },
        );

        let group_icon = footer_icon_child(FooterIcon::Group, text_color);
        let mut group_colors = footer_button_colors(
            false,
            false,
            self.theme,
            dark,
            high_contrast,
            hover_color,
            active_color,
        );
        if self.group_menu_anchor.is_some() {
            group_colors.bg = active_color;
        }
        let tooltip_group = self.localize("分组管理");
        let group_button = self.footer_button(
            2,
            tooltip_group,
            group_icon,
            group_colors,
            allow_tooltips,
            cx,
            |this, event: &ClickEvent, window, cx| {
                this.dismiss_footer_tooltips(cx);
                this.toggle_group_menu(event.position(), window, cx);
            },
        );

        let settings_icon = footer_icon_child(FooterIcon::Settings, text_color);
        let settings_colors = footer_button_colors(
            false,
            false,
            self.theme,
            dark,
            high_contrast,
            hover_color,
            active_color,
        );
        let tooltip_settings = self.localize("设置");
        let settings_button = self.footer_button(
            3,
            tooltip_settings,
            settings_icon,
            settings_colors,
            allow_tooltips,
            cx,
            |this, _event, _window, cx| {
                this.dismiss_footer_tooltips(cx);
                let _ = this.tx.try_send(Action::Settings);
            },
        );

        div()
            .relative()
            .flex_none()
            .h(px(FOOTER_HEIGHT))
            .w_full()
            .border_t_1()
            .border_color(rgba(separator))
            .child(drag_region)
            .child(
                div()
                    .relative()
                    .h_full()
                    .w_full()
                    .px(px(FOOTER_PADDING_X))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(FOOTER_BUTTON_GAP))
                            .child(add_button)
                            .child(pin_button),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(FOOTER_BUTTON_GAP))
                            .child(group_button)
                            .child(settings_button),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upright_pin_has_symmetric_shoulders_and_a_centered_needle() {
        let (cx, tip_y) = PIN_TIP;
        assert_eq!(cx, FOOTER_ICON_SIZE / 2.);
        for &(x, y) in &PIN_BODY {
            assert!(PIN_BODY.contains(&(2. * cx - x, y)));
            assert!(x > 0. && x < FOOTER_ICON_SIZE && y > 0. && y < tip_y);
        }
        assert!(PIN_BODY[5].0 > PIN_BODY[1].0 && PIN_BODY[1].0 > PIN_BODY[3].0);
        assert!(tip_y - PIN_BASE_Y >= 5. && tip_y < FOOTER_ICON_SIZE);
    }

    #[test]
    fn footer_button_colors_distinguish_pin_active_and_high_contrast() {
        let light = theme::palette(false, false);
        let dark = theme::palette(true, false);
        let idle_light =
            footer_button_colors(false, true, light, false, false, 0x0000000d, 0x0000001a);
        let active_light =
            footer_button_colors(true, true, light, false, false, 0x0000000d, 0x0000001a);
        assert_eq!(idle_light.bg & 0xff, 0);
        assert_ne!(active_light.bg & 0xff, 0);
        assert_ne!(active_light.hover & 0xff, 0);
        assert!(active_light.border.is_none());

        let idle_dark =
            footer_button_colors(false, true, dark, true, false, 0xffffff0d, 0xffffff26);
        let active_dark =
            footer_button_colors(true, true, dark, true, false, 0xffffff0d, 0xffffff26);
        assert_eq!(idle_dark.bg & 0xff, 0);
        assert_ne!(active_dark.bg & 0xff, 0);

        let hc = footer_button_colors(true, true, light, false, true, 0x0000000d, 0x0000001a);
        assert_eq!(hc.border, Some(light.text));
        assert_ne!(hc.bg & 0xff, 0);
        // 非图钉按钮即使传入 pinned 也不染色。
        let add = footer_button_colors(true, false, light, false, false, 0x0000000d, 0x0000001a);
        assert_eq!(add.bg & 0xff, 0);
    }

    #[test]
    fn footer_tooltips_suppress_for_overlay_menu_and_click_dismiss() {
        assert!(footer_tooltips_allowed(false, false, false));
        assert!(!footer_tooltips_allowed(true, false, false));
        assert!(!footer_tooltips_allowed(false, true, false));
        assert!(!footer_tooltips_allowed(false, false, true));
        assert!(!footer_tooltips_allowed(true, true, true));
    }

    #[test]
    fn footer_constants_match_design_contract() {
        assert_eq!(FOOTER_HEIGHT, 46.);
        assert_eq!(FOOTER_BUTTON_SIZE, 32.);
        assert_eq!(FOOTER_ICON_SIZE, 20.);
        assert_eq!(MAX - MIN + STROKE, 17.5);
        assert_eq!(PIN_BODY[0].1, MIN);
        assert_eq!(PIN_BODY[5].0, MAX);
        assert_eq!(PIN_TIP.1, MAX);
        assert_eq!(FOOTER_TOOLTIP_DELAY_MS, 500);
    }
}
