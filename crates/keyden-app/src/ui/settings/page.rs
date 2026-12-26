//! 保留三个标签的实体与草稿，仅将当前标签挂入视图。
use super::{data::DataView, general::GeneralView, sync::SyncView};
use crate::{
    services::sync::Config,
    ui::theme::{
        filled_accent, mix, on_accent_color, panel_muted_color, tooltip, track_color,
        warning_bg_color, warning_color, InteractionGuard, Theme, ICON_FONT_FAMILY,
        TEXT_FONT_FAMILY,
    },
};
use gpui::{
    canvas, div, prelude::*, px, rgba, App, Context, CursorStyle, Div, Entity, EventEmitter,
    FocusHandle, FontWeight, KeyDownEvent, ScrollHandle, Stateful, Window,
};
use keyden_core::{models::Vault, settings::Settings};
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};

/// 头部高度。
const HEADER_HEIGHT: f32 = 52.;
/// 头部左右内边距。
const HEADER_PADDING_X: f32 = 12.;
/// 图标按钮边长。
const ICON_BUTTON_SIZE: f32 = 32.;
/// 标签栏高度（含焦点描边与内边距）。
const TAB_BAR_HEIGHT: f32 = 36.;
/// 标签栏圆角。
const TAB_BAR_RADIUS: f32 = 10.;
/// 标签数量。
const TAB_COUNT: usize = 3;

/// 使用 GPUI 的绘制顺序作为 Tab 顺序，按键移动焦点后才滚动，避免干扰手动浏览。
#[derive(Default)]
pub(super) struct Controls {
    pub scroll: ScrollHandle,
    buttons: HashMap<&'static str, FocusHandle>,
    pending: Rc<RefCell<Option<FocusHandle>>>,
}

impl Controls {
    pub fn new(ids: &[&'static str], cx: &App) -> Self {
        Self {
            buttons: ids.iter().map(|&id| (id, cx.focus_handle())).collect(),
            ..Self::default()
        }
    }

    pub fn handle(&self, id: &'static str) -> &FocusHandle {
        &self.buttons[id]
    }

    pub fn button(&self, id: &'static str, enabled: bool, accent: u32) -> Stateful<Div> {
        let handle = self.handle(id).clone().tab_stop(enabled);
        div()
            .id(id)
            .relative()
            .track_focus(&handle)
            .border_1()
            .border_color(rgba(0))
            .when(enabled, |button| {
                button.focus(move |style| style.border_color(rgba(accent)))
            })
            .when(!enabled, |button| {
                button.on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
            })
            .child(self.marker(&handle))
    }

    /// 收起状态下也保留按钮和具体分区名，辅助图标不单独进入焦点顺序。
    pub fn disclosure(
        &self,
        id: &'static str,
        theme: Theme,
        scale: f32,
        symbol: &'static str,
        label: &'static str,
        expanded: bool,
        enabled: bool,
    ) -> Stateful<Div> {
        let high = theme.high_contrast();
        self.button(id, enabled, theme.accent)
            .occlude()
            .flex_none()
            .w_full()
            .flex()
            .min_h(px((44. * scale).max(36.)))
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(12.))
            .bg(rgba(theme.card))
            .when(high, |d| d.border_color(rgba(theme.text)))
            .when(enabled, |d| {
                d.cursor(CursorStyle::PointingHand)
                    .hover(move |s| s.bg(rgba(if high { theme.card } else { theme.input })))
            })
            .child(glyph(
                symbol,
                15. * scale,
                if high { theme.text } else { theme.accent },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(13. * scale))
                    .line_height(px(18. * scale))
                    .child(label),
            )
            .child(glyph(
                if expanded { "\u{e70e}" } else { "\u{e70d}" },
                12. * scale,
                theme.text,
            ))
    }

    /// 返回触发控件时也按新的布局校正可见范围。
    pub fn focus(&self, handle: &FocusHandle, window: &mut Window, cx: &mut App) {
        *self.pending.borrow_mut() = Some(handle.clone());
        window.focus(handle, cx);
    }

