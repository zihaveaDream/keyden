//! 扫描与粘贴共用后台识别；候选按原索引核对，写入由父层单写队列完成。
mod review;

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    div, px, rgba, App, Context, CursorStyle, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, KeyDownEvent, ListAlignment, ListState, Render, ScrollHandle, Stateful,
    Subscription, Task, Window,
};
use keyden_core::models::{Token, Vault};

use super::controls::paste::PasteBox;
use super::theme::{
    button_border_color, button_hover_bg, danger_color, disabled_bg_color, disabled_border_color,
    filled_accent, mix, muted_color, panel_muted_color, tooltip, track_color, InteractionGuard,
    Theme, ICON_FONT_FAMILY, TEXT_FONT_FAMILY,
};
use crate::services::scan::{self, ScanResult, Source};
use crate::services::vault::BatchStats;
use review::Metadata;

const GAP: f32 = 8.;
const INSET: f32 = 12.;
const FONT_SIZE: f32 = 13.;
const HINT_SIZE: f32 = 12.;

fn glyph(symbol: &'static str, size: f32) -> Div {
    div()
        .flex_none()
        .font_family(ICON_FONT_FAMILY)
        .text_size(px(size))
        .line_height(px(size + 2.))
        .child(symbol)
}

/// 取景框和定位点使用本地矢量路径，保持与托盘面板的线性图标一致。
fn scan_mark(theme: Theme, scale: f32) -> Div {
    let contrast = theme.high_contrast();
    let color = if contrast { theme.text } else { theme.accent };
    let bg = if contrast {
        theme.card
    } else {
        mix(theme.card, theme.accent, 0.12)
    };
    div()
        .flex_none()
        .size(px(40. * scale))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(INSET))
        .bg(rgba(bg))
        .when(contrast, |tile| tile.border_1().border_color(rgba(color)))
        .child(
            gpui::canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let point =
                        |x: f32, y: f32| bounds.origin + gpui::point(px(x * scale), px(y * scale));
                    let mut path = gpui::PathBuilder::stroke(px(1.7 * scale));
                    for (x, y, dx, dy) in [
                        (2., 2., 1., 1.),
                        (22., 2., -1., 1.),
                        (2., 22., 1., -1.),
                        (22., 22., -1., -1.),
                    ] {
                        path.move_to(point(x + dx * 5., y));
                        path.line_to(point(x, y));
                        path.line_to(point(x, y + dy * 5.));
                    }
                    if let Ok(frame) = path.build() {
                        window.paint_path(frame, rgba(color));
                    }
                    for (x, y, edge) in [
                        (6., 6., 5.),
                        (13., 6., 5.),
                        (6., 13., 5.),
                        (13., 13., 2.),
                        (16., 16., 2.),
                    ] {
                        let rect = gpui::Bounds::new(
                            point(x, y),
                            gpui::size(px(edge * scale), px(edge * scale)),
                        );
                        window.paint_quad(
                            gpui::fill(rect, rgba(color)).corner_radii(px(0.75 * scale)),
                        );
                    }
                },
            )
            .size(px(24. * scale)),
        )
}

/// 添加页对外事件；不派生 Debug，避免输出含密钥的 Token。
pub enum AddEvent {
    /// 点击返回、完成，或向导结束时返回。
    Back,
    /// 保留的最小化事件以兼容父层；子页已移除独立最小化图标。
    #[allow(dead_code)]
    Hide,
    /// 切换到手动新建，原粘贴上下文保持不变。
    Manual,
    /// 选择图片与提交分别带有本页面单调递增的请求号。
    ChooseImage(u64),
    /// 提交待处理项（单加只含当前项，全部添加含全部待处理项）。
    Submit(u64, Vec<Token>),
}

/// 只接受当前请求的首份回执；不同页面由父层按发起实体隔离。
#[derive(Default)]
struct Request {
    next: u64,
    pending: Option<u64>,
}

impl Request {
    fn issue(&mut self) -> u64 {
        self.next = self.next.wrapping_add(1);
        self.pending = Some(self.next);
        self.next
    }

    fn accept(&mut self, id: u64) -> bool {
        if self.pending != Some(id) {
            return false;
        }
        self.pending = None;
        true
    }
}

pub struct AddView {
    vault: Arc<Vault>,
    theme: Theme,
    dark: bool,
    zh: bool,
    scale: f32,
    /// 多条结果只为当前编辑行创建输入实体，列表本身保持虚拟化。
    detail: Option<Metadata>,
    list: ListState,
    list_focus: FocusHandle,
    done_focus: FocusHandle,
    cursor: usize,
    focus_pending: bool,
    body_scroll: ScrollHandle,
    paste: Entity<PasteBox>,
    state: AddState,
    tracker: ScanTracker,
    paste_revision: u64,
    /// 前台等待任务，仅用于在重扫或返回时取消；不在此任务回调内丢弃自身。
    scan_task: Option<Task<()>>,
    image_request: Request,
    write_request: Request,
    /// 固定本地化提示，不携带原始输入。
    error: Option<&'static str>,
    /// 头部图标提示门：手动添加弹层存在期间抑制提示，回到页面时恢复。
    tooltip_gate: TooltipGate,
    /// 粘贴区文本变化订阅，随实体存活。
    _paste_subscription: Subscription,
}

/// 头部图标工具提示的抑制门。
/// 手动添加打开编辑器时立即抑制，使按钮不再挂载 GPUI tooltip，
/// 由 GPUI 自动丢弃现有/待出现的提示；取消返回页面时恢复。
/// 使用 Cell 保持 `focus_paste(&self, ..)` 原有公开签名不变。
#[derive(Default)]
struct TooltipGate {
    suppressed: Cell<bool>,
}

impl TooltipGate {
    /// 进入抑制态；返回是否发生变化以决定是否通知重绘。
    fn suppress(&self) -> bool {
        !self.suppressed.replace(true)
    }

    /// 解除抑制；返回是否发生变化以决定是否通知重绘。
    fn restore(&self) -> bool {
        self.suppressed.replace(false)
    }

    /// 当前是否允许挂载图标提示。
    fn allowed(&self) -> bool {
        !self.suppressed.get()
    }
}

impl AddView {
    /// 创建添加页；自动聚焦多行粘贴区。
    pub fn new(
        vault: Arc<Vault>,
        theme: Theme,
        dark: bool,
        zh: bool,
        font_size: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let scale = font_size as f32 / FONT_SIZE;
        let paste = cx.new(|cx| PasteBox::new(zh, theme, dark, scale, cx));
        let paste_subscription = cx.observe(&paste, |this, paste, cx| {
            let revision = paste.read(cx).revision();
            if this.paste_revision != revision {
                this.paste_revision = revision;
                if this.tracker.is_active() {
                    this.cancel_scan();
                }
                this.error = None;
            }
            cx.notify();
        });
        let view = Self {
            vault,
            theme,
            dark,
            zh,
            scale,
            detail: None,
            list: ListState::new(0, ListAlignment::Top, px(80.)),
            list_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            done_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            cursor: 0,
            focus_pending: false,
            body_scroll: ScrollHandle::new(),
            paste,
            state: AddState::new(),
            tracker: ScanTracker::new(),
            paste_revision: 0,
            scan_task: None,
            image_request: Request::default(),
            write_request: Request::default(),
            error: None,
            tooltip_gate: TooltipGate::default(),
            _paste_subscription: paste_subscription,
        };
        view.focus_paste(window, cx);
        view
    }

    /// 恢复对应阶段焦点，避免将按键发送给不在界面上的粘贴框。
    pub fn focus_paste(&self, window: &mut Window, cx: &mut Context<Self>) {
        let restored = self.tooltip_gate.restore();
        let focus_handle = match self.state.phase {
            Phase::Paste => self.paste.read(cx).focus_handle(cx),
            Phase::Done => self.done_focus.clone(),
            Phase::Wizard => match &self.detail {
                Some(detail) => detail.inputs[0].read(cx).focus_handle(cx),
                None => self.list_focus.clone(),
            },
        };
        window.focus(&focus_handle, cx);
        if restored {
            cx.notify();
        }
    }

    /// 图片选择回交：取消不报错，选中后扫描，失败显示固定提示。
    pub fn image_selected(
        &mut self,
        generation: u64,
        result: Result<Option<PathBuf>, String>,
        cx: &mut Context<Self>,
    ) {
        // 非等待态（已返回、已取消或重复回交）直接忽略。
        if !self.image_request.accept(generation) {
            return;
        }
        match result {
            Ok(Some(path)) => self.start_scan(Source::Image(path), cx),
            Ok(None) => cx.notify(),
            Err(_) => {
                self.error = Some(Labels::new(self.zh).image_failed);
                cx.notify();
            }
        }
    }

