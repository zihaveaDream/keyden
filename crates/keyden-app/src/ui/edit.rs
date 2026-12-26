//! 新建/编辑弹层、草稿同步、实时预览与保存事件。
//! 不访问保管库，不接路由；草稿写入与失败回交给父层处理。

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::prelude::*;
use gpui::{
    div, px, relative, rgba, App, Context, CursorStyle, Div, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, KeyDownEvent, Render, ScrollHandle, Stateful, Subscription, Task,
    Window,
};
use keyden_core::models::{TOTPAlgorithm, Token};

use super::controls::input::Input;
use super::theme::{
    button_border_color, button_hover_bg, danger_color, disabled_bg_color, disabled_border_color,
    filled_accent, mix, muted_color, InteractionGuard, Theme, ICON_FONT_FAMILY, TEXT_FONT_FAMILY,
};
use super::token_row::avatar;
use crate::services::codes::grouped;
use crate::services::draft::{Draft, DraftError};

/// 面板字体族：统一引用主题的微软雅黑常量。
const FONT_FAMILY: &str = TEXT_FONT_FAMILY;
/// 图标字体族（仅循环箭头字形）。
const ICON_FONT: &str = ICON_FONT_FAMILY;
/// 表单输入框数量：服务商、账户、标签、密钥、周期。
const INPUT_COUNT: usize = 5;
/// 顺序：服务商、账户、标签、密钥、位数、周期、算法、取消、保存。
const FOCUS_COUNT: usize = 9;
const CANCEL_INDEX: usize = 7;
const SAVE_INDEX: usize = 8;
/// 循环选择图标（向下箭头）。
const ICON_CYCLE: &str = "\u{e70d}";
/// 带少量主题色的半透明遮罩，与下层扫码入口区分。
const OVERLAY_COLOR: u32 = 0x1112_2780;
/// 弹层宽度占父层比例。
const PANEL_WIDTH_FRACTION: f32 = 0.92;
/// 弹层最大宽度。
const PANEL_MAX_WIDTH: f32 = 308.;
/// 弹层高度上限占父层比例。
const PANEL_MAX_HEIGHT_FRACTION: f32 = 0.92;
/// 弹层内边距。
const PANEL_PADDING: f32 = 16.;
/// 弹层圆角。
const PANEL_RADIUS: f32 = 12.;
/// 标题字号。
const TITLE_SIZE: f32 = 16.;
/// 字段标签字号。
const LABEL_SIZE: f32 = 12.;
/// 字段高度。
const FIELD_HEIGHT: f32 = 32.;
/// 字段圆角。
const FIELD_RADIUS: f32 = 10.;
/// 底部按钮高度。
const BUTTON_HEIGHT: f32 = 36.;
/// 按钮圆角。
const BUTTON_RADIUS: f32 = 8.;
/// 字段与区块间距。
const GAP: f32 = 12.;
/// 字段标签行高。
const LABEL_LINE_HEIGHT: f32 = 15.;
/// 标题行高。
const TITLE_LINE_HEIGHT: f32 = 28.;
/// 字段标签与控件的常规间距。
const LABEL_GAP: f32 = 4.;
/// 紧凑高度下的弹层内边距。
const COMPACT_PANEL_PADDING: f32 = 8.;
/// 紧凑高度下的纵向间距。
const COMPACT_GAP: f32 = 5.;
/// 紧凑高度下的标签与控件间距。
const COMPACT_LABEL_GAP: f32 = 3.;
/// 紧凑布局的安全余量（覆盖半透明细描边）。
const COMPACT_SAFETY: f32 = 4.;
/// 预览行上下内边距。
const PREVIEW_PADDING_Y: f32 = 8.;
/// 预览验证码字号（微软雅黑，中等字重）。
const PREVIEW_CODE_SIZE: f32 = 20.;
/// 预览验证码行高。
const PREVIEW_LINE_HEIGHT: f32 = 26.;
/// 预览行高度（上下内边距 + 行高）。
#[cfg(test)]
const PREVIEW_ROW_HEIGHT: f32 = PREVIEW_PADDING_Y * 2. + PREVIEW_LINE_HEIGHT;
/// 校验提示行高度。
const ERROR_ROW_HEIGHT: f32 = 18.;

/// 弹层纵向布局参数：常规高度保持宽松，紧凑高度缩小纵向 GAP/内边距，
/// 使 340×400 逻辑像素下空白新建表单可完整看到最后一行控件与值。
#[derive(Clone, Copy, Debug, PartialEq)]
struct EditorLayout {
    panel_padding: f32,
    gap: f32,
    label_gap: f32,
}
const NORMAL_LAYOUT: EditorLayout = EditorLayout {
    panel_padding: PANEL_PADDING,
    gap: GAP,
    label_gap: LABEL_GAP,
};
const COMPACT_LAYOUT: EditorLayout = EditorLayout {
    panel_padding: COMPACT_PANEL_PADDING,
    gap: COMPACT_GAP,
    label_gap: COMPACT_LABEL_GAP,
};

/// 按视口高度选择常规或紧凑布局；非有限高度回退紧凑布局。
fn editor_layout(viewport_height: f32) -> EditorLayout {
    let max_height = if viewport_height.is_finite() {
        viewport_height.max(0.) * PANEL_MAX_HEIGHT_FRACTION
    } else {
        0.
    };
    if max_height < editor_panel_height(NORMAL_LAYOUT, 0.) + COMPACT_SAFETY {
        COMPACT_LAYOUT
    } else {
        NORMAL_LAYOUT
    }
}

/// 低于 100% 时，循环按钮与操作栏仍保留 32px 点击高度，用间距补偿。
fn scaled_layout(viewport_height: f32, scale: f32) -> EditorLayout {
    let mut layout = editor_layout(viewport_height / scale);
    if scale < 1. && layout == COMPACT_LAYOUT {
        layout.gap = 4.;
        layout.label_gap = 2.;
    }
    layout
}

fn field_height(scale: f32, in_options: bool) -> f32 {
    (FIELD_HEIGHT * scale).max(if in_options { 32. } else { 27. })
}

/// 表单主体自然高度：5 行字段（4 个输入 + 位数/周期/算法行）+ 4 个行间距 + 额外行。
fn editor_body_height(layout: EditorLayout, extra: f32) -> f32 {
    5. * (LABEL_LINE_HEIGHT + layout.label_gap + FIELD_HEIGHT) + 4. * layout.gap + extra
}

/// 弹层自然高度（不含仅玻璃模式出现的 1px 描边）。
fn editor_panel_height(layout: EditorLayout, extra: f32) -> f32 {
    2. * layout.panel_padding
        + TITLE_LINE_HEIGHT
        + 2. * layout.gap
        + editor_body_height(layout, extra)
        + BUTTON_HEIGHT
}

/// 弹层遮罩颜色：紧凑模式下使用足够遮蔽的主题面板实色，
/// 避免 92% 弹框外露出被切半的下层标题或铅笔残片；常规高度保持半透明遮罩。
fn overlay_color(theme: Theme, compact: bool) -> u32 {
    if compact || theme.high_contrast() {
        theme.panel | 0xff
    } else {
        OVERLAY_COLOR
    }
}

