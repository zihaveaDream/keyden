//! 保留三个标签的实体与草稿，仅将当前标签挂入视图。
use super::{data::DataView, general::GeneralView, sync::SyncView};
use crate::{
    services::sync::Config,
    ui::theme::{
        filled_accent, on_accent_color, panel_muted_color, tooltip, track_color, InteractionGuard,
        Theme, ICON_FONT_FAMILY, TEXT_FONT_FAMILY,
    },
};
use gpui::{
    div, prelude::*, px, rgba, Context, CursorStyle, Div, Entity, EventEmitter, FocusHandle,
    FontWeight, KeyDownEvent, Stateful, Window,
};
use keyden_core::{models::Vault, settings::Settings};
use std::sync::Arc;

/// 头部高度。
const HEADER_HEIGHT: f32 = 52.;
/// 头部左右内边距。
const HEADER_PADDING_X: f32 = 12.;
/// 图标按钮边长。
const ICON_BUTTON_SIZE: f32 = 28.;
/// 标签栏高度（含焦点描边与内边距）。
const TAB_BAR_HEIGHT: f32 = 36.;
/// 标签栏圆角。
const TAB_BAR_RADIUS: f32 = 10.;
/// 标签数量。
const TAB_COUNT: usize = 3;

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
        theme: Theme,
        dark: bool,
        zh: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let tab_focus = [cx.focus_handle(), cx.focus_handle(), cx.focus_handle()];
        let sync = cx.new(|cx| {
            SyncView::new(
                config,
                settings.auto_sync,
                settings.proxy.clone(),
                theme,
                dark,
                zh,
                cx,
            )
        });
        let general = cx.new(|cx| GeneralView::new(settings, autostart, theme, dark, zh, cx));
        let data = cx.new(|cx| DataView::new(vault, theme, dark, zh, cx));
        general.update(cx, |view, _| view.set_return_focus(tab_focus[0].clone()));
        sync.update(cx, |view, _| view.set_return_focus(tab_focus[1].clone()));
        data.update(cx, |view, _| view.set_return_focus(tab_focus[2].clone()));
        Self {
            sync,
            general,
            data,
            tab: 0,
            theme,
            dark,
            zh,
            tab_focus,
            first_render: true,
        }
    }
    pub fn busy(&self, cx: &gpui::App) -> bool {
        self.data.read(cx).busy() || self.sync.read(cx).busy()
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

    /// Esc：忙碌、模态、录制、拖动或输入法组合中拦截；其余按返回取消临时交互。
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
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

    /// 标签聚焦时按 Tab 进入当前页内容；不影响页内输入与热键录制。
    fn focus_page_content(&mut self, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        match self.tab {
            0 => {
                let general = self.general.clone();
                general.update(cx, |view, cx| view.focus_content(backward, window, cx));
            }
            1 => {
                let sync = self.sync.clone();
                sync.update(cx, |view, cx| view.focus_content(backward, window, cx));
            }
            _ => {
                let data = self.data.clone();
                data.update(cx, |view, cx| view.focus_content(window, cx));
            }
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
            .text_size(px(14.))
            .text_color(rgba(theme.text))
            .when(!enabled, |d| d.opacity(0.45))
            .cursor(if enabled {
                CursorStyle::PointingHand
            } else {
                CursorStyle::Arrow
            })
            .when(enabled, |d| d.hover(move |s| s.bg(rgba(hover))))
            .tooltip(move |_window, cx| tooltip::new_view(hint, theme, dark, cx))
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
        let busy = self.data.read(cx).busy() || self.sync.read(cx).busy();
        // 顶部仅保留返回；右侧占位不可交互，只用于保持标题居中。
        let header = div()
            .flex()
            .flex_none()
            .h(px(HEADER_HEIGHT))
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
                    .text_size(px(14.))
                    .font_weight(FontWeight::BOLD)
                    .child(if self.zh { "设置" } else { "Settings" }),
            )
            .child(div().flex_none().size(px(ICON_BUTTON_SIZE)));
        let any_focused = self
            .tab_focus
            .iter()
            .any(|handle| handle.is_focused(window));
        let track = track_color(dark);
        let inactive = panel_muted_color(dark);
        let selected_bg = filled_accent(theme, dark);
        let hover = hover_color(dark);
        let mut bar = div()
            .flex()
            .flex_none()
            .h(px(TAB_BAR_HEIGHT))
            .mx(px(12.))
            .rounded(px(TAB_BAR_RADIUS))
            .border_1()
            .border_color(rgba(if any_focused {
                theme.accent
            } else {
                0x0000_0000
            }))
            .p(px(2.))
            .bg(rgba(track));
        for (index, label) in labels.into_iter().enumerate() {
            let selected = index == self.tab;
            let option = div()
                .id(("settings-tab", index))
                .track_focus(&self.tab_focus[index])
                .tab_index(index as isize)
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .text_size(px(12.))
                .cursor(if busy && !selected {
                    CursorStyle::Arrow
                } else {
                    CursorStyle::PointingHand
                })
                .when(selected, |d| {
                    d.bg(rgba(selected_bg))
                        .text_color(rgba(on_accent_color()))
                        .font_weight(FontWeight::BOLD)
                })
                .when(!selected, |d| {
                    d.text_color(rgba(inactive))
                        .when(!busy, |d| d.hover(move |s| s.bg(rgba(hover))))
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
                    if key == "tab" {
                        cx.stop_propagation();
                        if !this.busy(cx) {
                            this.focus_page_content(event.keystroke.modifiers.shift, window, cx);
                        }
                    } else if let Some(next) = tab_next(index, key) {
                        cx.stop_propagation();
                        if !this.busy(cx) {
                            this.show_tab(next, cx);
                            this.focus_tab(next, window, cx);
                        }
                    } else if key == "enter" || key == "space" {
                        cx.stop_propagation();
                        if !this.busy(cx) {
                            this.show_tab(index, cx);
                            this.focus_tab(index, window, cx);
                        }
                    }
                }))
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
            .text_size(px(13.))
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