    /// 批量写入回交：成功按 BatchStats 原始索引更新进度，失败保留待处理项可重试。
    pub fn batch_result(
        &mut self,
        generation: u64,
        result: Result<BatchStats, String>,
        vault: Arc<Vault>,
        cx: &mut Context<Self>,
    ) {
        if !self.write_request.accept(generation) || !self.state.is_submitting() {
            return;
        }
        match self.state.apply_batch_result(result) {
            BatchOutcome::Applied => {
                // 仅在保存成功后替换扫描所用的保管库快照。
                self.vault = vault;
                self.error = None;
                self.advance(cx);
            }
            BatchOutcome::Failed => {
                self.error = Some(Labels::new(self.zh).save_failed);
                self.focus_pending = true;
            }
            BatchOutcome::Ignored => {}
        }
        cx.notify();
    }

    /// 取消在途扫描并使其结果过期；不触发重绘，由调用方决定。
    pub fn cancel_scan(&mut self) {
        self.tracker.cancel_current();
        let _ = self.scan_task.take();
        self.image_request.pending = None;
    }

    /// 是否正在扫描、等待选图或提交。
    fn is_busy(&self) -> bool {
        self.tracker.is_active()
            || self.image_request.pending.is_some()
            || self.state.is_submitting()
    }

    /// 对外可读的忙碌状态：扫描、等待选图或提交中。
    pub fn busy(&self) -> bool {
        self.is_busy()
    }

    /// 读取页内交互保护条件：忙碌、粘贴区编辑/选区拖动与输入法组合。
    #[allow(dead_code)] // 供集成运行时读取，本树仅单测覆盖。
    pub fn interaction_guard(&self, window: &Window, cx: &App) -> InteractionGuard {
        let mut guard = if self.state.phase == Phase::Paste {
            self.paste.read(cx).interaction_guard(window)
        } else {
            InteractionGuard::default()
        };
        if let Some(detail) = &self.detail {
            for field in &detail.inputs {
                let flags = field.read(cx).interaction_guard(window);
                guard.composing |= flags.composing;
                guard.dragging |= flags.dragging;
                guard.editing |= flags.editing;
            }
        }
        guard.busy = self.busy();
        guard
    }

    /// 页面是否处于任一交互保护状态。
    #[allow(dead_code)] // 供集成运行时读取，本树仅单测覆盖。
    pub fn interaction_protected(&self, window: &Window, cx: &App) -> bool {
        self.interaction_guard(window, cx).protected()
    }

    /// 解析粘贴区文本：空文本或忙碌时忽略。
    fn parse_paste(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() || self.paste.read(cx).composing() {
            return;
        }
        let text = self.paste.read(cx).text().to_owned();
        if text.trim().is_empty() {
            return;
        }
        self.start_scan(Source::Text(text), cx);
    }

    /// 选择图片：只发出 ChooseImage，不自行打开对话框。
    fn choose_image(&mut self, cx: &mut Context<Self>) {
        if self.state.phase != Phase::Paste || self.image_request.pending.is_some() {
            return;
        }
        self.cancel_scan();
        self.error = None;
        let request = self.image_request.issue();
        cx.emit(AddEvent::ChooseImage(request));
        cx.notify();
    }

    /// 启动单次后台扫描：先取消旧任务并递增代次，前台弱引用凭代次丢弃过期结果。
    fn start_scan(&mut self, source: Source, cx: &mut Context<Self>) {
        if self.state.phase != Phase::Paste || self.image_request.pending.is_some() {
            return;
        }
        self.error = None;
        let (generation, cancel) = self.tracker.begin();
        self.paste_revision = self.paste.read(cx).revision();
        let vault = self.vault.clone();
        let background = cx
            .background_executor()
            .spawn(async move { scan::scan(source, &vault, &cancel) });
        let foreground = cx.spawn(async move |this, cx| {
            let result = background.await;
            let _ = this.update(cx, |view, cx| {
                view.finish_scan(generation, result, cx);
            });
        });
        // 替换旧任务时旧前台被丢弃；旧后台由取消标志尽快退出。
        self.scan_task = Some(foreground);
        cx.notify();
    }

    /// 扫描结束：代次不匹配直接丢弃，取消不报错，其余错误显示固定提示。
    fn finish_scan(
        &mut self,
        generation: u64,
        result: Result<ScanResult, String>,
        cx: &mut Context<Self>,
    ) {
        if !self.tracker.accept(generation) {
            return;
        }
        if self.paste_revision != self.paste.read(cx).revision() {
            cx.notify();
            return;
        }
        match result {
            Ok(scan_result) => {
                if scan_result.entries.is_empty() && scan_result.failed_lines.is_empty() {
                    // 没有任何有效内容与坏行：留在粘贴页提示重新输入。
                    self.error = Some(Labels::new(self.zh).nothing_valid);
                } else {
                    self.state.apply_scan_result(scan_result);
                    self.list
                        .reset_with_uniform_height(self.state.entries.len(), px(84. * self.scale));
                    self.advance(cx);
                    self.error = None;
                }
            }
            Err(code) => {
                if code == "cancelled" {
                    cx.notify();
                    return;
                }
                self.error = Some(scan_error_text(&code, self.zh));
            }
        }
        cx.notify();
    }