/// 编辑弹层对外事件；不派生 Debug，避免输出含密钥的 Token。
pub enum EditorEvent {
    /// 用户按 Esc 或点击取消。
    Cancel,
    /// 草稿通过构建校验后的待保存 Token。
    Save(Token),
}

/// 编辑/新建弹层控件。
pub struct Editor {
    draft: Draft,
    is_new: bool,
    issuer: Entity<Input>,
    account: Entity<Input>,
    label: Entity<Input>,
    secret: Entity<Input>,
    period: Entity<Input>,
    theme: Theme,
    dark: bool,
    high_contrast: bool,
    zh: bool,
    scale: f32,
    preview: Option<String>,
    error: Option<DraftError>,
    save_error: Option<String>,
    busy: bool,
    visible: bool,
    tick_task: Option<Task<()>>,
    digits_focus: FocusHandle,
    algorithm_focus: FocusHandle,
    cancel_focus: FocusHandle,
    save_focus: FocusHandle,
    body_scroll: ScrollHandle,
    /// 五个输入框的观察订阅，随实体存活。
    _subscriptions: Vec<Subscription>,
}

impl Editor {
    /// 创建编辑弹层；内部持有草稿与五个持久输入框，并聚焦第一个字段。
    pub fn new(
        source: Option<&Token>,
        theme: Theme,
        dark: bool,
        high_contrast: bool,
        zh: bool,
        font_size: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft = Draft::new(source);
        let is_new = source.is_none();
        let contrast = high_contrast.then_some((theme.text, theme.accent));
        let issuer = make_input("GitHub", &draft.issuer, false, dark, contrast, cx);
        let account = make_input(
            "user@example.com",
            &draft.account,
            false,
            dark,
            contrast,
            cx,
        );
        let label = make_input(
            if zh {
                "例如：工作、个人"
            } else {
                "Work or personal"
            },
            &draft.label,
            false,
            dark,
            contrast,
            cx,
        );
        let secret = make_input(
            if zh {
                "输入或粘贴密钥"
            } else {
                "Type or paste a key"
            },
            &draft.secret,
            true,
            dark,
            contrast,
            cx,
        );
        let period = make_input("", &draft.period, false, dark, contrast, cx);
        let mut subscriptions = Vec::with_capacity(INPUT_COUNT);
        for input in [&issuer, &account, &label, &secret, &period] {
            input.update(cx, |input, _| input.set_font_size(font_size));
            subscriptions.push(cx.observe(input, |this, _input, cx| {
                this.sync_from_inputs(cx);
            }));
        }
        let (preview, error) = evaluate_preview(&draft, is_new, keyden_core::unix_now());
        let mut editor = Self {
            draft,
            is_new,
            issuer,
            account,
            label,
            secret,
            period,
            theme,
            dark,
            high_contrast,
            zh,
            scale: font_size as f32 / 13.,
            preview,
            error,
            save_error: None,
            busy: false,
            visible: true,
            tick_task: None,
            digits_focus: cx.focus_handle(),
            algorithm_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            body_scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        editor.tick_task = Some(Self::spawn_tick(cx));
        let focus_handle = editor.issuer.read(cx).focus_handle(cx);
        window.focus(&focus_handle, cx);
        editor
    }

    /// 控制保存禁用状态；父层在写入失败后调用 `set_busy(false)` 保留草稿。
    pub fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        if self.busy != busy {
            self.busy = busy;
            cx.notify();
        }
    }