    pub fn marker(&self, handle: &FocusHandle) -> impl IntoElement + use<> {
        let handle = handle.clone();
        let pending = self.pending.clone();
        let scroll = self.scroll.clone();
        canvas(
            move |bounds, window, _| {
                if !handle.is_focused(window) || pending.borrow().as_ref() != Some(&handle) {
                    return;
                }
                pending.borrow_mut().take();
                let view = scroll.bounds();
                let delta = reveal_delta(
                    view.top().as_f32(),
                    view.bottom().as_f32(),
                    bounds.top().as_f32(),
                    bounds.bottom().as_f32(),
                );
                if delta != 0. {
                    let mut offset = scroll.offset();
                    window.on_next_frame(move |window, _| {
                        if handle.is_focused(window) && scroll.offset() == offset {
                            offset.y += px(delta);
                            scroll.set_offset(offset);
                            window.refresh();
                        }
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

fn reveal_delta(top: f32, bottom: f32, start: f32, end: f32) -> f32 {
    if start < top + 4. {
        top + 4. - start
    } else if end > bottom - 4. {
        bottom - 4. - end
    } else {
        0.
    }
}

pub(super) fn font_scale(value: f64) -> f32 {
    crate::ui::theme::font_px(value) as f32 / 13.
}

/// 图标仅作为可见文字的辅助，字号与点击区域分开设置。
pub(super) fn glyph(symbol: &'static str, size: f32, ink: u32) -> Div {
    div()
        .flex_none()
        .font_family(ICON_FONT_FAMILY)
        .font_weight(FontWeight::NORMAL)
        .text_size(px(size))
        .line_height(px((size * 1.25).ceil()))
        .text_color(rgba(ink))
        .child(symbol)
}

pub(super) fn icon_tile(
    theme: Theme,
    scale: f32,
    symbol: &'static str,
    ink: u32,
    side: f32,
) -> Div {
    let high = theme.high_contrast();
    let ink = if high { theme.text } else { ink };
    div()
        .flex_none()
        .size(px(side * scale))
        .rounded(px(side * scale * 0.28))
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(if high {
            theme.card
        } else {
            mix(theme.card | 0xff, ink, 0.11)
        }))
        .when(high, |d| d.border_1().border_color(rgba(ink)))
        .child(glyph(symbol, side * scale * 0.5, ink))
}

pub(super) fn section(theme: Theme, scale: f32, symbol: &'static str, title: &'static str) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(4.))
        .child(glyph(
            symbol,
            14. * scale,
            if theme.high_contrast() {
                theme.text
            } else {
                theme.accent
            },
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .font_weight(FontWeight::BOLD)
                .text_size(px(13. * scale))
                .line_height(px(20. * scale))
                .child(title),
        )
}

/// 两个明文风险提示共用语义色和排版，长文案按可用宽度换行。
pub(super) fn warning(theme: Theme, dark: bool, scale: f32, text: &'static str) -> Div {
    let high = theme.high_contrast();
    let ink = if high {
        theme.text
    } else {
        warning_color(dark)
    };
    div()
        .flex_none()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(12.))
        .py(px(10.))
        .rounded(px(10.))
        .when(high, |d| d.border_1().border_color(rgba(ink)))
        .bg(rgba(if high {
            theme.card
        } else {
            warning_bg_color(dark)
        }))
        .child(glyph("\u{e7ba}", 14. * scale, ink))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .text_size(px(12. * scale))
                .line_height(px(18. * scale))
                .text_color(rgba(ink))
                .child(text),
        )
}

/// 两个选项的确认框始终从取消开始；前后切换都会停留在弹层。
pub(super) fn cycle_confirmation(handles: &[FocusHandle; 2], window: &mut Window, cx: &mut App) {
    let index = usize::from(handles[0].is_focused(window));
    window.focus(&handles[index], cx);
}

pub enum PageEvent {
    Back,
    #[allow(dead_code)] // 保留以兼容父层匹配；设置页已移除独立最小化图标。
    Hide,
}
pub struct SettingsPage {
    pub general: Entity<GeneralView>,
    pub data: Entity<DataView>,
    pub sync: Entity<SyncView>,
    tab: usize,
    theme: Theme,
    dark: bool,
    zh: bool,
    scale: f32,
    tab_focus: [FocusHandle; TAB_COUNT],
    first_render: bool,
}
impl EventEmitter<PageEvent> for SettingsPage {}
impl SettingsPage {
    pub fn new(
        vault: Arc<Vault>,
        settings: Settings,
        config: Config,
        autostart: bool,
        compact: bool,
        theme: Theme,
        dark: bool,
        zh: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let scale = font_scale(settings.font_scale);
        let tab_focus = [cx.focus_handle(), cx.focus_handle(), cx.focus_handle()];
        let sync = cx.new(|cx| {
            SyncView::new(
                config,
                settings.auto_sync,
                settings.proxy.clone(),
                scale,
                theme,
                dark,
                zh,
                cx,
            )
        });
        let general =
            cx.new(|cx| GeneralView::new(settings, autostart, compact, theme, dark, zh, cx));
        let data = cx.new(|cx| DataView::new(vault, scale, theme, dark, zh, cx));
        Self {
            sync,
            general,
            data,
            tab: 0,
            theme,
            dark,
            zh,
            scale,
            tab_focus,
            first_render: true,
        }
    }
    pub fn busy(&self, cx: &gpui::App) -> bool {
        self.data.read(cx).busy() || self.sync.read(cx).busy() || self.sync.read(cx).modal_open()
    }

    pub fn set_font_scale(&mut self, size: f64, cx: &mut Context<Self>) {
        self.scale = font_scale(size);
        self.data.update(cx, |view, cx| {
            view.scale = self.scale;
            cx.notify();
        });
        self.sync
            .update(cx, |view, cx| view.set_scale(self.scale, cx));
        cx.notify();
    }

    pub fn vault_changed(&mut self, vault: Arc<Vault>, cx: &mut Context<Self>) {
        self.data
            .update(cx, |view, cx| view.vault_changed(vault, cx));
        self.sync.update(cx, |view, cx| view.vault_changed(cx));
        cx.notify();
    }

    /// 读取设置页交互保护条件：当前标签的保护、隐藏标签的模态与后台忙碌。
    pub fn interaction_guard(&self, window: &Window, cx: &gpui::App) -> InteractionGuard {
        let mut guard = match self.tab {
            0 => self.general.read(cx).interaction_guard(window),
            1 => self.sync.read(cx).interaction_guard(window, cx),
            _ => self.data.read(cx).interaction_guard(),
        };
        guard.busy |= self.busy(cx);
        guard.modal |= self.sync.read(cx).modal_open() || self.data.read(cx).modal_open();
        guard
    }

    /// 设置页是否处于任一交互保护状态。
    #[allow(dead_code)] // 供集成运行时读取，本树仅单测覆盖。
    pub fn interaction_protected(&self, window: &Window, cx: &gpui::App) -> bool {
        self.interaction_guard(window, cx).protected()
    }

    /// 单个分段组占一个 Tab 位置，组内按方向键切换；弹层优先处理 Tab 和 Esc。
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "tab" {
            cx.stop_propagation();
            if self.interaction_guard(window, cx).blocks_navigation() {
                return;
            }
            if event.keystroke.modifiers.shift {
                window.focus_prev(cx)
            } else {
                window.focus_next(cx)
            }
            let controls = match self.tab {
                0 => &self.general.read(cx).controls,
                1 => &self.sync.read(cx).controls,
                _ => &self.data.read(cx).controls,
            };
            *controls.pending.borrow_mut() = window.focused(cx);
            return;
        }
        if event.is_held || event.keystroke.key.as_str() != "escape" {
            return;
        }
        cx.stop_propagation();
        if self.interaction_guard(window, cx).blocks_navigation() {
            return;
        }
        self.general
            .update(cx, |view, cx| view.cancel_interactions(cx));
        cx.emit(PageEvent::Back);
    }
    pub fn appearance(&mut self, theme: Theme, dark: bool, zh: bool, cx: &mut Context<Self>) {
        self.theme = theme;
        self.dark = dark;
        self.zh = zh;
        self.sync
            .update(cx, |view, cx| view.appearance(theme, dark, zh, cx));
        self.data
            .update(cx, |view, cx| view.appearance(theme, dark, zh, cx));
        cx.notify();
    }
    pub fn show_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < TAB_COUNT && !self.busy(cx) {
            if self.tab == 0 && index != 0 {
                // 离开通用页时结束热键录制与滑块拖动，避免隐藏后残留临时状态。
                self.general
                    .update(cx, |view, cx| view.cancel_interactions(cx));
            }
            self.tab = index;
            cx.notify();
        }
    }

    /// 将键盘焦点交给指定标签，供方向键切换后继续操作。
    fn focus_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.tab_focus.get(index) {
            window.focus(handle, cx);
        }
    }