    /// 单加只提交正在核对的行；批量写入只取当前勾选且待处理的原索引。
    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() || !self.save_metadata(cx) {
            return;
        }
        let submission = if let Some(detail) = &self.detail {
            self.state.begin_single(detail.index)
        } else {
            self.state.begin_all()
        };
        let Some(tokens) = submission else { return };
        self.error = None;
        let request = self.write_request.issue();
        cx.emit(AddEvent::Submit(request, tokens));
        cx.notify();
    }

    fn skip(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.detail.as_ref().map(|detail| detail.index) else {
            return;
        };
        if self.state.skip(index) {
            self.error = None;
            self.advance(cx);
            cx.notify();
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let modifiers = &event.keystroke.modifiers;
        let composing = self.interaction_guard(window, cx).composing;
        if key == "escape" {
            match escape_action(self.state.is_submitting(), composing) {
                EscapeAction::Ignore => {}
                EscapeAction::Consume => cx.stop_propagation(),
                EscapeAction::Back => {
                    cx.stop_propagation();
                    if !event.is_held {
                        self.request_back(cx);
                    }
                }
            }
            return;
        }
        if composing || self.state.is_submitting() {
            return;
        }
        if key == "tab" {
            cx.stop_propagation();
            if modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            if self.state.phase == Phase::Paste {
                if self.paste.read(cx).focus_handle(cx).is_focused(window) {
                    self.body_scroll.scroll_to_item(2);
                } else {
                    self.body_scroll.scroll_to_item(0);
                }
            } else if let Some(detail) = &self.detail {
                if let Some(i) = detail
                    .inputs
                    .iter()
                    .position(|input| input.read(cx).focus_handle(cx).is_focused(window))
                {
                    self.body_scroll.scroll_to_item(i + 1);
                }
            }
        } else if key == "enter"
            && modifiers.control
            && !modifiers.shift
            && !modifiers.alt
            && self.state.phase == Phase::Paste
        {
            cx.stop_propagation();
            if !event.is_held {
                self.parse_paste(cx);
            }
        } else if self.list_focus.is_focused(window) && !modifiers.modified() {
            self.review_key(key, event.is_held, cx);
        }
    }

    /// 返回优先结束识别或回到候选列表，重新粘贴时保留输入供修正坏行。
    fn request_back(&mut self, cx: &mut Context<Self>) {
        if self.state.is_submitting() || self.image_request.pending.is_some() {
            return;
        }
        if self.tracker.is_active() {
            self.cancel_scan();
            self.focus_pending = true;
        } else if self.state.phase == Phase::Wizard {
            if self.detail.is_some() && self.state.entries.len() > 1 {
                self.return_to_review(cx);
            } else {
                self.repaste(cx);
            }
        } else {
            self.cancel_scan();
            self.paste.update(cx, |paste, cx| paste.clear(cx));
            cx.emit(AddEvent::Back);
        }
        cx.notify();
    }

    fn repaste(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.state.reset();
        self.error = None;
        self.detail = None;
        self.body_scroll = ScrollHandle::new();
        self.focus_pending = true;
        cx.notify();
    }

    fn request_manual(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() || self.state.phase != Phase::Paste {
            return;
        }
        if self.tooltip_gate.suppress() {
            cx.notify();
        }
        cx.emit(AddEvent::Manual);
    }

    fn text(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.zh {
            zh
        } else {
            en
        }
    }

    fn hint_color(&self) -> u32 {
        if self.theme.high_contrast() {
            self.theme.text
        } else {
            panel_muted_color(self.dark)
        }
    }

    fn note(&self, text: impl Into<String>, error: bool) -> Div {
        let color = if error && !self.theme.high_contrast() {
            danger_color(self.dark)
        } else {
            self.hint_color()
        };
        div()
            .flex_none()
            .w_full()
            .whitespace_normal()
            .text_size(px(HINT_SIZE * self.scale))
            .line_height(px(17. * self.scale))
            .text_color(rgba(color))
            .child(text.into())
    }

    fn render_header(&self, labels: &Labels, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let dark = self.dark;
        let font = FONT_SIZE * self.scale;
        let hint = labels.back;
        let title = match self.state.phase {
            Phase::Paste => labels.title,
            Phase::Wizard => self.text("核对账户", "Review accounts"),
            Phase::Done => self.text("添加结果", "Results"),
        };
        let back = div()
            .id("add-back")
            .occlude()
            .flex_none()
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .font_family(ICON_FONT_FAMILY)
            .text_size(px(font))
            .border_1()
            .border_color(rgba(0))
            .child("\u{e72b}")
            .when(!self.state.is_submitting(), |button| {
                button
                    .tab_index(0)
                    .focus_visible(|style| style.border_color(rgba(theme.accent)))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |style| style.bg(rgba(button_hover_bg(dark))))
                    .when(self.tooltip_gate.allowed(), |b| {
                        b.tooltip(move |_window, cx| {
                            tooltip::scaled_view(hint, theme, dark, font, cx)
                        })
                        .tooltip_show_delay(tooltip::delay())
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.request_back(cx)))
            });
        div()
            .flex_none()
            .h(px((52. * self.scale).max(44.)))
            .w_full()
            .px(px(INSET))
            .flex()
            .items_center()
            .gap(px(GAP))
            .child(back)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(16. * self.scale))
                    .line_height(px(22. * self.scale))
                    .font_weight(FontWeight::BOLD)
                    .child(title),
            )
            .when(self.state.phase == Phase::Paste, |bar| {
                bar.child(self.button(
                    "add-manual",
                    labels.manual,
                    false,
                    self.is_busy(),
                    cx,
                    Self::request_manual,
                ))
            })
    }

    fn card(&self, padding: f32, gap: f32) -> Div {
        let theme = self.theme;
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .p(px(padding))
            .gap(px(gap))
            .rounded(px(INSET))
            .bg(rgba(theme.card))
            .when(theme.high_contrast(), |card| {
                card.border_1().border_color(rgba(theme.text))
            })
    }

    fn render_paste(&self, labels: &Labels, window: &Window, cx: &mut Context<Self>) -> Div {
        let empty = self.paste.read(cx).text().trim().is_empty();
        let choosing = self.image_request.pending.is_some();
        let busy = self.is_busy();
        let scale = self.scale;
        let theme = self.theme;
        let short =
            super::controls::paste::short_viewport(window.viewport_size().height.as_f32(), scale);
        let tight = short && scale < 1.;
        let pad = if short { GAP } else { 16. * scale };
        let gap = if tight {
            4.
        } else if short {
            GAP
        } else {
            INSET * scale
        };
        let accent = if theme.high_contrast() {
            theme.text
        } else {
            theme.accent
        };
        let title = |label: &'static str| {
            div()
                .flex_none()
                .font_weight(FontWeight::BOLD)
                .text_size(px(14. * scale))
                .line_height(px(20. * scale))
                .child(label)
        };

        let quick = self
            .card(pad, gap)
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(INSET))
                    .child(scan_mark(theme, if short { scale * 0.85 } else { scale }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(if short { 0. } else { 4. }))
                            .child(title(labels.scan_section))
                            .child(self.note(labels.scan_tip, false)),
                    ),
            )
            .child(
                self.button(
                    "add-clipboard",
                    labels.clipboard,
                    empty,
                    choosing,
                    cx,
                    |this, cx| this.start_scan(Source::Clipboard, cx),
                )
                .w_full(),
            )
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .flex()
                    .gap(px(GAP))
                    .child(
                        div().flex_1().min_w_0().child(
                            self.button(
                                "add-image",
                                labels.image,
                                false,
                                choosing,
                                cx,
                                Self::choose_image,
                            )
                            .w_full(),
                        ),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            self.button(
                                "add-screen",
                                labels.screen,
                                false,
                                choosing,
                                cx,
                                |this, cx| this.start_scan(Source::Screen, cx),
                            )
                            .w_full(),
                        ),
                    ),
            );

        let shortcut = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .px(px(6.))
            .py(px(2.))
            .rounded(px(6.))
            .bg(rgba(theme.input))
            .when(theme.high_contrast(), |chip| {
                chip.border_1().border_color(rgba(theme.text))
            })
            .text_size(px(11. * scale))
            .line_height(px(16. * scale))
            .text_color(rgba(self.hint_color()))
            .child("Ctrl + Enter");
        let paste = self
            .card(pad, gap)
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(GAP))
                    .child(glyph("\u{e72e}", 15. * scale).text_color(rgba(accent)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(title(self.text("粘贴密钥或链接", "Paste keys or links"))),
                    )
                    .child(shortcut),
            )
            .when(!short, |area| {
                area.child(self.note(
                    self.text(
                        "支持 Base32、验证器链接和 Google 迁移链接",
                        "Supports Base32 keys, authenticator links and Google migration links.",
                    ),
                    false,
                ))
            })
            .child(div().flex_none().w_full().child(self.paste.clone()));

        let line = || {
            div().h(px(1.)).flex_1().bg(rgba(if theme.high_contrast() {
                theme.text
            } else {
                track_color(self.dark)
            }))
        };
        // 分隔行在短窗口中高度归零，保持两个 Tab 滚动目标的索引一致。
        let split = div()
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .gap(px(INSET))
            .when(!short, |row| {
                row.child(line())
                    .child(
                        div()
                            .text_size(px(12. * scale))
                            .text_color(rgba(self.hint_color()))
                            .child(self.text("或", "or")),
                    )
                    .child(line())
            });
        let body = self
            .body_container("add-paste")
            .py(px(if short { 0. } else { GAP }))
            .gap(px(if tight {
                2.
            } else if short {
                4.
            } else {
                gap
            }))
            .child(quick)
            .child(split)
            .child(paste);
        let mut footer = Self::footer().when(tight, |area| area.py(px(6.)));
        if busy {
            let message = if choosing {
                labels.choosing
            } else {
                labels.scanning
            };
            footer = footer.child(self.note(message, false)).child(
                self.button(
                    "add-cancel",
                    self.text("取消", "Cancel"),
                    false,
                    choosing,
                    cx,
                    |this, cx| {
                        this.cancel_scan();
                        this.focus_pending = true;
                        cx.notify();
                    },
                )
                .w_full(),
            );
        } else {
            if let Some(error) = self.error {
                footer = footer.child(self.note(error, true));
            }
            footer = footer.child(
                self.button(
                    "add-parse",
                    labels.parse,
                    true,
                    empty,
                    cx,
                    Self::parse_paste,
                )
                .w_full(),
            );
        }
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(body)
            .child(footer)
    }

    fn body_container(&self, id: &'static str) -> Stateful<Div> {
        div()
            .id(id)
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(INSET))
            .py(px(GAP))
            .flex()
            .flex_col()
            .gap(px(GAP))
            .overflow_y_scroll()
            .track_scroll(&self.body_scroll)
    }

    fn footer() -> Div {
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .p(px(INSET))
    }

    fn button(
        &self,
        id: &'static str,
        label: impl Into<String>,
        primary: bool,
        disabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let dark = self.dark;
        let contrast = theme.high_contrast();
        let link = matches!(
            id,
            "add-manual" | "add-correct" | "add-select-all" | "add-all"
        );
        let icon = match id {
            "add-manual" => Some("\u{e70f}"),
            "add-clipboard" => Some("\u{e77f}"),
            "add-image" => Some("\u{e91b}"),
            "add-screen" => Some("\u{e740}"),
            "add-parse" => Some("\u{e721}"),
            "add-selected" | "add-one" => Some("\u{e710}"),
            "add-done" => Some("\u{e73e}"),
            _ => None,
        };
        let (background, foreground, border) = if disabled && contrast {
            (theme.input, theme.text, theme.text)
        } else if disabled {
            (
                disabled_bg_color(dark),
                muted_color(dark),
                disabled_border_color(dark),
            )
        } else if link && !contrast {
            (
                if id == "add-manual" {
                    mix(theme.panel, theme.accent, 0.08)
                } else {
                    0
                },
                theme.accent,
                0,
            )
        } else if primary {
            let accent = filled_accent(theme, dark);
            (
                accent,
                if contrast { theme.card } else { 0xffff_ffff },
                accent,
            )
        } else {
            (
                theme.card,
                theme.text,
                if contrast {
                    theme.text
                } else {
                    button_border_color(dark)
                },
            )
        };
        // 粘贴后主操作从扫描切换到解析，保持粘贴框和插入点不跳动。
        let height: f32 = if primary || id == "add-clipboard" {
            36.
        } else {
            32.
        };
        let button = div()
            .id(id)
            .occlude()
            .flex_none()
            .min_w_0()
            .min_h(px((height * self.scale).max(32.)))
            .px(px(if link && id != "add-manual" { 4. } else { GAP }))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6. * self.scale))
            .rounded(px(8.))
            .bg(rgba(background))
            .border_1()
            .border_color(rgba(border))
            .text_size(px(FONT_SIZE * self.scale))
            .font_weight(if primary && !disabled {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(rgba(foreground))
            .when_some(icon, |b, symbol| b.child(glyph(symbol, 14. * self.scale)))
            .child(
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .text_center()
                    .child(label.into()),
            );
        if disabled {
            return button.cursor(CursorStyle::Arrow);
        }
        let outline = if primary { foreground } else { theme.accent };
        button
            .tab_index(0)
            .focus_visible(move |style| style.border_2().border_color(rgba(outline)))
            .cursor(CursorStyle::PointingHand)
            .when(primary, |b| b.hover(|style| style.opacity(0.92)))
            .when(!primary && !contrast, |b| {
                b.hover(move |style| style.bg(rgba(button_hover_bg(dark))))
            })
            .active(|style| style.opacity(0.88))
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
    }
}