    /// 控制预览任务暂停与恢复；隐藏时停止唯一每秒定时器。
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.visible = visible;
        if visible {
            self.refresh_preview();
            if self.tick_task.is_none() {
                self.tick_task = Some(Self::spawn_tick(cx));
            }
        } else {
            self.tick_task = None;
            self.preview = None;
        }
        cx.notify();
    }

    /// 聚焦第一个输入框（服务商）。
    pub fn focus_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_control(0, window, cx);
    }

    /// 读取编辑弹层的交互保护条件：模态打开、保存忙碌、输入法组合与字段编辑。
    pub fn interaction_guard(&self, window: &Window, cx: &App) -> InteractionGuard {
        let mut guard = InteractionGuard {
            modal: self.visible,
            busy: self.busy,
            composing: self.any_composing(cx),
            ..InteractionGuard::default()
        };
        for input in [
            &self.issuer,
            &self.account,
            &self.label,
            &self.secret,
            &self.period,
        ] {
            let field = input.read(cx).interaction_guard(window);
            guard.dragging |= field.dragging;
            guard.editing |= field.editing;
            guard.composing |= field.composing;
        }
        guard
    }

    /// 编辑弹层是否处于任一交互保护状态。
    #[allow(dead_code)] // 供集成运行时读取，本树仅单测覆盖。
    pub fn interaction_protected(&self, window: &Window, cx: &App) -> bool {
        self.interaction_guard(window, cx).protected()
    }

    /// 记录父层提供的固定保存错误消息，并重置忙碌状态。
    pub fn set_save_error(&mut self, message: &str, cx: &mut Context<Self>) {
        self.set_busy(false, cx);
        self.save_error = Some(message.to_owned());
        cx.notify();
    }

    /// 读取五个输入框并同步到草稿；仅文本变化时刷新预览并通知重绘。
    fn sync_from_inputs(&mut self, cx: &mut Context<Self>) {
        let issuer = self.issuer.read(cx).text().to_owned();
        let account = self.account.read(cx).text().to_owned();
        let label = self.label.read(cx).text().to_owned();
        let secret = self.secret.read(cx).text().to_owned();
        let period = self.period.read(cx).text().to_owned();
        let changed =
            sync_draft_fields(&mut self.draft, &issuer, &account, &label, &secret, &period);
        if changed {
            self.save_error = None;
            self.refresh_preview();
            cx.notify();
        }
    }

    /// 用当前时间重算预览码与错误；返回状态是否变化。
    fn refresh_preview(&mut self) -> bool {
        if !self.visible {
            return false;
        }
        let (preview, error) = evaluate_preview(&self.draft, self.is_new, keyden_core::unix_now());
        let changed = self.preview != preview || self.error != error;
        self.preview = preview;
        self.error = error;
        changed
    }

    /// 创建单一整秒对齐定时器：仅可见时刷新预览，隐藏或实体销毁时停止。
    fn spawn_tick(cx: &mut Context<Self>) -> Task<()> {
        let first_wait = millis_until_next_second();
        cx.spawn(async move |this, cx| {
            let mut wait = first_wait;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(wait))
                    .await;
                let updated = this.update(cx, |editor, cx| {
                    if !editor.visible {
                        return false;
                    }
                    if editor.refresh_preview() {
                        cx.notify();
                    }
                    true
                });
                match updated {
                    Ok(true) => wait = millis_until_next_second(),
                    _ => return,
                }
            }
        })
    }

    /// 位数按钮：按 step 方向在 6/7/8 间循环；历史值在首次操作前原样保留，忙碌时不改。
    fn cycle_digits(&mut self, step: i8, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.draft.digits = step_digits(self.draft.digits, step);
        self.save_error = None;
        self.refresh_preview();
        cx.notify();
    }

    /// 算法按钮：按 step 方向在 SHA1/SHA256/SHA512 间循环，忙碌时不改。
    fn cycle_algorithm(&mut self, step: i8, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.draft.algorithm = step_algorithm(self.draft.algorithm, step);
        self.save_error = None;
        self.refresh_preview();
        cx.notify();
    }

    /// 检查所有输入框是否存在输入法组合，存在时不响应 Enter 保存。
    fn any_composing(&self, cx: &App) -> bool {
        [
            &self.issuer,
            &self.account,
            &self.label,
            &self.secret,
            &self.period,
        ]
        .into_iter()
        .any(|input| input.read(cx).composing())
    }

    /// 由真实焦点计算下一项，鼠标点击后仍按视觉顺序切换。
    fn focused_control_index(&self, window: &Window, cx: &App) -> Option<usize> {
        let input = [
            &self.issuer,
            &self.account,
            &self.label,
            &self.secret,
            &self.period,
        ]
        .into_iter()
        .position(|input| input.read(cx).focus_handle(cx).is_focused(window));
        if let Some(index) = input {
            return Some(match index {
                0 => 0,
                1 => 1,
                2 => 2,
                3 => 3,
                _ => 5,
            });
        }
        if self.digits_focus.is_focused(window) {
            Some(4)
        } else if self.algorithm_focus.is_focused(window) {
            Some(6)
        } else if self.cancel_focus.is_focused(window) {
            Some(CANCEL_INDEX)
        } else if self.save_focus.is_focused(window) {
            Some(SAVE_INDEX)
        } else {
            None
        }
    }

    /// 聚焦指定控件（输入框或循环按钮），保持视觉顺序。
    fn focus_control(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let focus_handle = match index {
            0 => self.issuer.read(cx).focus_handle(cx),
            1 => self.account.read(cx).focus_handle(cx),
            2 => self.label.read(cx).focus_handle(cx),
            3 => self.secret.read(cx).focus_handle(cx),
            4 => self.digits_focus.clone(),
            5 => self.period.read(cx).focus_handle(cx),
            6 => self.algorithm_focus.clone(),
            CANCEL_INDEX => self.cancel_focus.clone(),
            _ => self.save_focus.clone(),
        };
        if index < CANCEL_INDEX {
            self.body_scroll.scroll_to_item(index.min(4));
        }
        window.focus(&focus_handle, cx);
    }

    /// 取消：向父层发出 Cancel；忙碌时直接返回。
    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        cx.emit(EditorEvent::Cancel);
    }

    /// Esc 处置：输入法组合优先交给输入法；忙碌时拦截；其余取消弹层。
    fn escape(&mut self, cx: &mut Context<Self>) {
        match escape_action(self.any_composing(cx), self.busy) {
            EscapeAction::Ignore => {}
            EscapeAction::Consume => cx.stop_propagation(),
            EscapeAction::Cancel => {
                cx.stop_propagation();
                self.cancel(cx);
            }
        }
    }

    /// 保存：忙碌或输入法组合时返回，先同步草稿再构建，成功后才发出 Save。
    fn request_save(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.any_composing(cx) {
            return;
        }
        self.save_error = None;
        self.sync_from_inputs(cx);
        if !save_enabled(&self.draft, self.busy) {
            return;
        }
        match self.draft.build() {
            Ok(token) => {
                self.set_busy(true, cx);
                self.refresh_preview();
                cx.emit(EditorEvent::Save(token));
            }
            Err(error) => {
                self.refresh_preview();
                let row = match error {
                    DraftError::InvalidSecret | DraftError::EmptySecret => 3,
                    DraftError::InvalidDigits | DraftError::InvalidPeriod => 5,
                };
                self.body_scroll.scroll_to_item(row);
                cx.notify();
            }
        }
    }

    /// Tab 仅在弹层中循环。取消和保存沿用 GPUI 自带的键盘点击事件。
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.is_held {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.escape(cx),
            "enter"
                if !self.cancel_focus.is_focused(window) && !self.save_focus.is_focused(window) =>
            {
                cx.stop_propagation();
                if !self.any_composing(cx) {
                    self.request_save(cx);
                }
            }
            "tab" => {
                cx.stop_propagation();
                if self.any_composing(cx) || self.busy {
                    return;
                }
                let current = self.focused_control_index(window, cx);
                let count = if save_enabled(&self.draft, self.busy) {
                    FOCUS_COUNT
                } else {
                    SAVE_INDEX
                };
                let next = next_focus_index(current, count, event.keystroke.modifiers.shift);
                self.focus_control(next, window, cx);
            }
            _ => {}
        }
    }

    fn avatar_fallback(&self) -> &str {
        if !self.draft.label.is_empty() {
            &self.draft.label
        } else if !self.draft.account.is_empty() {
            &self.draft.account
        } else {
            "Unknown"
        }
    }

    /// 空白新建表单使用账户图标；录入身份后切换为列表中的同款头像。
    fn identity_mark(&self) -> Div {
        let theme = self.theme;
        let size = TITLE_LINE_HEIGHT * self.scale;
        if self.is_new
            && self.draft.issuer.trim().is_empty()
            && self.draft.account.trim().is_empty()
            && self.draft.label.trim().is_empty()
        {
            return div()
                .flex_none()
                .size(px(size))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(if self.high_contrast {
                    theme.card
                } else {
                    mix(theme.card, theme.accent, 0.12)
                }))
                .when(self.high_contrast, |tile| {
                    tile.border_1().border_color(rgba(theme.text))
                })
                .font_family(ICON_FONT)
                .text_size(px(15. * self.scale))
                .text_color(rgba(if self.high_contrast {
                    theme.text
                } else {
                    theme.accent
                }))
                .child("\u{e77b}");
        }
        avatar(
            &self.draft.issuer,
            self.avatar_fallback(),
            size,
            theme,
            self.dark,
            self.high_contrast,
        )
    }

    fn validation_note(&self, error: DraftError) -> Div {
        div()
            .flex_none()
            .w_full()
            .whitespace_normal()
            .text_size(px(12. * self.scale))
            .line_height(px(ERROR_ROW_HEIGHT * self.scale))
            .text_color(rgba(error_color(self.theme, self.dark, self.high_contrast)))
            .child(error_message(error, self.zh))
    }

    /// 字段标签和控件不参与纵向压缩。
    fn field(&self, label: &'static str, control: impl IntoElement, label_gap: f32) -> Div {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(label_gap))
            .child(
                div()
                    .w_full()
                    .text_size(px(LABEL_SIZE * self.scale))
                    .line_height(px(LABEL_LINE_HEIGHT * self.scale))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgba(if self.high_contrast {
                        self.theme.text
                    } else {
                        muted_color(self.dark)
                    }))
                    .child(label),
            )
            .child(control)
    }

    /// 保存期间实体保留，显示只读副本以锁定本次提交内容。
    fn input_box(&self, input: &Entity<Input>, window: &Window, cx: &mut Context<Self>) -> Div {
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let border = if focused {
            self.theme.accent
        } else if self.high_contrast {
            self.theme.text
        } else {
            button_border_color(self.dark)
        };
        div()
            .w_full()
            .h(px(field_height(self.scale, input == &self.period)))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(FIELD_RADIUS))
            .bg(rgba(self.theme.input))
            .border_1()
            .border_color(rgba(border))
            .when(!self.busy, |field| field.child(input.clone()))
            .when(self.busy, |field| {
                let text = if input == &self.secret {
                    "••••••••".to_owned()
                } else {
                    input.read(cx).text().to_owned()
                };
                field.child(div().min_w_0().truncate().child(text))
            })
    }

    /// 循环选择按钮：显示当前值、可循环图标、悬停与键盘焦点反馈。
    fn cycle_button(
        &self,
        id: &'static str,
        value: String,
        focus: &FocusHandle,
        tab_index: isize,
        focused: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let border = if focused {
            self.theme.accent
        } else if self.high_contrast {
            self.theme.text
        } else {
            button_border_color(self.dark)
        };
        let hover = button_hover_bg(self.dark);
        let focus_handle = focus.clone();
        div()
            .id(id)
            .occlude()
            .w_full()
            .h(px(field_height(self.scale, true)))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .rounded(px(FIELD_RADIUS))
            .bg(rgba(self.theme.input))
            .border_1()
            .border_color(rgba(border))
            .text_size(px(13. * self.scale))
            .text_color(rgba(self.theme.text))
            .cursor(CursorStyle::PointingHand)
            .track_focus(focus)
            .tab_index(tab_index)
            .hover(move |style| style.bg(rgba(hover)))
            .active(|style| style.opacity(0.88))
            .on_click(cx.listener(move |this, event, window, cx| {
                // 键盘由方向键和 Space 的 key-down 处理，避免 GPUI key-up 再切换一次。
                if matches!(event, gpui::ClickEvent::Keyboard(_)) || this.busy {
                    return;
                }
                window.focus(&focus_handle, cx);
                on_click(this, cx);
            }))
            .child(value)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .font_family(ICON_FONT)
                    .text_size(px(10. * self.scale))
                    .text_color(rgba(muted_color(self.dark)))
                    .child(ICON_CYCLE),
            )
    }
}