    fn header_icon(
        &self,
        id: &'static str,
        glyph: &'static str,
        hint: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let dark = self.dark;
        let hover = hover_color(dark);
        let base_size = 13. * self.scale;
        div()
            .id(id)
            .occlude()
            .flex_none()
            .size(px(ICON_BUTTON_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .font_family(ICON_FONT_FAMILY)
            .text_size(px(14. * self.scale))
            .text_color(rgba(theme.text))
            .border_1()
            .border_color(rgba(0))
            .when(enabled, |d| {
                d.tab_index(0)
                    .focus(move |s| s.border_color(rgba(theme.accent)))
            })
            .when(!enabled, |d| d.opacity(0.45))
            .cursor(if enabled {
                CursorStyle::PointingHand
            } else {
                CursorStyle::Arrow
            })
            .when(enabled, |d| d.hover(move |s| s.bg(rgba(hover))))
            .tooltip(move |_window, cx| tooltip::scaled_view(hint, theme, dark, base_size, cx))
            .tooltip_show_delay(tooltip::delay())
            .on_click(cx.listener(move |this, _, window, cx| {
                if enabled {
                    on_click(this, window, cx);
                }
            }))
            .child(glyph)
    }
}
impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let dark = self.dark;
        if self.first_render {
            self.first_render = false;
            let handle = self.tab_focus[self.tab].clone();
            cx.defer_in(window, move |_this, window, cx| {
                window.focus(&handle, cx);
            });
        }
        let labels = if self.zh {
            ["通用", "同步", "数据"]
        } else {
            ["General", "Sync", "Data"]
        };
        let back_label = if self.zh { "返回" } else { "Back" };
        let busy = self.busy(cx);
        let modal = self.data.read(cx).modal_open() || self.sync.read(cx).modal_open();
        // 顶部仅保留返回；右侧占位不可交互，只用于保持标题居中。
        let header = div()
            .flex()
            .flex_none()
            .h(px((HEADER_HEIGHT * self.scale).max(44.)))
            .px(px(HEADER_PADDING_X))
            .items_center()
            .child(self.header_icon(
                "settings-back",
                "\u{e72b}",
                back_label,
                !busy,
                cx,
                |this, _, cx| {
                    if !this.busy(cx) {
                        // 返回列表会销毁设置页，先同步提交通用页挂起的字号与录制状态。
                        this.general
                            .update(cx, |view, cx| view.cancel_interactions(cx));
                        cx.emit(PageEvent::Back);
                    }
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_center()
                    .truncate()
                    .text_size(px(14. * self.scale))
                    .font_weight(FontWeight::BOLD)
                    .child(if self.zh { "设置" } else { "Settings" }),
            )
            .child(div().flex_none().size(px(ICON_BUTTON_SIZE)));
        let high = theme.high_contrast();
        let track = if high { theme.panel } else { track_color(dark) };
        let inactive = if high {
            theme.text
        } else {
            panel_muted_color(dark)
        };
        let selected_bg = filled_accent(theme, dark);
        let hover = hover_color(dark);
        let mut bar = div()
            .flex()
            .flex_none()
            .h(px((TAB_BAR_HEIGHT * self.scale).max(TAB_BAR_HEIGHT)))
            .mx(px(12.))
            .rounded(px(TAB_BAR_RADIUS))
            .border_1()
            .border_color(rgba(if high { theme.text } else { 0 }))
            .p(px(2.))
            .bg(rgba(track));
        for (index, label) in labels.into_iter().enumerate() {
            let selected = index == self.tab;
            let ink = if !selected {
                inactive
            } else if high {
                theme.card
            } else {
                on_accent_color()
            };
            let symbol = ["\u{e713}", "\u{e895}", "\u{e74e}"][index];
            let option = div()
                .id(("settings-tab", index))
                // 弹层打开时标签不注册鼠标焦点，避免 Esc 离开模态。
                .when(!modal, |d| {
                    d.track_focus(&self.tab_focus[index].clone().tab_stop(selected && !busy))
                })
                .border_1()
                .border_color(rgba(0))
                .focus(move |style| {
                    style.border_color(rgba(if selected {
                        if high {
                            theme.card
                        } else {
                            on_accent_color()
                        }
                    } else {
                        theme.accent
                    }))
                })
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .gap(px(6.))
                .text_size(px(12. * self.scale))
                .text_color(rgba(ink))
                .cursor(if busy && !selected {
                    CursorStyle::Arrow
                } else {
                    CursorStyle::PointingHand
                })
                .when(selected, |d| {
                    d.bg(rgba(selected_bg)).font_weight(FontWeight::BOLD)
                })
                .when(!selected, |d| {
                    d.when(!busy, |d| d.hover(move |s| s.bg(rgba(hover))))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !this.busy(cx) {
                        this.show_tab(index, cx);
                        this.focus_tab(index, window, cx);
                    }
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if event.is_held {
                        return;
                    }
                    let key = event.keystroke.key.as_str();
                    if let Some(next) = tab_next(index, key) {
                        cx.stop_propagation();
                        if !this.busy(cx) {
                            this.show_tab(next, cx);
                            this.focus_tab(next, window, cx);
                        }
                    }
                }))
                .child(glyph(symbol, 14. * self.scale, ink))
                .child(label);
            bar = bar.child(option);
        }
        let body = div().relative().flex_1().min_h_0().overflow_hidden();
        let body = match self.tab {
            1 => body.child(self.sync.clone()),
            2 => body.child(self.data.clone()),
            _ => body.child(self.general.clone()),
        };
        div()
            .size_full()
            .rounded(px(12.))
            .overflow_hidden()
            .flex()
            .flex_col()
            .font_family(TEXT_FONT_FAMILY)
            .tab_group()
            .text_size(px(13. * self.scale))
            .line_height(px(18. * self.scale))
            .text_color(rgba(theme.text))
            .bg(rgba(theme.panel))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(header)
            .child(bar)
            .child(body)
    }
}

/// 标签方向键目标：左右循环，Home/End 直达两端，其余按键不改标签。
fn tab_next(current: usize, key: &str) -> Option<usize> {
    if current >= TAB_COUNT {
        return None;
    }
    match key {
        "left" | "up" => Some((current + TAB_COUNT - 1) % TAB_COUNT),
        "right" | "down" => Some((current + 1) % TAB_COUNT),
        "home" => Some(0),
        "end" => Some(TAB_COUNT - 1),
        _ => None,
    }
}

fn hover_color(dark: bool) -> u32 {
    if dark {
        0xffffff12
    } else {
        0x0000000d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_scroll_keeps_the_focused_control_inside_the_viewport() {
        assert_eq!(reveal_delta(80., 200., 78., 120.), 6.);
        assert_eq!(reveal_delta(80., 200., 180., 205.), -9.);
        assert_eq!(reveal_delta(80., 200., 94., 142.), 0.);
        assert_eq!((font_scale(0.85) * 13.).round(), 11.);
        assert_eq!((font_scale(1.30) * 13.).round(), 17.);
    }

    #[test]
    fn tab_arrow_keys_wrap_and_home_end_jump() {
        assert_eq!(tab_next(0, "left"), Some(2));
        assert_eq!(tab_next(2, "right"), Some(0));
        assert_eq!(tab_next(1, "up"), Some(0));
        assert_eq!(tab_next(1, "down"), Some(2));
        assert_eq!(tab_next(2, "home"), Some(0));
        assert_eq!(tab_next(0, "end"), Some(2));
        assert_eq!(tab_next(0, "enter"), None);
        assert_eq!(tab_next(0, "a"), None);
        assert_eq!(tab_next(3, "left"), None);
        for index in 0..TAB_COUNT {
            let next = tab_next(index, "right").expect("应可右移");
            assert_ne!(next, index);
            assert!(next < TAB_COUNT);
        }
    }
}