impl EventEmitter<AddEvent> for AddView {}

impl Render for AddView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_pending) {
            cx.defer_in(window, |this, window, cx| this.focus_paste(window, cx));
        }
        let labels = Labels::new(self.zh);
        let header = self.render_header(&labels, cx);
        let body = match self.state.phase {
            Phase::Paste => self.render_paste(&labels, window, cx),
            Phase::Wizard if self.detail.is_some() => self.render_detail(&labels, window, cx),
            Phase::Wizard | Phase::Done => self.render_review(&labels, window, cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .tab_group()
            .font_family(TEXT_FONT_FAMILY)
            .text_size(px(FONT_SIZE * self.scale))
            .line_height(px(19. * self.scale))
            .text_color(rgba(self.theme.text))
            .bg(rgba(self.theme.panel))
            .rounded(px(INSET))
            .overflow_hidden()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(header)
            .child(body)
    }
}

impl Drop for AddView {
    fn drop(&mut self) {
        // 实体销毁时置取消标志，使仍在后台运行的扫描尽快退出。
        self.tracker.cancel_current();
    }
}

/// 界面文案集合，按 zh 切换中英文。
struct Labels {
    title: &'static str,
    back: &'static str,
    manual: &'static str,
    parse: &'static str,
    clipboard: &'static str,
    image: &'static str,
    screen: &'static str,
    scan_section: &'static str,
    scan_tip: &'static str,
    skip: &'static str,
    add: &'static str,
    add_all: &'static str,
    done: &'static str,
    repaste: &'static str,
    scanning: &'static str,
    choosing: &'static str,
    saving: &'static str,
    added: &'static str,
    skipped: &'static str,
    duplicate: &'static str,
    failed: &'static str,
    nothing_valid: &'static str,
    save_failed: &'static str,
    image_failed: &'static str,
}

impl Labels {
    fn new(zh: bool) -> Self {
        if zh {
            Labels {
                title: "添加账户",
                back: "返回",
                manual: "手动输入",
                parse: "解析",
                clipboard: "扫描剪贴板",
                image: "选择图片",
                screen: "全屏识别",
                scan_section: "快速识别",
                scan_tip: "Win+Shift+S 截取二维码后扫描",
                skip: "跳过",
                add: "添加",
                add_all: "全部添加",
                done: "完成",
                repaste: "重新粘贴",
                scanning: "正在识别…",
                choosing: "正在选择图片…",
                saving: "正在保存…",
                added: "新增",
                skipped: "跳过",
                duplicate: "重复",
                failed: "失败",
                nothing_valid: "未识别到有效内容",
                save_failed: "保存失败，请重试",
                image_failed: "图片选择失败，请重试",
            }
        } else {
            Labels {
                title: "Add Account",
                back: "Back",
                manual: "Manual entry",
                parse: "Parse",
                clipboard: "Scan clipboard",
                image: "Choose image",
                screen: "Scan screen",
                scan_section: "Quick scan",
                scan_tip: "Snip a QR code with Win+Shift+S",
                skip: "Skip",
                add: "Add",
                add_all: "Add All",
                done: "Done",
                repaste: "Paste Again",
                scanning: "Scanning…",
                choosing: "Choosing image…",
                saving: "Saving…",
                added: "Added",
                skipped: "Skipped",
                duplicate: "Duplicate",
                failed: "Failed",
                nothing_valid: "No valid content recognized",
                save_failed: "Save failed, please try again",
                image_failed: "Could not choose the image, please try again",
            }
        }
    }
}

/// Esc 键在添加页的处置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EscapeAction {
    /// 输入法组合态：不拦截也不返回。
    Ignore,
    /// 提交中：拦截但不返回。
    Consume,
    /// 取消在途扫描并返回列表。
    Back,
}

/// 按提交锁与输入法组合态决定 Esc 行为。
fn escape_action(submitting: bool, composing: bool) -> EscapeAction {
    if composing {
        EscapeAction::Ignore
    } else if submitting {
        EscapeAction::Consume
    } else {
        EscapeAction::Back
    }
}

/// 向导阶段。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// 粘贴与扫描。
    Paste,
    /// 逐条确认与全部添加。
    Wizard,
    /// 结束计数。
    Done,
}

/// 解析条目：仅保留展示与提交所需字段，不含密钥展示路径。
struct Entry {
    token: Token,
    source: String,
    checked: bool,
    duplicate_of: Option<usize>,
    in_vault: bool,
}

/// 同一轮写入中，回执按提交顺序返回；取消勾选的项目仅在提交成功后记为跳过。
struct Submission {
    indices: Vec<usize>,
    finish_selection: bool,
}

/// 提交结果对向导的处理结论。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BatchOutcome {
    /// 已按 BatchStats 原始索引更新状态。
    Applied,
    /// 提交失败：保留待处理项可重试。
    Failed,
    /// 当前不处于提交态，忽略过期回调。
    Ignored,
}

/// 结束页计数；失败包含解析坏行与批量失败条目。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Counts {
    added: usize,
    skipped: usize,
    duplicate: usize,
    failed: usize,
}

/// 添加向导的纯状态机，便于脱离窗口测试。
struct AddState {
    phase: Phase,
    entries: Vec<Entry>,
    /// 解析失败行的原始 1 起始行号。
    failed_lines: Vec<usize>,
    /// 以下五个列表均保存 entries 中的原始下标，互相不重叠。
    pending: Vec<usize>,
    added: Vec<usize>,
    skipped: Vec<usize>,
    duplicates: Vec<usize>,
    failed: Vec<usize>,
    /// 进入向导时的待处理总数，作为进度分母。
    wizard_total: usize,
    /// 提交中：本次提交的 entries 下标，按提交列表顺序排列。
    submitting: Option<Submission>,
}

impl AddState {
    fn new() -> Self {
        Self {
            phase: Phase::Paste,
            entries: Vec::new(),
            failed_lines: Vec::new(),
            pending: Vec::new(),
            added: Vec::new(),
            skipped: Vec::new(),
            duplicates: Vec::new(),
            failed: Vec::new(),
            wizard_total: 0,
            submitting: None,
        }
    }

    /// 清空本轮全部状态，回到粘贴页。
    fn reset(&mut self) {
        *self = Self::new();
    }

    fn is_submitting(&self) -> bool {
        self.submitting.is_some()
    }

    /// 应用一次扫描结果：保留来源与坏行原行号；输入内重复（含 Some(0)）与库内重复仅记重复。
    fn apply_scan_result(&mut self, result: ScanResult) {
        self.reset();
        let ScanResult {
            entries,
            failed_lines,
            vault_duplicates,
        } = result;
        self.failed_lines = failed_lines;
        for (index, parsed) in entries.into_iter().enumerate() {
            let vault_duplicate = vault_duplicates.get(index).copied().unwrap_or(false);
            let duplicate = parsed.duplicate_of.is_some() || vault_duplicate;
            self.entries.push(Entry {
                token: parsed.token,
                source: parsed.source,
                checked: !duplicate,
                duplicate_of: parsed.duplicate_of,
                in_vault: vault_duplicate,
            });
            if duplicate {
                self.duplicates.push(index);
            } else {
                self.pending.push(index);
            }
        }
        self.wizard_total = self.pending.len();
        self.phase = if self.pending.is_empty() {
            Phase::Done
        } else {
            Phase::Wizard
        };
    }