impl EventEmitter<EditorEvent> for Editor {}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let dark = self.dark;
        let labels = Labels::new(self.zh);
        let scale = self.scale;
        let layout = scaled_layout(window.viewport_size().height.as_f32(), scale);
        let scrim = overlay_color(theme, layout != NORMAL_LAYOUT);
        let label_gap = layout.label_gap * scale;
        let digits_focused = self.digits_focus.is_focused(window);
        let algorithm_focused = self.algorithm_focus.is_focused(window);
        let digits_button = self
            .cycle_button(
                "editor-digits",
                self.draft.digits.to_string(),
                &self.digits_focus,
                4,
                digits_focused,
                cx,
                |this, cx| this.cycle_digits(1, cx),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if !event.is_held {
                    if let Some(step) = cycle_step(event.keystroke.key.as_str()) {
                        cx.stop_propagation();
                        this.cycle_digits(step, cx);
                    }
                }
            }));
        let algorithm_button = self
            .cycle_button(
                "editor-algorithm",
                self.draft.algorithm.as_str().to_owned(),
                &self.algorithm_focus,
                6,
                algorithm_focused,
                cx,
                |this, cx| this.cycle_algorithm(1, cx),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if !event.is_held {
                    if let Some(step) = cycle_step(event.keystroke.key.as_str()) {
                        cx.stop_propagation();
                        this.cycle_algorithm(step, cx);
                    }
                }
            }));
        let mut body = div()
            .id("editor-body")
            .w_full()
            .flex()
            .flex_col()
            .gap(px(layout.gap * scale))
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.body_scroll)
            .child(self.field(
                labels.issuer,
                self.input_box(&self.issuer, window, cx),
                label_gap,
            ))
            .child(self.field(
                labels.account,
                self.input_box(&self.account, window, cx),
                label_gap,
            ))
            .child(self.field(
                labels.label,
                self.input_box(&self.label, window, cx),
                label_gap,
            ))
            .child(
                self.field(
                    labels.secret,
                    self.input_box(&self.secret, window, cx),
                    label_gap,
                )
                .when_some(
                    self.error.filter(|e| {
                        matches!(e, DraftError::EmptySecret | DraftError::InvalidSecret)
                    }),
                    |field, error| field.child(self.validation_note(error)),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(8. * scale))
                    .child(div().flex_1().min_w_0().child(self.field(
                        labels.digits,
                        digits_button,
                        label_gap,
                    )))
                    .child(div().flex_1().min_w_0().child(self.field(
                        labels.period,
                        self.input_box(&self.period, window, cx),
                        label_gap,
                    )))
                    .child(div().flex_1().min_w_0().child(self.field(
                        labels.algorithm,
                        algorithm_button,
                        label_gap,
                    ))),
            );

        if let Some(preview) = self.preview.clone() {
            body = body.child(
                div()
                    .flex_none()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(PREVIEW_PADDING_Y * scale))
                    .rounded(px(FIELD_RADIUS))
                    .bg(rgba(if self.high_contrast {
                        theme.code
                    } else {
                        mix(theme.card, theme.accent, 0.08)
                    }))
                    .child(
                        div()
                            .text_size(px(LABEL_SIZE * scale))
                            .line_height(px(16. * scale))
                            .text_color(rgba(if self.high_contrast {
                                theme.text
                            } else {
                                muted_color(dark)
                            }))
                            .child(labels.current_code),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(FONT_FAMILY)
                            .text_size(px(PREVIEW_CODE_SIZE * scale))
                            .line_height(px(PREVIEW_LINE_HEIGHT * scale))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgba(theme.text))
                            .child(preview),
                    ),
            );
        } else if let Some(error @ (DraftError::InvalidPeriod | DraftError::InvalidDigits)) =
            self.error
        {
            body = body.child(self.validation_note(error));
        }

        let save_disabled = !save_enabled(&self.draft, self.busy);
        let enabled_border = if self.high_contrast {
            theme.text
        } else {
            button_border_color(dark)
        };
        let (cancel_bg, cancel_text, cancel_border) = if self.busy && !self.high_contrast {
            (
                disabled_bg_color(dark),
                muted_color(dark),
                disabled_border_color(dark),
            )
        } else {
            (theme.input, theme.text, enabled_border)
        };
        let cancel_button = div()
            .id("editor-cancel")
            .occlude()
            .flex_1()
            .min_w(px(60.))
            .h(px((32. * scale).max(32.)))
            .px(px(12.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(BUTTON_RADIUS))
            .bg(rgba(cancel_bg))
            .border_1()
            .border_color(rgba(cancel_border))
            .text_size(px(13. * scale))
            .text_color(rgba(cancel_text))
            .when(self.busy, |d| d.cursor(CursorStyle::Arrow))
            .when(!self.busy, |d| {
                let hover = button_hover_bg(dark);
                d.track_focus(&self.cancel_focus)
                    .focus_visible(|style| style.border_2().border_color(rgba(theme.accent)))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |style| style.bg(rgba(hover)))
                    .active(|style| style.opacity(0.88))
                    .on_click(cx.listener(|this, _, _window, cx| this.cancel(cx)))
            })
            .child(labels.cancel);
        let (save_bg, save_border, save_foreground) = if save_disabled && self.high_contrast {
            (theme.input, theme.text, theme.text)
        } else if save_disabled {
            (
                disabled_bg_color(dark),
                disabled_border_color(dark),
                muted_color(dark),
            )
        } else {
            let accent = filled_accent(theme, dark);
            let foreground = if self.high_contrast {
                theme.card
            } else {
                0xffff_ffff
            };
            (accent, accent, foreground)
        };
        let save_label = if self.busy {
            labels.saving
        } else {
            labels.save
        };
        let save_button = div()
            .id("editor-save")
            .occlude()
            .flex_1()
            .min_w(px(72.))
            .h(px((BUTTON_HEIGHT * scale).max(32.)))
            .px(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(BUTTON_RADIUS))
            .border_1()
            .border_color(rgba(save_border))
            .bg(rgba(save_bg))
            .text_size(px(13. * scale))
            .font_weight(FontWeight::BOLD)
            .text_color(rgba(save_foreground))
            .when(save_disabled, |d| d.cursor(CursorStyle::Arrow))
            .when(!save_disabled, |d| {
                d.track_focus(&self.save_focus)
                    .focus_visible(|style| style.border_2().border_color(rgba(save_foreground)))
                    .cursor(CursorStyle::PointingHand)
                    .hover(|style| style.opacity(0.92))
                    .active(|style| style.opacity(0.88))
                    .on_click(cx.listener(|this, _, _window, cx| this.request_save(cx)))
            })
            .gap(px(6.))
            .when(!self.busy, |button| {
                button.child(
                    div()
                        .font_family(ICON_FONT)
                        .text_size(px(13. * scale))
                        .child("\u{e73e}"),
                )
            })
            .child(save_label);
        let buttons = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .child(cancel_button)
            .child(save_button);
        let footer = if let Some(message) = self.save_error.clone() {
            div()
                .flex_none()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(layout.gap))
                .child(
                    div()
                        .w_full()
                        .whitespace_normal()
                        .text_size(px(12. * scale))
                        .line_height(px(ERROR_ROW_HEIGHT * scale))
                        .text_color(rgba(error_color(theme, dark, self.high_contrast)))
                        .child(message),
                )
                .child(buttons)
        } else {
            div().flex_none().w_full().flex().flex_col().child(buttons)
        };

        div()
            .id("editor-overlay")
            .absolute()
            .inset_0()
            .size_full()
            .occlude()
            .bg(rgba(scrim))
            .flex()
            .items_center()
            .justify_center()
            .font_family(FONT_FAMILY)
            .text_size(px(13. * scale))
            .line_height(px(18. * scale))
            .text_color(rgba(theme.text))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                div()
                    .w(relative(PANEL_WIDTH_FRACTION))
                    .max_w(px(PANEL_MAX_WIDTH * scale))
                    .max_h(relative(PANEL_MAX_HEIGHT_FRACTION))
                    .p(px(layout.panel_padding * scale))
                    .rounded(px(PANEL_RADIUS))
                    .when(self.high_contrast || (theme.card & 0xff) != 0xff, |d| {
                        d.border_1().border_color(rgba(enabled_border))
                    })
                    .bg(rgba(theme.card))
                    .flex()
                    .flex_col()
                    .gap(px(layout.gap * scale))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(GAP))
                            .text_size(px(TITLE_SIZE * scale))
                            .line_height(px(TITLE_LINE_HEIGHT * scale))
                            .font_weight(FontWeight::BOLD)
                            .child(self.identity_mark())
                            .text_color(rgba(theme.text))
                            .child(title_text(self.is_new, self.zh)),
                    )
                    .child(body)
                    .child(footer),
            )
    }
}