    /// 当前待处理条目（向导第一条）。
    fn current(&self) -> Option<usize> {
        self.pending.first().copied()
    }

    /// 向导进度：当前序号 1 起始与进入向导时的总数。
    fn progress(&self) -> Option<(usize, usize)> {
        if self.phase != Phase::Wizard || self.pending.is_empty() {
            return None;
        }
        let decided = self.wizard_total.saturating_sub(self.pending.len());
        Some((decided + 1, self.wizard_total))
    }

    fn editable(&self, index: usize) -> bool {
        self.phase == Phase::Wizard
            && !self.is_submitting()
            && self.pending.binary_search(&index).is_ok()
    }

    fn checked_count(&self) -> usize {
        self.pending
            .iter()
            .filter(|&&i| self.entries[i].checked)
            .count()
    }

    fn toggle(&mut self, index: usize) {
        if self.editable(index) {
            self.entries[index].checked = !self.entries[index].checked;
        }
    }

    fn select_all(&mut self) {
        if self.is_submitting() {
            return;
        }
        let check = self.checked_count() < self.pending.len();
        for &index in &self.pending {
            self.entries[index].checked = check;
        }
    }

    /// 单加仅提交当前核对的原始行，允许从任意尚未处理的行开始。
    fn begin_single(&mut self, index: usize) -> Option<Vec<Token>> {
        self.begin_submit(Some(index))
    }

    /// 多项提交只包含待处理项中明确勾选的账户。
    fn begin_all(&mut self) -> Option<Vec<Token>> {
        self.begin_submit(None)
    }

    fn begin_submit(&mut self, single: Option<usize>) -> Option<Vec<Token>> {
        if self.is_submitting() || self.phase != Phase::Wizard || self.pending.is_empty() {
            return None;
        }
        let indices: Vec<usize> = if let Some(index) = single {
            if !self.editable(index) {
                return None;
            }
            vec![index]
        } else {
            self.pending
                .iter()
                .copied()
                .filter(|&i| self.entries[i].checked)
                .collect()
        };
        if indices.is_empty() {
            return None;
        }
        let tokens = indices
            .iter()
            .map(|&index| self.entries[index].token.clone())
            .collect();
        self.submitting = Some(Submission {
            indices,
            finish_selection: single.is_none(),
        });
        Some(tokens)
    }

    /// 应用批量结果：BatchStats 索引相对本次提交列表，映射回 entries 原始下标。
    fn apply_batch_result(&mut self, result: Result<BatchStats, String>) -> BatchOutcome {
        let Some(Submission {
            indices,
            finish_selection,
        }) = self.submitting.take()
        else {
            return BatchOutcome::Ignored;
        };
        let stats = match result {
            Ok(stats) => stats,
            // 失败不改变任何条目去向，未处理项保留可重试。
            Err(_) => return BatchOutcome::Failed,
        };
        // 提交期间 pending 不变。只扫描一次待处理列表，重复回报保留首次分类。
        let mut decided = vec![false; self.entries.len()];
        for (reported, target) in [
            (stats.added, &mut self.added),
            (stats.duplicates, &mut self.duplicates),
            (stats.failed, &mut self.failed),
        ] {
            for index in reported {
                if let Some(&entry) = indices.get(index) {
                    if !decided[entry] {
                        decided[entry] = true;
                        self.entries[entry].checked = false;
                        target.push(entry);
                    }
                }
            }
        }
        self.pending.retain(|&index| !decided[index]);
        // 对缺少回执的项目保持待处理状态，不计为成功或跳过。
        if finish_selection {
            self.pending.retain(|&index| {
                if self.entries[index].checked {
                    true
                } else {
                    self.skipped.push(index);
                    false
                }
            });
        }
        if self.pending.is_empty() {
            self.phase = Phase::Done;
        }
        BatchOutcome::Applied
    }

    /// 跳过当前待处理项；提交期间拒绝。
    fn skip(&mut self, index: usize) -> bool {
        if !self.editable(index) {
            return false;
        }
        self.entries[index].checked = false;
        self.pending.retain(|&i| i != index);
        self.skipped.push(index);
        if self.pending.is_empty() {
            self.phase = Phase::Done;
        }
        true
    }

    fn retry_failed(&mut self) {
        if self.phase != Phase::Done || self.failed.is_empty() {
            return;
        }
        self.pending = std::mem::take(&mut self.failed);
        self.pending.sort_unstable();
        for &index in &self.pending {
            self.entries[index].checked = true;
        }
        self.wizard_total = self.pending.len();
        self.phase = Phase::Wizard;
    }

    /// 全重复或全坏行（没有任何新增或跳过）时允许重新粘贴。
    fn can_repaste(&self) -> bool {
        self.phase == Phase::Done && self.added.is_empty() && self.skipped.is_empty()
    }

    /// 结束页统计；失败包含解析坏行与批量失败条目。
    fn counts(&self) -> Counts {
        Counts {
            added: self.added.len(),
            skipped: self.skipped.len(),
            duplicate: self.duplicates.len(),
            failed: self.failed.len() + self.failed_lines.len(),
        }
    }
}

/// 扫描代次与取消标志：旧代次结果一律作废。
struct ScanTracker {
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
}

impl ScanTracker {
    fn new() -> Self {
        Self {
            generation: 0,
            cancel: None,
        }
    }

    /// 开始新一轮扫描：先取消上一轮，再返回新代次与新取消标志。
    fn begin(&mut self) -> (u64, Arc<AtomicBool>) {
        if let Some(previous) = self.cancel.take() {
            previous.store(true, Ordering::Relaxed);
        }
        self.generation = self.generation.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        (self.generation, cancel)
    }

    /// 取消在途扫描并递增代次，使旧结果失效。
    fn cancel_current(&mut self) {
        if let Some(previous) = self.cancel.take() {
            previous.store(true, Ordering::Relaxed);
        }
        self.generation = self.generation.wrapping_add(1);
    }

    /// 当前是否有在途扫描。
    fn is_active(&self) -> bool {
        self.cancel.is_some()
    }

    /// 仅当代次匹配且仍在途时接受结果。
    fn accept(&mut self, generation: u64) -> bool {
        if generation == self.generation && self.cancel.is_some() {
            self.cancel = None;
            true
        } else {
            false
        }
    }
}

/// 清理展示字段中的换行并去除首尾空白；不改变原始 Token。
fn clean_field(value: &str) -> String {
    value.replace(['\n', '\r'], "").trim().to_owned()
}

/// 坏行提示：只列原始行号，不回显原始输入。
fn failed_lines_text(lines: &[usize], zh: bool) -> String {
    let numbers = lines
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join(if zh { "、" } else { ", " });
    if zh {
        format!("{} 行无法解析：第 {} 行", lines.len(), numbers)
    } else {
        format!(
            "{} line(s) could not be parsed: line {}",
            lines.len(),
            numbers
        )
    }
}

/// 扫描错误码到固定中英文提示的映射；未知错误码不回显内容。
fn scan_error_text(code: &str, zh: bool) -> &'static str {
    match (code, zh) {
        ("text_too_large", true) => "粘贴内容超过 1 MiB 上限",
        ("text_too_large", false) => "Pasted text exceeds the 1 MiB limit",
        ("too_many_lines", true) => "粘贴内容超过 4096 行上限",
        ("too_many_lines", false) => "Pasted text exceeds the 4096-line limit",
        ("too_many_accounts", true) => "一次最多识别 4096 个账户，请分批粘贴",
        ("too_many_accounts", false) => "Split the input into batches of up to 4096 accounts",
        ("clipboard_unavailable", true) => "无法读取剪贴板",
        ("clipboard_unavailable", false) => "Clipboard is unavailable",
        ("clipboard_empty", true) => "剪贴板中没有可识别的内容",
        ("clipboard_empty", false) => "Clipboard has no content to scan",
        ("file_read_failed", true) => "读取失败，请重新选择图片",
        ("file_read_failed", false) => "Read failed. Choose another image",
        ("file_too_large", true) => "图片文件超过 32 MiB 上限",
        ("file_too_large", false) => "Image file exceeds the 32 MiB limit",
        ("image_format_unsupported", true) => "不支持的图片格式",
        ("image_format_unsupported", false) => "Unsupported image format",
        ("image_decode_failed", true) => "图片解码失败，请重新选择图片",
        ("image_decode_failed", false) => "Decoding failed. Choose another image",
        ("image_too_large", true) => "图片尺寸超过上限",
        ("image_too_large", false) => "Image dimensions exceed the limit",
        ("qr_not_found", true) => "未识别到二维码，请截取完整二维码后重试",
        ("qr_not_found", false) => "No QR code detected. Capture the entire code and try again",
        ("screen_unavailable", true) => "无法捕获屏幕",
        ("screen_unavailable", false) => "Screen capture is unavailable",
        (_, true) => "识别失败，请重试",
        (_, false) => "Scan failed, please try again",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::contrast_ratio;
    use keyden_core::import_export::ParsedEntry;
    use std::sync::atomic::Ordering;

    /// 构造合成解析条目；secret 使用公开测试常量，不涉及真实数据。
    fn parsed(
        issuer: &str,
        account: &str,
        secret: &str,
        source: &str,
        duplicate_of: Option<usize>,
    ) -> ParsedEntry {
        ParsedEntry {
            token: Token::new(issuer, account, "", secret),
            source: source.to_owned(),
            duplicate_of,
        }
    }

    fn scan_result(
        entries: Vec<ParsedEntry>,
        failed_lines: Vec<usize>,
        vault_duplicates: Vec<bool>,
    ) -> ScanResult {
        ScanResult {
            entries,
            failed_lines,
            vault_duplicates,
        }
    }

    fn stats(added: Vec<usize>, duplicates: Vec<usize>, failed: Vec<usize>) -> BatchStats {
        BatchStats {
            added,
            duplicates,
            failed,
        }
    }

    #[test]
    fn labels_switch_between_chinese_and_english() {
        let zh = Labels::new(true);
        let en = Labels::new(false);
        assert_eq!(zh.title, "添加账户");
        assert_eq!(en.title, "Add Account");
        assert_eq!(zh.parse, "解析");
        assert_eq!(en.parse, "Parse");
        assert_eq!(zh.clipboard, "扫描剪贴板");
        assert_eq!(en.clipboard, "Scan clipboard");
        assert_eq!(zh.image, "选择图片");
        assert_eq!(en.image, "Choose image");
        assert_eq!(zh.screen, "全屏识别");
        assert_eq!(en.screen, "Scan screen");
        assert_eq!(zh.scan_section, "快速识别");
        assert_eq!(en.scan_section, "Quick scan");
        assert_ne!(zh.scan_section, en.scan_section);
        assert_eq!(zh.skip, "跳过");
        assert_eq!(en.skip, "Skip");
        assert_eq!(zh.add, "添加");
        assert_eq!(en.add, "Add");
        assert_eq!(zh.add_all, "全部添加");
        assert_eq!(en.add_all, "Add All");
        assert_eq!(zh.done, "完成");
        assert_eq!(en.done, "Done");
        assert_eq!(zh.repaste, "重新粘贴");
        assert_eq!(en.repaste, "Paste Again");
        assert_eq!(zh.nothing_valid, "未识别到有效内容");
        assert_eq!(en.nothing_valid, "No valid content recognized");
        assert_eq!(zh.scan_tip, "Win+Shift+S 截取二维码后扫描");
        assert_eq!(en.scan_tip, "Snip a QR code with Win+Shift+S");
    }

    #[test]
    fn disabled_primary_and_secondary_buttons_keep_contrast() {
        for dark in [false, true] {
            let theme = crate::ui::theme::palette(dark, false);
            let disabled = contrast_ratio(disabled_bg_color(dark), muted_color(dark));
            assert!(disabled >= 4.5, "dark={dark} disabled={disabled}");
            let primary = contrast_ratio(filled_accent(theme, dark), 0xffff_ffff);
            assert!(primary >= 4.5, "dark={dark} primary={primary}");
            let secondary = contrast_ratio(theme.card | 0xff, theme.text);
            assert!(secondary >= 4.5, "dark={dark} secondary={secondary}");
            let error = contrast_ratio(theme.panel | 0xff, danger_color(dark));
            assert!(error >= 4.5, "dark={dark} error={error}");
        }
    }

    #[test]
    fn scan_error_texts_are_fixed_and_bilingual() {
        let codes = [
            "text_too_large",
            "too_many_lines",
            "too_many_accounts",
            "clipboard_unavailable",
            "clipboard_empty",
            "file_read_failed",
            "file_too_large",
            "image_format_unsupported",
            "image_decode_failed",
            "image_too_large",
            "qr_not_found",
            "screen_unavailable",
        ];
        for code in codes {
            assert_ne!(
                scan_error_text(code, true),
                scan_error_text(code, false),
                "{code} 应有中英文两种固定提示"
            );
        }
        assert_eq!(
            scan_error_text("qr_not_found", true),
            "未识别到二维码，请截取完整二维码后重试"
        );
        assert_eq!(
            scan_error_text("qr_not_found", false),
            "No QR code detected. Capture the entire code and try again"
        );
        assert_eq!(scan_error_text("unknown", true), "识别失败，请重试");
        assert_eq!(
            scan_error_text("unknown", false),
            "Scan failed, please try again"
        );
        // 未知错误码即使包含 otpauth 文本也只返回固定文案，不回显原始输入。
        assert_eq!(
            scan_error_text("otpauth://totp/A:a?secret=JBSWY3DP", true),
            "识别失败，请重试"
        );
    }

    #[test]
    fn duplicate_or_invalid_input_has_no_submittable_rows_even_after_select_all() {
        let mut vault = Vault::new();
        let secret = keyden_core::base32::encode(b"existing-account");
        vault
            .add_token(Token::new("Issuer", "existing", "", &secret))
            .unwrap();
        let mut state = AddState::new();
        for (text, bad, duplicates) in [
            (format!("{secret}\n{secret}"), vec![], 2),
            ("not valid!\n\notpauth://bad".into(), vec![1, 3], 0),
            (format!("{secret}\ninvalid!"), vec![2], 1),
        ] {
            let result = scan::scan(Source::Text(text), &vault, &AtomicBool::new(false)).unwrap();
            state.apply_scan_result(result);
            assert_eq!(state.phase, Phase::Done);
            assert_eq!(state.failed_lines, bad);
            assert_eq!(state.duplicates.len(), duplicates);
            assert!(state.can_repaste());
            state.retry_failed();
            state.select_all();
            state.toggle(0);
            assert_eq!(state.checked_count(), 0);
            assert!(!state.skip(0));
            assert!(state.begin_single(0).is_none());
            assert!(state.begin_all().is_none());
            assert!(state.entries.iter().all(|entry| !entry.checked));
        }
    }

    #[test]
    fn selected_submission_retains_original_indices_through_save_failure_and_retry() {
        let mut state = AddState::new();
        state.apply_scan_result(scan_result(
            (0..6)
                .map(|i: usize| {
                    parsed(
                        "Fixture",
                        &i.to_string(),
                        &keyden_core::base32::encode(&i.to_le_bytes()),
                        "migration",
                        (i == 1).then_some(0),
                    )
                })
                .collect(),
            vec![7],
            vec![false, false, true, false, false, false],
        ));
        assert_eq!(state.checked_count(), 4);
        state.toggle(1);
        state.toggle(2);
        assert!(!state.entries[1].checked && !state.entries[2].checked);
        assert_eq!(state.entries[1].duplicate_of, Some(0));
        assert!(state.entries[2].in_vault);
        state.select_all();
        assert_eq!(state.checked_count(), 0);
        assert!(state.begin_all().is_none());
        state.select_all();
        state.toggle(3);
        state.entries[5].token.label = "Work".to_owned();
        let first = state.begin_all().unwrap();
        assert_eq!(
            first.iter().map(|t| t.account.as_str()).collect::<Vec<_>>(),
            ["0", "4", "5"]
        );
        state.toggle(5);
        state.select_all();
        assert!(!state.skip(4));
        assert_eq!(
            state.apply_batch_result(Err("save failed".into())),
            BatchOutcome::Failed
        );
        assert_eq!(state.checked_count(), 3);
        assert!(state.skipped.is_empty());
        let retry = state.begin_all().unwrap();
        assert!(retry == first);
        state.apply_batch_result(Ok(stats(vec![1], vec![0], vec![2])));
        assert_eq!(state.phase, Phase::Done);
        assert_eq!(state.added, [4]);
        assert_eq!(state.duplicates, [1, 2, 0]);
        assert_eq!(state.skipped, [3]);
        assert_eq!(state.failed, [5]);
        state.retry_failed();
        assert_eq!(state.pending, [5]);
        let retry = state.begin_all().unwrap();
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].label, "Work");
        state.apply_batch_result(Ok(stats(vec![0], vec![], vec![])));
        assert_eq!(state.added, [4, 5]);
        assert_eq!(state.failed_lines, [7]);
        assert_eq!(state.counts().failed, 1);
    }

    #[test]
    fn direct_row_edit_and_skip_do_not_retarget_first_pending() {
        let mut state = AddState::new();
        state.apply_scan_result(scan_result(
            vec![
                parsed("A", "first", "JBSWY3DP", "secret", None),
                parsed("B", "second", "MFRGGZDF", "otpauth", None),
                parsed("C", "third", "NBSWY3DP", "migration", None),
            ],
            vec![],
            vec![false; 3],
        ));
        assert_eq!(state.begin_single(2).unwrap()[0].account, "third");
        state.apply_batch_result(Ok(stats(vec![0], vec![], vec![])));
        assert!(state.skip(1));
        assert_eq!(state.added, [2]);
        assert_eq!(state.skipped, [1]);
        assert!(!state.skip(1));
        assert!(state.begin_single(2).is_none());
        assert_eq!(state.begin_all().unwrap()[0].account, "first");
    }

    #[test]
    fn receipt_ids_ignore_cancelled_superseded_and_repeated_callbacks() {
        let mut request = Request::default();
        let cancelled = request.issue();
        request.pending = None;
        assert!(!request.accept(cancelled));
        let old = request.issue();
        let current = request.issue();
        assert!(!request.accept(old));
        assert!(request.accept(current));
        assert!(!request.accept(current));
    }

    #[test]
    fn single_add_then_add_all_only_submits_pending_items() {
        let mut state = AddState::new();
        state.apply_scan_result(scan_result(
            vec![
                parsed("GitHub", "a@example.com", "JBSWY3DP", "secret", None),
                parsed("GitLab", "b@example.com", "MFRGGZDF", "otpauth", None),
                parsed("Bitbucket", "c@example.com", "NBSWY3DP", "migration", None),
            ],
            vec![],
            vec![false, false, false],
        ));
        assert_eq!(state.phase, Phase::Wizard);
        assert_eq!(state.pending, vec![0, 1, 2]);
        assert_eq!(state.progress(), Some((1, 3)));

        // 单加只发当前待处理项，并进入提交态。
        let single = state.begin_single(0).expect("应可单加");
        assert_eq!(single.len(), 1);
        assert!(single[0].secret == "JBSWY3DP");
        assert!(state.is_submitting());
        // 提交期间禁止重复提交、跳过与再取待处理项。
        assert!(state.begin_single(0).is_none());
        assert!(state.begin_all().is_none());
        assert!(!state.skip(0));

        assert_eq!(
            state.apply_batch_result(Ok(stats(vec![0], vec![], vec![]))),
            BatchOutcome::Applied
        );
        assert_eq!(state.added, vec![0]);
        assert_eq!(state.pending, vec![1, 2]);
        assert_eq!(state.progress(), Some((2, 3)));
        assert!(!state.is_submitting());

        // 全部添加只发剩余待处理项，BatchStats 索引相对本次提交列表。
        let rest = state.begin_all().expect("应可全部添加");
        assert_eq!(rest.len(), 2);
        assert!(rest[0].secret == "MFRGGZDF");
        assert!(rest[1].secret == "NBSWY3DP");
        assert_eq!(
            state.apply_batch_result(Ok(stats(vec![0, 1], vec![], vec![]))),
            BatchOutcome::Applied
        );
        assert_eq!(state.phase, Phase::Done);
        assert_eq!(state.added, vec![0, 1, 2]);
        assert!(state.pending.is_empty());
        assert_eq!(state.progress(), None);
        assert_eq!(
            state.counts(),
            Counts {
                added: 3,
                skipped: 0,
                duplicate: 0,
                failed: 0,
            }
        );
        assert!(!state.can_repaste());
    }

    #[test]
    fn duplicate_of_zero_and_vault_duplicates_are_recorded_as_duplicates() {
        let mut state = AddState::new();
        state.apply_scan_result(scan_result(
            vec![
                parsed("A", "a@example.com", "JBSWY3DP", "secret", None),
                // 输入内重复指向首项索引 0，不能被当作“无重复”。
                parsed("B", "b@example.com", "MFRGGZDF", "secret", Some(0)),
                // 库内重复单独由 vault_duplicates 标记。
                parsed("C", "c@example.com", "NBSWY3DP", "otpauth", None),
            ],
            vec![],
            vec![false, false, true],
        ));
        assert_eq!(state.entries[1].source, "secret");
        assert_eq!(state.duplicates, vec![1, 2]);
        assert_eq!(state.pending, vec![0]);
        assert_eq!(state.wizard_total, 1);
        assert_eq!(state.progress(), Some((1, 1)));

        let tokens = state.begin_all().expect("仅首项待处理");
        assert_eq!(tokens.len(), 1);
        assert!(tokens[0].secret == "JBSWY3DP");
        assert_eq!(
            state.apply_batch_result(Ok(stats(vec![0], vec![], vec![]))),
            BatchOutcome::Applied
        );
        assert_eq!(state.phase, Phase::Done);
        assert_eq!(
            state.counts(),
            Counts {
                added: 1,
                skipped: 0,
                duplicate: 2,
                failed: 0,
            }
        );
    }

    #[test]
    fn duplicate_first_entry_is_not_pending_while_later_entries_are() {
        let mut state = AddState::new();
        state.apply_scan_result(scan_result(
            vec![
                // 首项自身是库内重复，第二项输入内重复指向 0。
                parsed("A", "a@example.com", "JBSWY3DP", "secret", None),
                parsed("B", "b@example.com", "MFRGGZDF", "secret", Some(0)),
                parsed("C", "c@example.com", "NBSWY3DP", "secret", None),
            ],
            vec![],
            vec![true, false, false],
        ));
        assert_eq!(state.duplicates, vec![0, 1]);
        assert_eq!(state.pending, vec![2]);
        assert_eq!(state.current(), Some(2));
    }

    #[test]
    fn failed_lines_keep_original_numbers_and_sources() {
        let mut state = AddState::new();
        state.apply_scan_result(scan_result(
            vec![parsed("GitHub", "user", "JBSWY3DP", "otpauth", None)],
            vec![3, 7],
            vec![false],
        ));
        assert_eq!(state.failed_lines, vec![3, 7]);
        assert_eq!(state.entries[0].source, "otpauth");
        assert_eq!(state.phase, Phase::Wizard);
        assert_eq!(failed_lines_text(&[3, 7], true), "2 行无法解析：第 3、7 行");
        assert_eq!(
            failed_lines_text(&[3, 7], false),
            "2 line(s) could not be parsed: line 3, 7"
        );
        // 跳过唯一待处理项后进入结束页，失败计数包含坏行。
        assert!(state.skip(0));
        assert_eq!(state.phase, Phase::Done);
        assert_eq!(
            state.counts(),
            Counts {
                added: 0,
                skipped: 1,
                duplicate: 0,
                failed: 2,
            }
        );
        assert!(!state.can_repaste());
    }

    #[test]
    fn all_duplicates_or_all_bad_lines_can_repaste() {
        let mut state = AddState::new();
        state.apply_scan_result(scan_result(
            vec![
                parsed("A", "a@example.com", "JBSWY3DP", "secret", None),
                parsed("A2", "a2@example.com", "JBSWY3DP", "secret", Some(0)),
            ],
            vec![2, 5],
            vec![true, false],
        ));
        assert_eq!(state.phase, Phase::Done);
        assert!(state.pending.is_empty());
        assert_eq!(state.failed_lines, vec![2, 5]);
        assert_eq!(
            state.counts(),
            Counts {
                added: 0,
                skipped: 0,
                duplicate: 2,
                failed: 2,
            }
        );
        assert!(state.can_repaste());
        state.reset();
        assert_eq!(state.phase, Phase::Paste);
        assert_eq!(
            state.counts(),
            Counts {
                added: 0,
                skipped: 0,
                duplicate: 0,
                failed: 0,
            }
        );

        // 全坏行：没有任何条目，仍进入结束页展示失败计数并允许重新粘贴。
        let mut bad = AddState::new();
        bad.apply_scan_result(scan_result(vec![], vec![1, 3], vec![]));
        assert_eq!(bad.phase, Phase::Done);
        assert!(bad.can_repaste());
        assert_eq!(
            bad.counts(),
            Counts {
                added: 0,
                skipped: 0,
                duplicate: 0,
                failed: 2,
            }
        );
    }

    #[test]
    fn large_batch_feedback_preserves_indices_and_ignores_repeated_results() {
        let mut state = AddState::new();
        let count = 4096usize;
        state.apply_scan_result(scan_result(
            (0..count)
                .map(|i| {
                    parsed(
                        "Fixture",
                        &i.to_string(),
                        &keyden_core::base32::encode(&i.to_le_bytes()),
                        "secret",
                        None,
                    )
                })
                .collect(),
            vec![],
            vec![false; count],
        ));
        assert_eq!(state.begin_all().unwrap().len(), count);
        let result = stats(
            (0..count - 2).collect(),
            vec![0, count - 2, count],
            vec![count - 1],
        );
        let start = std::time::Instant::now();
        assert_eq!(state.apply_batch_result(Ok(result)), BatchOutcome::Applied);
        eprintln!("batch_feedback_4096={:?}", start.elapsed());
        assert_eq!(state.added, (0..count - 2).collect::<Vec<_>>());
        assert_eq!(state.duplicates, vec![count - 2]);
        assert_eq!(state.failed, vec![count - 1]);
        assert!(state.pending.is_empty());
        assert_eq!(state.phase, Phase::Done);
    }

    #[test]
    fn failed_batch_keeps_pending_items_and_allows_retry() {
        let mut state = AddState::new();
        state.apply_scan_result(scan_result(
            vec![
                parsed("A", "a@example.com", "JBSWY3DP", "secret", None),
                parsed("B", "b@example.com", "MFRGGZDF", "secret", None),
            ],
            vec![],
            vec![false, false],
        ));
        let first = state.begin_all().expect("应可全部添加");
        assert_eq!(first.len(), 2);
        assert_eq!(
            state.apply_batch_result(Err("save failed".to_owned())),
            BatchOutcome::Failed
        );
        assert!(!state.is_submitting());
        assert_eq!(state.pending, vec![0, 1]);
        assert!(state.added.is_empty());
        assert_eq!(state.phase, Phase::Wizard);
        assert_eq!(state.progress(), Some((1, 2)));

        // 重试仍只发未处理项。
        let retry = state.begin_all().expect("失败后应可重试");
        assert_eq!(retry.len(), 2);
        assert!(retry[0].secret == "JBSWY3DP");
        assert!(retry[1].secret == "MFRGGZDF");
        assert_eq!(
            state.apply_batch_result(Ok(stats(vec![0], vec![], vec![1]))),
            BatchOutcome::Applied
        );
        assert_eq!(state.pending, Vec::<usize>::new());
        assert_eq!(state.added, vec![0]);
        assert_eq!(state.failed, vec![1]);
        assert_eq!(state.phase, Phase::Done);
        assert_eq!(
            state.counts(),
            Counts {
                added: 1,
                skipped: 0,
                duplicate: 0,
                failed: 1,
            }
        );
    }

    #[test]
    fn batch_result_maps_by_submission_index_after_skip() {
        let mut state = AddState::new();
        state.apply_scan_result(scan_result(
            vec![
                parsed("A", "a@example.com", "JBSWY3DP", "secret", None),
                parsed("B", "b@example.com", "MFRGGZDF", "secret", None),
                parsed("C", "c@example.com", "NBSWY3DP", "secret", None),
            ],
            vec![],
            vec![false, false, false],
        ));
        assert!(state.skip(0));
        assert_eq!(state.skipped, vec![0]);
        assert_eq!(state.pending, vec![1, 2]);
        assert_eq!(state.progress(), Some((2, 3)));

        let tokens = state.begin_all().expect("应可全部添加");
        assert_eq!(tokens.len(), 2);
        assert!(tokens[0].secret == "MFRGGZDF");
        assert!(tokens[1].secret == "NBSWY3DP");
        // 提交列表索引 0 对应 B → 重复；索引 1 对应 C → 失败。
        assert_eq!(
            state.apply_batch_result(Ok(stats(vec![], vec![0], vec![1]))),
            BatchOutcome::Applied
        );
        assert_eq!(state.added, Vec::<usize>::new());
        assert_eq!(state.duplicates, vec![1]);
        assert_eq!(state.failed, vec![2]);
        assert_eq!(state.phase, Phase::Done);
        assert_eq!(
            state.counts(),
            Counts {
                added: 0,
                skipped: 1,
                duplicate: 1,
                failed: 1,
            }
        );
        // 已有跳过项时不提供重新粘贴。
        assert!(!state.can_repaste());
    }

    #[test]
    fn batch_result_without_active_submission_is_ignored() {
        let mut state = AddState::new();
        assert_eq!(
            state.apply_batch_result(Ok(stats(vec![], vec![], vec![]))),
            BatchOutcome::Ignored
        );
        state.apply_scan_result(scan_result(
            vec![parsed("A", "a@example.com", "JBSWY3DP", "secret", None)],
            vec![],
            vec![false],
        ));
        assert_eq!(
            state.apply_batch_result(Err("stale".to_owned())),
            BatchOutcome::Ignored
        );
        assert_eq!(state.pending, vec![0]);
        assert_eq!(state.phase, Phase::Wizard);
    }

    #[test]
    fn scan_cancel_and_generation_invalidate_stale_results() {
        let mut tracker = ScanTracker::new();
        assert!(!tracker.is_active());

        let (generation_a, cancel_a) = tracker.begin();
        assert!(tracker.is_active());
        assert!(!cancel_a.load(Ordering::Relaxed));

        // 重扫：旧取消标志置位，旧代次结果作废。
        let (generation_b, cancel_b) = tracker.begin();
        assert!(cancel_a.load(Ordering::Relaxed));
        assert!(!cancel_b.load(Ordering::Relaxed));
        assert_ne!(generation_a, generation_b);
        assert!(!tracker.accept(generation_a));
        assert!(tracker.is_active());

        // 当前代次结果接受后结束在途状态，重复回交被拒绝。
        assert!(tracker.accept(generation_b));
        assert!(!tracker.is_active());
        assert!(!tracker.accept(generation_b));

        // 返回/取消：取消标志置位且在途代次作废。
        let (generation_c, cancel_c) = tracker.begin();
        tracker.cancel_current();
        assert!(cancel_c.load(Ordering::Relaxed));
        assert!(!tracker.is_active());
        assert!(!tracker.accept(generation_c));

        // 取消后再次扫描使用新代次，旧结果仍不可用。
        let (generation_d, _cancel_d) = tracker.begin();
        assert_ne!(generation_c, generation_d);
        assert!(!tracker.accept(generation_c));
        assert!(tracker.accept(generation_d));
    }

    #[test]
    fn reset_clears_all_wizard_lists() {
        let mut state = AddState::new();
        state.apply_scan_result(scan_result(
            vec![
                parsed("A", "a@example.com", "JBSWY3DP", "secret", None),
                parsed("B", "b@example.com", "MFRGGZDF", "secret", None),
            ],
            vec![4],
            vec![false, false],
        ));
        assert!(state.skip(0));
        state.reset();
        assert_eq!(state.phase, Phase::Paste);
        assert!(state.entries.is_empty());
        assert!(state.failed_lines.is_empty());
        assert!(state.pending.is_empty());
        assert!(state.added.is_empty());
        assert!(state.skipped.is_empty());
        assert!(state.duplicates.is_empty());
        assert!(state.failed.is_empty());
        assert_eq!(state.wizard_total, 0);
        assert!(!state.is_submitting());
    }

    #[test]
    fn tooltip_and_header_labels_are_bilingual() {
        let zh = Labels::new(true);
        let en = Labels::new(false);
        assert_eq!(zh.back, "返回");
        assert_eq!(en.back, "Back");
        assert_eq!(zh.manual, "手动输入");
        assert_eq!(en.manual, "Manual entry");
        assert_ne!(zh.back, zh.manual);
        assert_ne!(zh.back, en.back);
        assert_ne!(zh.manual, en.manual);
    }

    #[test]
    fn manual_editor_suppresses_header_tooltips_until_focus_returns() {
        let gate = TooltipGate::default();
        assert!(gate.allowed(), "初始应允许 500 ms 悬停提示");
        // 打开 New Account 后立即撤销现有/待出现提示。
        assert!(gate.suppress());
        assert!(!gate.allowed(), "编辑器存在期间不得挂载提示");
        assert!(!gate.suppress(), "重复抑制无需再次通知");
        assert!(!gate.allowed());
        // 父层在编辑器取消/从隐藏恢复时调用 focus_paste：解除抑制并恢复到正常悬停提示。
        assert!(gate.restore());
        assert!(gate.allowed());
        assert!(!gate.restore(), "重复恢复无需再次通知");
        assert!(gate.allowed());
        // 再次打开编辑器仍能立即抑制，不依赖固定超时。
        assert!(gate.suppress());
        assert!(!gate.allowed());
    }

    #[test]
    fn escape_respects_composition_and_submit_lock() {
        // 输入法组合优先于返回与提交锁：不返回也不消费。
        assert_eq!(escape_action(false, true), EscapeAction::Ignore);
        assert_eq!(escape_action(true, true), EscapeAction::Ignore);
        // 提交中拦截 Esc，防止中途关闭向导。
        assert_eq!(escape_action(true, false), EscapeAction::Consume);
        // 空闲或扫描中按返回规则取消并返回。
        assert_eq!(escape_action(false, false), EscapeAction::Back);
    }
}