/// 创建一个带初始值、敏感标记与主题配色的持久输入框实体。
fn make_input(
    placeholder: &str,
    value: &str,
    sensitive: bool,
    dark: bool,
    contrast: Option<(u32, u32)>,
    cx: &mut Context<Editor>,
) -> Entity<Input> {
    cx.new(|cx| {
        let mut input = Input::with_value(placeholder, value, sensitive, cx);
        input.set_colors(dark, contrast);
        input
    })
}

/// 将五个输入框文本写回草稿；返回是否发生变化。
fn sync_draft_fields(
    draft: &mut Draft,
    issuer: &str,
    account: &str,
    label: &str,
    secret: &str,
    period: &str,
) -> bool {
    let mut changed = false;
    if draft.issuer != issuer {
        draft.issuer = issuer.to_owned();
        changed = true;
    }
    if draft.account != account {
        draft.account = account.to_owned();
        changed = true;
    }
    if draft.label != label {
        draft.label = label.to_owned();
        changed = true;
    }
    if draft.secret != secret {
        draft.secret = secret.to_owned();
        changed = true;
    }
    if draft.period != period {
        draft.period = period.to_owned();
        changed = true;
    }
    changed
}

/// 按 Draft 校验结果生成预览显示文本与错误；空的新建不显示红色错误。
fn evaluate_preview(draft: &Draft, is_new: bool, now: u64) -> (Option<String>, Option<DraftError>) {
    if is_new && draft.secret.trim().is_empty() {
        return (None, None);
    }
    match draft.preview(now) {
        Ok(code) => (Some(grouped(&code)), None),
        Err(error) => (None, Some(error)),
    }
}

/// Esc 键在编辑弹层的处置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EscapeAction {
    /// 输入法组合态：不拦截，交由输入法处理。
    Ignore,
    /// 保存忙碌：拦截但不取消。
    Consume,
    /// 非忙碌：取消弹层。
    Cancel,
}

/// 按输入法组合态与保存忙碌态决定 Esc 行为。
fn escape_action(composing: bool, busy: bool) -> EscapeAction {
    if composing {
        EscapeAction::Ignore
    } else if busy {
        EscapeAction::Consume
    } else {
        EscapeAction::Cancel
    }
}

/// 循环按钮方向：Right/Down/Space 正向（1），Left/Up 反向（-1）；
/// Enter、Esc、Tab 等返回 None，Enter 仍由弹层在非输入法组合态保存。
fn cycle_step(key: &str) -> Option<i8> {
    match key {
        "space" | "right" | "down" => Some(1),
        "left" | "up" => Some(-1),
        _ => None,
    }
}

/// 位数循环：正向 6→7→8→6，反向 6→8→7→6；历史非标准值首次操作进入 6。
fn step_digits(current: i32, step: i8) -> i32 {
    let forward = if step < 0 { -1 } else { 1 };
    match (current, forward) {
        (6, 1) => 7,
        (7, 1) => 8,
        (8, 1) => 6,
        (6, -1) => 8,
        (7, -1) => 6,
        (8, -1) => 7,
        _ => 6,
    }
}

/// 算法循环：正向 SHA1→SHA256→SHA512→SHA1，反向 SHA1→SHA512→SHA256→SHA1。
fn step_algorithm(current: TOTPAlgorithm, step: i8) -> TOTPAlgorithm {
    let forward = step >= 0;
    match current {
        TOTPAlgorithm::Sha1 if forward => TOTPAlgorithm::Sha256,
        TOTPAlgorithm::Sha256 if forward => TOTPAlgorithm::Sha512,
        TOTPAlgorithm::Sha512 if forward => TOTPAlgorithm::Sha1,
        TOTPAlgorithm::Sha1 => TOTPAlgorithm::Sha512,
        TOTPAlgorithm::Sha256 => TOTPAlgorithm::Sha1,
        TOTPAlgorithm::Sha512 => TOTPAlgorithm::Sha256,
    }
}

/// Tab/Shift-Tab 的焦点索引循环；无焦点时 Tab 取首项、Shift-Tab 取末项。
fn next_focus_index(current: Option<usize>, count: usize, backward: bool) -> usize {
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

/// 保存可用条件：非忙碌且密钥非空白。
fn save_enabled(draft: &Draft, busy: bool) -> bool {
    !busy && !draft.secret.trim().is_empty()
}

/// DraftError 的双语提示。
fn error_message(error: DraftError, zh: bool) -> &'static str {
    match (error, zh) {
        (DraftError::EmptySecret, true) => "请输入密钥",
        (DraftError::EmptySecret, false) => "Enter a secret",
        (DraftError::InvalidSecret, true) => "密钥不是有效的 Base32",
        (DraftError::InvalidSecret, false) => "Secret is not valid Base32",
        (DraftError::InvalidDigits, true) => "位数仅支持 6、7 或 8",
        (DraftError::InvalidDigits, false) => "Digits must be 6, 7, or 8",
        (DraftError::InvalidPeriod, true) => "周期需为 1–3600 秒",
        (DraftError::InvalidPeriod, false) => "Period must be 1–3600 seconds",
    }
}

/// 错误文字颜色：高对比度沿用系统正文色，其余使用浅/深色错误色。
fn error_color(theme: Theme, dark: bool, high_contrast: bool) -> u32 {
    if high_contrast {
        theme.text
    } else {
        danger_color(dark)
    }
}

/// 弹层标题：新建/编辑与中英文。
fn title_text(is_new: bool, zh: bool) -> &'static str {
    match (is_new, zh) {
        (true, true) => "新建账户",
        (true, false) => "New Account",
        (false, true) => "编辑账户",
        (false, false) => "Edit Account",
    }
}

/// 计算距离下一个整秒边界的毫秒数；系统时间早于纪元时按 1 秒调度。
fn millis_until_next_second() -> u64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => 1000 - u64::from(elapsed.subsec_millis()),
        Err(_) => 1000,
    }
}

/// 表单文案集合。
struct Labels {
    issuer: &'static str,
    account: &'static str,
    label: &'static str,
    secret: &'static str,
    digits: &'static str,
    period: &'static str,
    algorithm: &'static str,
    current_code: &'static str,
    cancel: &'static str,
    save: &'static str,
    saving: &'static str,
}

impl Labels {
    fn new(zh: bool) -> Self {
        if zh {
            Labels {
                issuer: "服务商",
                account: "账户名",
                label: "自定义标签",
                secret: "密钥（Base32）",
                digits: "位数",
                period: "周期（秒）",
                algorithm: "算法",
                current_code: "当前验证码",
                cancel: "取消",
                save: "保存",
                saving: "保存中…",
            }
        } else {
            Labels {
                issuer: "Issuer",
                account: "Account",
                label: "Custom Label",
                secret: "Secret (Base32)",
                digits: "Digits",
                period: "Period (s)",
                algorithm: "Algorithm",
                current_code: "Current code",
                cancel: "Cancel",
                save: "Save",
                saving: "Saving…",
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::contrast_ratio;
    use keyden_core::base32;
    use keyden_core::otp;

    fn synthetic_secret() -> String {
        base32::encode(b"editor-synthetic-key")
    }

    fn legacy_token(digits: i32, period: i32, algorithm: TOTPAlgorithm) -> Token {
        Token::with_options(
            "Legacy",
            "legacy@example.com",
            "",
            &synthetic_secret(),
            digits,
            period,
            algorithm,
        )
    }

    #[test]
    fn new_empty_draft_has_no_red_error_and_no_preview() {
        let draft = Draft::new(None);
        assert_eq!(evaluate_preview(&draft, true, 1_234), (None, None));
    }

    #[test]
    fn new_valid_secret_previews_grouped_codes_for_all_digits() {
        let secret = synthetic_secret();
        let now = 1_234_567_u64;
        for digits in [6, 7, 8] {
            let mut draft = Draft::new(None);
            draft.secret = secret.clone();
            draft.digits = digits;
            draft.period = "30".to_string();
            let expected = otp::generate_code(&secret, digits, 30, TOTPAlgorithm::Sha1, now)
                .expect("核心应能生成预览验证码");
            let (preview, error) = evaluate_preview(&draft, true, now);
            assert_eq!(error, None);
            let preview = preview.expect("有效密钥应显示预览");
            assert_eq!(preview, grouped(&expected));
            assert_eq!(preview.len(), digits as usize + 1, "分组后应含一个空格");
        }
    }

    #[test]
    fn new_invalid_inputs_report_typed_errors() {
        let mut bad_secret = Draft::new(None);
        bad_secret.secret = "not-base32!!".to_string();
        assert_eq!(
            evaluate_preview(&bad_secret, true, 10),
            (None, Some(DraftError::InvalidSecret))
        );

        let mut bad_period = Draft::new(None);
        bad_period.secret = synthetic_secret();
        bad_period.period = "0".to_string();
        assert_eq!(
            evaluate_preview(&bad_period, true, 10),
            (None, Some(DraftError::InvalidPeriod))
        );
    }

    #[test]
    fn edit_empty_secret_reports_error() {
        let mut token = legacy_token(6, 30, TOTPAlgorithm::Sha1);
        token.secret.clear();
        let draft = Draft::new(Some(&token));
        assert_eq!(
            evaluate_preview(&draft, false, 10),
            (None, Some(DraftError::EmptySecret))
        );
    }

    #[test]
    fn edit_historical_digits_and_period_kept_until_changed() {
        let secret = synthetic_secret();
        let now = 987_654_u64;
        let token = legacy_token(5, 86_400, TOTPAlgorithm::Sha256);
        let mut draft = Draft::new(Some(&token));
        assert_eq!(draft.digits, 5);
        assert_eq!(draft.period, "86400");

        let expected = otp::generate_code(&secret, 5, 86_400, TOTPAlgorithm::Sha256, now)
            .expect("核心应能生成历史参数验证码");
        assert_eq!(
            evaluate_preview(&draft, false, now),
            (Some(grouped(&expected)), None)
        );

        // 未点击前历史位数保持；首次点击后进入允许范围 6。
        let before = draft.digits;
        assert_eq!(before, 5);
        draft.digits = step_digits(before, 1);
        assert_eq!(draft.digits, 6);
        let built = draft.build().expect("修改后应可构建");
        assert_eq!(built.digits, 6);
        assert_eq!(built.period, 86_400, "未修改的历史周期应保留");
    }

    #[test]
    fn edit_invalid_historical_digits_reports_error() {
        let token = legacy_token(0, 30, TOTPAlgorithm::Sha1);
        let draft = Draft::new(Some(&token));
        assert_eq!(
            evaluate_preview(&draft, false, 10),
            (None, Some(DraftError::InvalidDigits))
        );
    }

    #[test]
    fn digits_and_algorithm_cycle_in_both_directions() {
        // 正向：6→7→8→6；历史非标准值首次操作进入 6。
        assert_eq!(step_digits(6, 1), 7);
        assert_eq!(step_digits(7, 1), 8);
        assert_eq!(step_digits(8, 1), 6);
        assert_eq!(step_digits(5, 1), 6);
        assert_eq!(step_digits(9, 1), 6);
        // 反向（Left/Up）：6→8→7→6；非标准值同样进入 6。
        assert_eq!(step_digits(6, -1), 8);
        assert_eq!(step_digits(8, -1), 7);
        assert_eq!(step_digits(7, -1), 6);
        assert_eq!(step_digits(5, -1), 6);
        assert_eq!(step_digits(0, -1), 6);
        // 正向后再反向回到原值，覆盖三档。
        for value in [6, 7, 8] {
            let forward = step_digits(value, 1);
            assert_eq!(step_digits(forward, -1), value);
        }

        assert_eq!(
            step_algorithm(TOTPAlgorithm::Sha1, 1),
            TOTPAlgorithm::Sha256
        );
        assert_eq!(
            step_algorithm(TOTPAlgorithm::Sha256, 1),
            TOTPAlgorithm::Sha512
        );
        assert_eq!(
            step_algorithm(TOTPAlgorithm::Sha512, 1),
            TOTPAlgorithm::Sha1
        );
        assert_eq!(
            step_algorithm(TOTPAlgorithm::Sha1, -1),
            TOTPAlgorithm::Sha512
        );
        assert_eq!(
            step_algorithm(TOTPAlgorithm::Sha512, -1),
            TOTPAlgorithm::Sha256
        );
        assert_eq!(
            step_algorithm(TOTPAlgorithm::Sha256, -1),
            TOTPAlgorithm::Sha1
        );
        for algorithm in [
            TOTPAlgorithm::Sha1,
            TOTPAlgorithm::Sha256,
            TOTPAlgorithm::Sha512,
        ] {
            let forward = step_algorithm(algorithm, 1);
            assert_eq!(step_algorithm(forward, -1), algorithm);
        }
    }

    #[test]
    fn sync_draft_fields_preserves_raw_text_and_detects_changes() {
        let mut draft = Draft::new(None);
        let changed = sync_draft_fields(
            &mut draft,
            " 服务商 ",
            "user@example.com",
            "标签",
            "jbsw y3dp",
            " 45 ",
        );
        assert!(changed);
        assert_eq!(draft.issuer, " 服务商 ");
        assert_eq!(draft.account, "user@example.com");
        assert_eq!(draft.label, "标签");
        assert!(draft.secret == "jbsw y3dp", "密钥原文应完整保留");
        assert_eq!(draft.period, " 45 ");
        assert_eq!(draft.digits, 6);
        assert_eq!(draft.algorithm, TOTPAlgorithm::Sha1);

        assert!(!sync_draft_fields(
            &mut draft,
            " 服务商 ",
            "user@example.com",
            "标签",
            "jbsw y3dp",
            " 45 ",
        ));
    }

    #[test]
    fn save_enabled_requires_nonempty_secret_and_idle() {
        let mut draft = Draft::new(None);
        assert!(!save_enabled(&draft, false));
        draft.secret = "   ".to_string();
        assert!(!save_enabled(&draft, false));
        draft.secret = synthetic_secret();
        assert!(save_enabled(&draft, false));
        assert!(!save_enabled(&draft, true));
    }

    #[test]
    fn tab_focus_cycle_wraps_both_directions() {
        assert_eq!(next_focus_index(Some(0), 5, false), 1);
        assert_eq!(next_focus_index(Some(3), 5, false), 4);
        assert_eq!(next_focus_index(Some(4), 5, false), 0);
        assert_eq!(next_focus_index(Some(0), 5, true), 4);
        assert_eq!(next_focus_index(Some(2), 5, true), 1);
        assert_eq!(next_focus_index(None, 5, false), 0);
        assert_eq!(next_focus_index(None, 5, true), 4);
        assert_eq!(next_focus_index(Some(9), 5, false), 0);
        assert_eq!(next_focus_index(Some(9), 5, true), 4);
        assert_eq!(next_focus_index(Some(0), 0, false), 0);
    }

    #[test]
    fn draft_errors_have_bilingual_messages() {
        let cases = [
            (DraftError::EmptySecret, "请输入密钥", "Enter a secret"),
            (
                DraftError::InvalidSecret,
                "密钥不是有效的 Base32",
                "Secret is not valid Base32",
            ),
            (
                DraftError::InvalidDigits,
                "位数仅支持 6、7 或 8",
                "Digits must be 6, 7, or 8",
            ),
            (
                DraftError::InvalidPeriod,
                "周期需为 1–3600 秒",
                "Period must be 1–3600 seconds",
            ),
        ];
        for (error, zh, en) in cases {
            assert_eq!(error_message(error, true), zh);
            assert_eq!(error_message(error, false), en);
            assert_ne!(error_message(error, true), error_message(error, false));
        }
    }

    #[test]
    fn titles_and_labels_switch_language() {
        assert_eq!(title_text(true, true), "新建账户");
        assert_eq!(title_text(false, true), "编辑账户");
        assert_eq!(title_text(true, false), "New Account");
        assert_eq!(title_text(false, false), "Edit Account");
        let zh = Labels::new(true);
        let en = Labels::new(false);
        assert_eq!(zh.save, "保存");
        assert_eq!(en.save, "Save");
        assert_eq!(zh.cancel, "取消");
        assert_eq!(en.cancel, "Cancel");
        assert_eq!(zh.secret, "密钥（Base32）");
        assert_eq!(en.secret, "Secret (Base32)");
    }

    #[test]
    fn high_contrast_error_uses_theme_text() {
        let theme = crate::ui::theme::palette(false, false);
        assert_eq!(error_color(theme, false, true), theme.text);
        assert_eq!(error_color(theme, false, false), danger_color(false));
        assert_eq!(error_color(theme, true, false), danger_color(true));
    }

    #[test]
    fn focus_cycle_includes_digits_and_algorithm() {
        assert_eq!(FOCUS_COUNT, 9);
        assert_eq!(next_focus_index(Some(3), FOCUS_COUNT, false), 4);
        assert_eq!(next_focus_index(Some(4), FOCUS_COUNT, false), 5);
        assert_eq!(next_focus_index(Some(6), FOCUS_COUNT, false), CANCEL_INDEX);
        assert_eq!(
            next_focus_index(Some(CANCEL_INDEX), FOCUS_COUNT, false),
            SAVE_INDEX
        );
        assert_eq!(next_focus_index(Some(SAVE_INDEX), FOCUS_COUNT, false), 0);
        assert_eq!(next_focus_index(Some(0), FOCUS_COUNT, true), SAVE_INDEX);
        assert_eq!(next_focus_index(Some(CANCEL_INDEX), SAVE_INDEX, false), 0);
        assert_eq!(next_focus_index(Some(5), FOCUS_COUNT, true), 4);
        assert_eq!(next_focus_index(None, FOCUS_COUNT, false), 0);
        assert_eq!(next_focus_index(None, FOCUS_COUNT, true), SAVE_INDEX);
        for index in 0..FOCUS_COUNT {
            let forward = next_focus_index(Some(index), FOCUS_COUNT, false);
            let backward = next_focus_index(Some(forward), FOCUS_COUNT, true);
            assert_eq!(backward, index, "正向后再反向应回到原控件");
        }
    }

    #[test]
    fn cycle_keys_map_direction_and_keep_enter_for_save() {
        // Space/Right/Down 正向，Left/Up 反向，不再全部向前循环。
        for key in ["space", "right", "down"] {
            assert_eq!(cycle_step(key), Some(1), "{key} 应正向循环");
        }
        for key in ["left", "up"] {
            assert_eq!(cycle_step(key), Some(-1), "{key} 应反向循环");
        }
        // Enter 不消费，仍由弹层在非 IME 组合时保存；Esc/Tab 保持原语义。
        for key in ["enter", "escape", "tab", "a"] {
            assert_eq!(cycle_step(key), None, "{key} 不应切换循环值");
        }
    }

    #[test]
    fn disabled_save_and_primary_colors_are_readable() {
        for dark in [false, true] {
            let theme = crate::ui::theme::palette(dark, false);
            let disabled = contrast_ratio(disabled_bg_color(dark), muted_color(dark));
            assert!(disabled >= 4.5, "dark={dark} disabled={disabled}");
            let primary = contrast_ratio(filled_accent(theme, dark), 0xffff_ffff);
            assert!(primary >= 4.5, "dark={dark} primary={primary}");
            let label = contrast_ratio(theme.card | 0xff, muted_color(dark));
            assert!(label >= 4.5, "dark={dark} label={label}");
            let preview = contrast_ratio(theme.code | 0xff, theme.text);
            assert!(preview >= 4.5, "dark={dark} preview={preview}");
        }
    }

    #[test]
    fn minimum_font_sizes_keep_all_empty_form_controls_visible() {
        for font in 11..=17 {
            let scale = font as f32 / 13.;
            let height = (400. * scale).round();
            let layout = scaled_layout(height, scale);
            let fields = 4. * field_height(scale, false) + field_height(scale, true);
            let fixed = (2. * layout.panel_padding
                + TITLE_LINE_HEIGHT
                + 6. * layout.gap
                + 5. * (LABEL_LINE_HEIGHT + layout.label_gap))
                * scale
                + (BUTTON_HEIGHT * scale).max(32.);
            assert!(
                fields + fixed + COMPACT_SAFETY <= height * PANEL_MAX_HEIGHT_FRACTION,
                "font={font}, fields={fields}, fixed={fixed}, height={height}"
            );
        }
    }

    #[test]
    fn compact_height_shows_last_row_without_scrolling_and_keeps_scroll_when_extra() {
        // 340×400 逻辑像素（含 125% DPI）下空白新建编辑器完整可见三控件与值。
        let compact = editor_layout(400.);
        assert_eq!(compact, COMPACT_LAYOUT);
        let max_height = 400. * PANEL_MAX_HEIGHT_FRACTION;
        let initial = editor_panel_height(compact, 0.);
        assert!(
            initial + COMPACT_SAFETY <= max_height,
            "compact initial={initial} max={max_height}"
        );
        // 字段行高度必须容纳完整标签 + 32 高控件，保证末行不被裁。
        let field_height = LABEL_LINE_HEIGHT + compact.label_gap + FIELD_HEIGHT;
        assert_eq!(
            field_height * 5. + 4. * compact.gap,
            editor_body_height(compact, 0.)
        );

        // 出现预览或校验提示时主体超过可视高度，由滚动承载且底部按钮区保持固定。
        let fixed =
            2. * compact.panel_padding + TITLE_LINE_HEIGHT + 2. * compact.gap + BUTTON_HEIGHT;
        let body_viewport = max_height - fixed;
        let with_preview = editor_body_height(compact, compact.gap + PREVIEW_ROW_HEIGHT);
        assert!(with_preview > body_viewport);
        let with_error = editor_body_height(compact, compact.gap + ERROR_ROW_HEIGHT);
        assert!(with_error > body_viewport);

        // 340×560 常规窗口保持原间距，不因紧凑阈值改变布局。
        let normal = editor_layout(560.);
        assert_eq!(normal, NORMAL_LAYOUT);
        let max_tall = 560. * PANEL_MAX_HEIGHT_FRACTION;
        assert!(editor_panel_height(normal, 0.) <= max_tall);
        // 常规高度下预览无需滚动也能完整显示。
        let fixed_tall =
            2. * normal.panel_padding + TITLE_LINE_HEIGHT + 2. * normal.gap + BUTTON_HEIGHT;
        assert!(
            editor_body_height(normal, normal.gap + PREVIEW_ROW_HEIGHT) <= max_tall - fixed_tall
        );
        // 非有限高度回退紧凑布局。
        assert_eq!(editor_layout(f32::NAN), COMPACT_LAYOUT);
        assert_eq!(editor_layout(0.), COMPACT_LAYOUT);
        // 阈值附近：选择常规布局时初始高度必须放得下。
        for height in [420., 430., 440., 480.] {
            let layout = editor_layout(height);
            let max = height * PANEL_MAX_HEIGHT_FRACTION;
            assert!(
                editor_panel_height(layout, 0.) + COMPACT_SAFETY <= max,
                "height={height} layout={layout:?}"
            );
        }
    }

    #[test]
    fn compact_overlay_uses_opaque_theme_panel_and_normal_keeps_scrim() {
        for dark in [false, true] {
            for glass in [false, true] {
                let theme = crate::ui::theme::palette(dark, glass);
                let compact = overlay_color(theme, true);
                assert_eq!(compact, theme.panel | 0xff);
                assert_eq!(compact & 0xff, 0xff, "紧凑遮罩必须实色遮蔽下层");
                assert_ne!(compact, OVERLAY_COLOR);
                assert_eq!(overlay_color(theme, false), OVERLAY_COLOR);
            }
        }
        // 340×400 进入紧凑布局并启用实色遮罩；340×560 保持原半透明遮罩。
        assert_eq!(editor_layout(400.), COMPACT_LAYOUT);
        assert_eq!(editor_layout(560.), NORMAL_LAYOUT);
        let dark = crate::ui::theme::palette(true, false);
        assert_eq!(
            overlay_color(dark, editor_layout(400.) == COMPACT_LAYOUT),
            dark.panel | 0xff
        );
        assert_eq!(
            overlay_color(dark, editor_layout(560.) == COMPACT_LAYOUT),
            OVERLAY_COLOR
        );
    }

    #[test]
    fn escape_respects_composition_and_busy_save() {
        assert_eq!(escape_action(true, false), EscapeAction::Ignore);
        assert_eq!(escape_action(true, true), EscapeAction::Ignore);
        assert_eq!(escape_action(false, true), EscapeAction::Consume);
        assert_eq!(escape_action(false, false), EscapeAction::Cancel);
    }

    #[test]
    fn saving_label_is_localized_without_changing_save() {
        let zh = Labels::new(true);
        let en = Labels::new(false);
        assert_eq!(zh.save, "保存");
        assert_eq!(zh.saving, "保存中…");
        assert_eq!(en.saving, "Saving…");
        assert_ne!(zh.saving, en.saving);
    }
}
