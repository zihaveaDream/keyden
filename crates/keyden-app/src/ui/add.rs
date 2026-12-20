//! 03B-3 添加账户与向导实体：粘贴 / 剪贴板 / 图片 / 全屏扫描与批量确认。
//! 不直接写入保管库：扫描在后台执行，提交通过 `AddEvent::Submit` 交给父层，
//! 结果经 `batch_result` 回交。界面只展示服务商、账户、来源与失败行号，
//! 不显示密钥，不输出原始输入。

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    div, hsla, linear_color_stop, linear_gradient, px, rgba, App, Context, CursorStyle, Div,
    Entity, EventEmitter, Focusable, FontWeight, KeyDownEvent, Render, Stateful, Subscription,
    Task, Window,
};
use keyden_core::models::{Token, Vault};

use super::controls::paste::PasteBox;
use super::theme::{
    avatar_hues, button_border_color, button_hover_bg, disabled_bg_color, disabled_border_color,
    filled_accent, muted_color, panel_muted_color, separator_color, tooltip, InteractionGuard,
    Theme, ICON_FONT_FAMILY, TEXT_FONT_FAMILY,
};
use crate::services::scan::{self, ScanResult, Source};
use crate::services::vault::BatchStats;

/// 面板字体族：统一引用主题的微软雅黑常量。
const FONT_FAMILY: &str = TEXT_FONT_FAMILY;
/// 图标字体族（与主面板一致）。
const ICON_FONT: &str = ICON_FONT_FAMILY;
/// 返回图标字形。
const ICON_BACK: &str = "\u{e72b}";
/// 铅笔（手动添加）图标字形。
const ICON_EDIT: &str = "\u{e70f}";
/// 根面板圆角。
const PANEL_RADIUS: f32 = 10.;
/// 固定头部高度。
const HEADER_HEIGHT: f32 = 52.;
/// 头部左右内边距。
const HEADER_PADDING_X: f32 = 12.;
/// 头部控件间距。
const HEADER_GAP: f32 = 8.;
/// 正文左右内边距。
const BODY_PADDING_X: f32 = 12.;
/// 正文顶部内边距。
const BODY_PADDING_TOP: f32 = 8.;
/// 正文底部留白，保证最后一行与按钮完整滚入视口。
const BODY_PADDING_BOTTOM: f32 = 14.;
/// 控件与区块间距。
const GAP: f32 = 8.;
/// 控件与卡片圆角。
const CONTROL_RADIUS: f32 = 10.;
/// 按钮圆角。
const BUTTON_RADIUS: f32 = 9.;
/// 按钮高度。
const BUTTON_HEIGHT: f32 = 32.;
/// 图标按钮边长。
const ICON_BUTTON_SIZE: f32 = 28.;
/// 头像边长。
const AVATAR_SIZE: f32 = 34.;
/// 正文字号。
const FONT_SIZE: f32 = 13.;
/// 辅助说明字号。
const HINT_SIZE: f32 = 11.;
/// 深色错误文字颜色。
const ERROR_DARK: u32 = 0xff90_8cff;
/// 浅色错误文字颜色。
const ERROR_LIGHT: u32 = 0xb423_18ff;

/// 添加页对外事件；不派生 Debug，避免输出含密钥的 Token。
pub enum AddEvent {
    /// 点击返回、完成，或向导结束时返回。
    Back,
    /// 保留的最小化事件以兼容父层；子页已移除独立最小化图标。
    #[allow(dead_code)]
    Hide,
    /// 点击铅笔，请求手动新建账户。
    Manual,
    /// 点击选择图片，等待父层回交 `image_selected`。
    ChooseImage,
    /// 提交待处理项（单加只含当前项，全部添加含全部待处理项）。
    Submit(Vec<Token>),
}

/// 添加账户与向导实体。
pub struct AddView {
    vault: Arc<Vault>,
    theme: Theme,
    dark: bool,
    zh: bool,
    paste: Entity<PasteBox>,
    state: AddState,
    tracker: ScanTracker,
    /// 前台等待任务，仅用于在重扫或返回时取消；不在此任务回调内丢弃自身。
    scan_task: Option<Task<()>>,
    /// 已发出 ChooseImage，正在等待 image_selected 回交。
    awaiting_image: bool,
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let paste = cx.new(|cx| PasteBox::new(zh, theme, cx));
        let paste_subscription = cx.observe(&paste, |_this, _paste, cx| cx.notify());
        let view = Self {
            vault,
            theme,
            dark,
            zh,
            paste,
            state: AddState::new(),
            tracker: ScanTracker::new(),
            scan_task: None,
            awaiting_image: false,
            error: None,
            tooltip_gate: TooltipGate::default(),
            _paste_subscription: paste_subscription,
        };
        view.focus_paste(window, cx);
        view
    }

    /// 聚焦自身的多行粘贴区；编辑器取消或从隐藏恢复时也解除头部提示抑制。
    pub fn focus_paste(&self, window: &mut Window, cx: &mut Context<Self>) {
        let restored = self.tooltip_gate.restore();
        let focus_handle = self.paste.read(cx).focus_handle(cx);
        window.focus(&focus_handle, cx);
        if restored {
            cx.notify();
        }
    }

    /// 图片选择回交：取消不报错，选中后扫描，失败显示固定提示。
    pub fn image_selected(
        &mut self,
        result: Result<Option<PathBuf>, String>,
        cx: &mut Context<Self>,
    ) {
        // 非等待态（已返回、已取消或重复回交）直接忽略。
        if !self.awaiting_image {
            return;
        }
        self.awaiting_image = false;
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
        result: Result<BatchStats, String>,
        vault: Arc<Vault>,
        cx: &mut Context<Self>,
    ) {
        if !self.state.is_submitting() {
            return;
        }
        match self.state.apply_batch_result(result) {
            BatchOutcome::Applied => {
                // 仅在保存成功后替换扫描所用的保管库快照。
                self.vault = vault;
                self.error = None;
            }
            BatchOutcome::Failed => {
                self.error = Some(Labels::new(self.zh).save_failed);
            }
            BatchOutcome::Ignored => {}
        }
        cx.notify();
    }

    /// 取消在途扫描并使其结果过期；不触发重绘，由调用方决定。
    pub fn cancel_scan(&mut self) {
        self.tracker.cancel_current();
        let _ = self.scan_task.take();
        self.awaiting_image = false;
    }

    /// 是否正在扫描、等待选图或提交。
    fn is_busy(&self) -> bool {
        self.tracker.is_active() || self.awaiting_image || self.state.is_submitting()
    }

    /// 对外可读的忙碌状态：扫描、等待选图或提交中。
    pub fn busy(&self) -> bool {
        self.is_busy()
    }

    /// 读取页内交互保护条件：忙碌、粘贴区编辑/选区拖动与输入法组合。
    #[allow(dead_code)] // 供集成运行时读取，本树仅单测覆盖。
    pub fn interaction_guard(&self, window: &Window, cx: &App) -> InteractionGuard {
        let mut guard = self.paste.read(cx).interaction_guard(window);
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
        if self.is_busy() {
            return;
        }
        let text = self.paste.read(cx).text().to_owned();
        if text.trim().is_empty() {
            return;
        }
        self.start_scan(Source::Text(text), cx);
    }

    /// 扫描剪贴板：忙碌时忽略。
    fn scan_clipboard(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.start_scan(Source::Clipboard, cx);
    }

    /// 全屏识别仅由该按钮点击触发：忙碌时忽略。
    fn scan_screen(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.start_scan(Source::Screen, cx);
    }

    /// 选择图片：只发出 ChooseImage，不自行打开对话框。
    fn choose_image(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.error = None;
        self.awaiting_image = true;
        cx.emit(AddEvent::ChooseImage);
        cx.notify();
    }

    /// 启动单次后台扫描：先取消旧任务并递增代次，前台弱引用凭代次丢弃过期结果。
    fn start_scan(&mut self, source: Source, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.error = None;
        let (generation, cancel) = self.tracker.begin();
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
        match result {
            Ok(scan_result) => {
                if scan_result.entries.is_empty() && scan_result.failed_lines.is_empty() {
                    // 没有任何有效内容与坏行：留在粘贴页提示重新输入。
                    self.error = Some(Labels::new(self.zh).nothing_valid);
                } else {
                    self.state.apply_scan_result(scan_result);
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

    /// 单加：只提交当前待处理项，提交期间禁止重复操作。
    fn submit_single(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let Some(tokens) = self.state.begin_single() else {
            return;
        };
        self.error = None;
        cx.emit(AddEvent::Submit(tokens));
        cx.notify();
    }

    /// 全部添加：只提交当前全部待处理项。
    fn submit_all(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let Some(tokens) = self.state.begin_all() else {
            return;
        };
        self.error = None;
        cx.emit(AddEvent::Submit(tokens));
        cx.notify();
    }

    /// 跳过当前待处理项；提交期间或非向导阶段忽略。
    fn skip_current(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        if self.state.skip_current() {
            self.error = None;
            cx.notify();
        }
    }

    /// Esc 键处理：输入法组合中交给输入法处理；提交期间拦截；其余按返回取消扫描并复位。
    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.is_held || event.keystroke.key.as_str() != "escape" {
            return;
        }
        let composing = self.paste.read(cx).composing();
        match escape_action(self.state.is_submitting(), composing) {
            EscapeAction::Ignore => {}
            EscapeAction::Consume => cx.stop_propagation(),
            EscapeAction::Back => {
                cx.stop_propagation();
                self.request_back(cx);
            }
        }
    }

    /// 返回：提交期间禁止关闭，其余情况取消扫描、复位并返回。
    fn request_back(&mut self, cx: &mut Context<Self>) {
        if self.state.is_submitting() {
            return;
        }
        self.reset(cx);
        cx.emit(AddEvent::Back);
        cx.notify();
    }

    /// 完成：结束页返回列表，行为与返回一致。
    fn finish(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.request_back(cx);
    }

    /// 重新粘贴：清空本轮结果与粘贴区，回到粘贴页（全重复/全坏行可用）。
    fn repaste(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.state.reset();
        self.error = None;
        self.paste.update(cx, |paste, cx| paste.clear(cx));
        cx.notify();
    }

    /// 手动新建：忙碌时忽略；发出 Manual 前先抑制头部图标提示并立即重绘，
    /// 让 GPUI 撤销现有/待出现的 tooltip，编辑器存在期间不再挂载提示。
    fn request_manual(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        if self.tooltip_gate.suppress() {
            cx.notify();
        }
        cx.emit(AddEvent::Manual);
    }

    /// 取消在途扫描并复位全部向导状态与粘贴区文本。
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.tracker.cancel_current();
        let _ = self.scan_task.take();
        self.awaiting_image = false;
        self.state.reset();
        self.error = None;
        self.paste.update(cx, |paste, cx| paste.clear(cx));
    }

    /// 当前状态提示：扫描、选图或保存中，均使用固定本地化文案。
    fn status_text(&self, labels: &Labels) -> Option<&'static str> {
        if self.tracker.is_active() {
            Some(labels.scanning)
        } else if self.awaiting_image {
            Some(labels.choosing)
        } else if self.state.is_submitting() {
            Some(labels.saving)
        } else {
            None
        }
    }

    /// 固定头部：返回、标题与铅笔手动；右上角只保留手动入口，不再提供独立最小化图标。
    fn render_header(&self, theme: Theme, labels: &Labels, cx: &mut Context<Self>) -> Div {
        let locked = self.state.is_submitting();
        let busy = self.is_busy();
        let allow_tooltip = self.tooltip_gate.allowed();
        div()
            .flex_none()
            .h(px(HEADER_HEIGHT))
            .w_full()
            .px(px(HEADER_PADDING_X))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(HEADER_GAP))
            .child(Self::icon_button(
                "add-back",
                ICON_BACK,
                labels.back,
                theme,
                self.dark,
                locked,
                allow_tooltip,
                cx,
                |this, cx| this.request_back(cx),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_center()
                    .text_size(px(FONT_SIZE))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgba(theme.text))
                    .child(labels.title),
            )
            .child(Self::icon_button(
                "add-manual",
                ICON_EDIT,
                labels.manual,
                theme,
                self.dark,
                busy,
                allow_tooltip,
                cx,
                |this, cx| this.request_manual(cx),
            ))
    }

    /// 粘贴页：粘贴区为主，全宽解析为主操作，扫码/图片作为次级入口分组。
    fn render_paste(
        &self,
        _theme: Theme,
        labels: &Labels,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let text_empty = self.paste.read(cx).text().trim().is_empty();
        let parse_disabled = busy || text_empty;
        let parse = self
            .button(
                "add-parse",
                labels.parse.to_owned(),
                true,
                parse_disabled,
                cx,
                |this, cx| this.parse_paste(cx),
            )
            .w_full();
        let mut scan_button =
            |id: &'static str, label: String, on_click: fn(&mut Self, &mut Context<Self>)| {
                div().flex_1().min_w_0().child(
                    self.button(id, label, false, busy, cx, move |this, cx| {
                        on_click(this, cx)
                    })
                    .w_full(),
                )
            };
        let scan_row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(GAP))
            .child(scan_button(
                "add-clipboard",
                labels.clipboard.to_owned(),
                |this, cx| this.scan_clipboard(cx),
            ))
            .child(scan_button(
                "add-image",
                labels.image.to_owned(),
                |this, cx| this.choose_image(cx),
            ))
            .child(scan_button(
                "add-screen",
                labels.screen.to_owned(),
                |this, cx| this.scan_screen(cx),
            ));
        let scan_section = div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .w_full()
                    .text_size(px(HINT_SIZE))
                    .line_height(px(16.))
                    .text_color(rgba(panel_muted_color(self.dark)))
                    .child(labels.scan_section),
            )
            .child(scan_row);
        let mut body = self.body_container();
        body = body
            .child(div().flex_none().w_full().child(self.paste.clone()))
            .child(parse)
            .child(scan_section)
            .child(note(
                labels.scan_tip.to_owned(),
                panel_muted_color(self.dark),
            ));
        if let Some(status) = self.status_text(labels) {
            body = body.child(note(status.to_owned(), panel_muted_color(self.dark)));
        }
        if let Some(error) = self.error {
            body = body.child(note(error.to_owned(), error_color(self.dark)));
        }
        body
    }

    /// 向导页：进度、34 头像卡片（服务商/账户/来源）、失败原行号与操作按钮。
    fn render_wizard(
        &self,
        theme: Theme,
        labels: &Labels,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut body = self.body_container();
        let Some((position, total)) = self.state.progress() else {
            return body;
        };
        body = body.child(
            div()
                .flex_none()
                .w_full()
                .flex()
                .flex_row()
                .justify_center()
                .text_size(px(12.))
                .text_color(rgba(panel_muted_color(self.dark)))
                .child(format!("{} / {}", position, total)),
        );
        if let Some(index) = self.state.current() {
            if let Some(entry) = self.state.entries.get(index) {
                body = body.child(self.render_entry_card(entry, theme));
            }
        }
        if !self.state.failed_lines.is_empty() {
            body = body.child(note(
                failed_lines_text(&self.state.failed_lines, self.zh),
                error_color(self.dark),
            ));
        }
        if let Some(status) = self.status_text(labels) {
            body = body.child(note(status.to_owned(), panel_muted_color(self.dark)));
        }
        if let Some(error) = self.error {
            body = body.child(note(error.to_owned(), error_color(self.dark)));
        }
        let skip = self
            .button(
                "add-skip",
                labels.skip.to_owned(),
                false,
                busy,
                cx,
                |this, cx| this.skip_current(cx),
            )
            .w_full();
        let add = self
            .button(
                "add-one",
                labels.add.to_owned(),
                true,
                busy,
                cx,
                |this, cx| this.submit_single(cx),
            )
            .w_full();
        let add_all = self
            .button(
                "add-all",
                labels.add_all.to_owned(),
                false,
                busy,
                cx,
                |this, cx| this.submit_all(cx),
            )
            .w_full();
        body.child(
            div()
                .flex_none()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(GAP))
                .child(div().flex_1().min_w_0().child(skip))
                .child(div().flex_1().min_w_0().child(add)),
        )
        .child(add_all)
    }

    /// 结束页：新增/跳过/重复/失败计数、失败原行号、重新粘贴与完成。
    fn render_done(
        &self,
        theme: Theme,
        labels: &Labels,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let counts = self.state.counts();
        let mut body = self.body_container();
        body = body.child(
            div()
                .flex_none()
                .w_full()
                .p(px(12.))
                .rounded(px(CONTROL_RADIUS))
                .when((theme.card & 0xff) != 0xff, |d| {
                    d.border_1().border_color(rgba(separator_color(self.dark)))
                })
                .bg(rgba(theme.card))
                .flex()
                .flex_col()
                .gap(px(GAP))
                .child(stat_row(labels.added, counts.added, theme, self.dark))
                .child(stat_row(labels.skipped, counts.skipped, theme, self.dark))
                .child(stat_row(
                    labels.duplicate,
                    counts.duplicate,
                    theme,
                    self.dark,
                ))
                .child(stat_row(labels.failed, counts.failed, theme, self.dark)),
        );
        if !self.state.failed_lines.is_empty() {
            body = body.child(note(
                failed_lines_text(&self.state.failed_lines, self.zh),
                error_color(self.dark),
            ));
        }
        if let Some(error) = self.error {
            body = body.child(note(error.to_owned(), error_color(self.dark)));
        }
        if self.state.can_repaste() {
            body = body.child(
                self.button(
                    "add-repaste",
                    labels.repaste.to_owned(),
                    false,
                    busy,
                    cx,
                    |this, cx| this.repaste(cx),
                )
                .w_full(),
            );
        }
        body.child(
            self.button(
                "add-done",
                labels.done.to_owned(),
                true,
                busy,
                cx,
                |this, cx| this.finish(cx),
            )
            .w_full(),
        )
    }

    /// 当前待处理条目的展示卡片：34 头像、服务商、账户与来源徽标，不显示密钥。
    fn render_entry_card(&self, entry: &Entry, theme: Theme) -> Div {
        let name = entry.token.display_name();
        let issuer = clean_field(&entry.token.issuer);
        let account = clean_field(&entry.token.account);
        let issuer_text = if issuer.is_empty() {
            "—".to_owned()
        } else {
            issuer
        };
        let account_text = if account.is_empty() {
            "—".to_owned()
        } else {
            account
        };
        let source = clean_field(&entry.source);
        div()
            .flex_none()
            .w_full()
            .p(px(12.))
            .rounded(px(CONTROL_RADIUS))
            .when((theme.card & 0xff) != 0xff, |d| {
                d.border_1().border_color(rgba(separator_color(self.dark)))
            })
            .bg(rgba(theme.card))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .child(avatar(&name, self.dark))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(FONT_SIZE))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgba(theme.text))
                            .child(issuer_text),
                    )
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgba(panel_muted_color(self.dark)))
                            .child(account_text),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .h(px(20.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .bg(rgba(theme.input))
                    .text_size(px(HINT_SIZE))
                    .text_color(rgba(theme.accent))
                    .child(source),
            )
    }

    /// 正文滚动容器：左右 12、上下留白，独立纵向滚动，底部可完整滚到按钮。
    fn body_container(&self) -> Stateful<Div> {
        div()
            .id("add-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(BODY_PADDING_X))
            .pt(px(BODY_PADDING_TOP))
            .pb(px(BODY_PADDING_BOTTOM))
            .flex()
            .flex_col()
            .gap(px(GAP))
            .overflow_y_scroll()
    }

    /// 图标按钮：禁用时使用可读的弱化文字色且不响应悬停与点击；
    /// `allow_tooltip` 为假时不挂载 tooltip，使 GPUI 立即移除现有或待出现的提示。
    fn icon_button(
        id: &'static str,
        glyph: &'static str,
        hint: &'static str,
        theme: Theme,
        dark: bool,
        disabled: bool,
        allow_tooltip: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let hover_bg = hover_color(dark);
        let text = if disabled {
            muted_color(dark)
        } else {
            theme.text
        };
        let mut button = div()
            .id(id)
            .occlude()
            .flex_none()
            .size(px(ICON_BUTTON_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(CONTROL_RADIUS))
            .font_family(ICON_FONT)
            .text_size(px(FONT_SIZE))
            .text_color(rgba(text))
            .cursor(if disabled {
                CursorStyle::Arrow
            } else {
                CursorStyle::PointingHand
            });
        if allow_tooltip {
            button = button
                .tooltip(move |_window, cx| tooltip::new_view(hint, theme, dark, cx))
                .tooltip_show_delay(tooltip::delay());
        }
        if disabled {
            button
        } else {
            button
                .hover(move |style| style.bg(rgba(hover_bg)))
                .active(|style| style.opacity(0.85))
                .on_click(cx.listener(move |this, _, _window, cx| on_click(this, cx)))
        }
        .child(glyph)
    }

    /// 32 高文字按钮：主按钮用强调色，次按钮用卡片底色加描边；禁用时使用可读的中性状态色。
    fn button(
        &self,
        id: &'static str,
        label: String,
        primary: bool,
        disabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let dark = self.dark;
        let (background, foreground, border) = if disabled {
            (
                disabled_bg_color(dark),
                muted_color(dark),
                disabled_border_color(dark),
            )
        } else if primary {
            let accent = filled_accent(theme, dark);
            (accent, 0xffff_ffff, accent)
        } else {
            (theme.card, theme.text, button_border_color(dark))
        };
        let button = div()
            .id(id)
            .occlude()
            .flex_none()
            .min_w_0()
            .h(px(BUTTON_HEIGHT))
            .px(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .rounded(px(BUTTON_RADIUS))
            .bg(rgba(background))
            .border_1()
            .border_color(rgba(border))
            .text_size(px(FONT_SIZE))
            .font_weight(if primary && !disabled {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(rgba(foreground))
            .child(div().min_w_0().truncate().child(label));
        if disabled {
            button.cursor(CursorStyle::Arrow)
        } else if primary {
            button
                .cursor(CursorStyle::PointingHand)
                .hover(|style| style.opacity(0.92))
                .active(|style| style.opacity(0.88))
                .on_click(cx.listener(move |this, _, _window, cx| on_click(this, cx)))
        } else {
            let hover = button_hover_bg(dark);
            button
                .cursor(CursorStyle::PointingHand)
                .hover(move |style| style.bg(rgba(hover)))
                .active(|style| style.opacity(0.88))
                .on_click(cx.listener(move |this, _, _window, cx| on_click(this, cx)))
        }
    }
}

impl EventEmitter<AddEvent> for AddView {}

impl Render for AddView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let labels = Labels::new(self.zh);
        let busy = self.is_busy();
        let header = self.render_header(theme, &labels, cx);
        let body = match self.state.phase {
            Phase::Paste => self.render_paste(theme, &labels, busy, cx),
            Phase::Wizard => self.render_wizard(theme, &labels, busy, cx),
            Phase::Done => self.render_done(theme, &labels, busy, cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .font_family(FONT_FAMILY)
            .text_size(px(FONT_SIZE))
            .line_height(px(18.))
            .text_color(rgba(theme.text))
            .bg(rgba(theme.panel))
            .rounded(px(PANEL_RADIUS))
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
                manual: "手动添加",
                parse: "解析",
                clipboard: "扫描剪贴板",
                image: "选择图片…",
                screen: "全屏识别",
                scan_section: "或从以下来源识别",
                scan_tip: "提示：Win+Shift+S 截取二维码后，选「扫描剪贴板」",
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
                manual: "Add manually",
                parse: "Parse",
                clipboard: "Clipboard",
                image: "Image…",
                screen: "Screen",
                scan_section: "Or scan from",
                scan_tip: "Tip: Win+Shift+S to snip a QR, then scan clipboard",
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
    submitting: Option<Vec<usize>>,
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

    /// 单加：只取当前待处理项并进入提交态。
    fn begin_single(&mut self) -> Option<Vec<Token>> {
        self.begin_submit(true)
    }

    /// 全部添加：只取全部待处理项并进入提交态。
    fn begin_all(&mut self) -> Option<Vec<Token>> {
        self.begin_submit(false)
    }

    fn begin_submit(&mut self, single: bool) -> Option<Vec<Token>> {
        if self.is_submitting() || self.phase != Phase::Wizard || self.pending.is_empty() {
            return None;
        }
        let indices: Vec<usize> = if single {
            vec![self.pending[0]]
        } else {
            self.pending.clone()
        };
        let tokens = indices
            .iter()
            .map(|&index| self.entries[index].token.clone())
            .collect();
        self.submitting = Some(indices);
        Some(tokens)
    }

    /// 应用批量结果：BatchStats 索引相对本次提交列表，映射回 entries 原始下标。
    fn apply_batch_result(&mut self, result: Result<BatchStats, String>) -> BatchOutcome {
        let Some(indices) = self.submitting.take() else {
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
                        target.push(entry);
                    }
                }
            }
        }
        self.pending.retain(|&index| !decided[index]);
        if self.pending.is_empty() {
            self.phase = Phase::Done;
        }
        BatchOutcome::Applied
    }

    /// 跳过当前待处理项；提交期间拒绝。
    fn skip_current(&mut self) -> bool {
        if self.is_submitting() || self.phase != Phase::Wizard {
            return false;
        }
        if self.pending.is_empty() {
            return false;
        }
        self.skipped.push(self.pending.remove(0));
        if self.pending.is_empty() {
            self.phase = Phase::Done;
        }
        true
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

/// 图标按钮悬停底色。
fn hover_color(dark: bool) -> u32 {
    if dark {
        0xffffff14
    } else {
        0x0000000d
    }
}

/// 错误文字颜色。
fn error_color(dark: bool) -> u32 {
    if dark {
        ERROR_DARK
    } else {
        ERROR_LIGHT
    }
}

/// 固定字号行内说明文本，不参与纵向压缩。
fn note(text: String, color: u32) -> Div {
    div()
        .flex_none()
        .w_full()
        .whitespace_normal()
        .text_size(px(HINT_SIZE))
        .line_height(px(16.))
        .text_color(rgba(color))
        .child(text)
}

/// 结束页统计行：左侧标签，右侧计数。
fn stat_row(label: &'static str, count: usize, theme: Theme, dark: bool) -> Div {
    div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_size(px(FONT_SIZE))
                .text_color(rgba(panel_muted_color(dark)))
                .child(label),
        )
        .child(
            div()
                .text_size(px(FONT_SIZE))
                .font_weight(FontWeight::BOLD)
                .text_color(rgba(theme.text))
                .child(count.to_string()),
        )
}

/// 34 头像：首字母 + 由显示名生成的双色渐变，与账户行一致。
fn avatar(name: &str, dark: bool) -> Div {
    let initial = name
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".to_owned());
    let (hue_a, hue_b) = avatar_hues(name);
    let (sat_a, sat_b, light_a, light_b) = if dark {
        (0.70, 0.63, 0.80, 0.65)
    } else {
        (0.60, 0.54, 0.70, 0.55)
    };
    let background = linear_gradient(
        135.,
        linear_color_stop(hsla(hue_a as f32 / 360., sat_a, light_a, 1.), 0.0),
        linear_color_stop(hsla(hue_b as f32 / 360., sat_b, light_b, 1.), 1.0),
    );
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(AVATAR_SIZE))
        .rounded(px(CONTROL_RADIUS))
        .bg(background)
        .text_color(rgba(0xffff_ffff))
        .font_weight(FontWeight::BOLD)
        .text_size(px(14.))
        .child(initial)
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
        ("clipboard_unavailable", true) => "无法读取剪贴板",
        ("clipboard_unavailable", false) => "Clipboard is unavailable",
        ("clipboard_empty", true) => "剪贴板中没有可识别的内容",
        ("clipboard_empty", false) => "Clipboard has no content to scan",
        ("file_read_failed", true) => "无法读取图片文件",
        ("file_read_failed", false) => "Could not read the image file",
        ("file_too_large", true) => "图片文件超过 32 MiB 上限",
        ("file_too_large", false) => "Image file exceeds the 32 MiB limit",
        ("image_format_unsupported", true) => "不支持的图片格式",
        ("image_format_unsupported", false) => "Unsupported image format",
        ("image_decode_failed", true) => "图片解码失败",
        ("image_decode_failed", false) => "Could not decode the image",
        ("image_too_large", true) => "图片尺寸超过上限",
        ("image_too_large", false) => "Image dimensions exceed the limit",
        ("qr_not_found", true) => "未识别到二维码",
        ("qr_not_found", false) => "No QR code detected",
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
        assert_eq!(en.clipboard, "Clipboard");
        assert_eq!(zh.image, "选择图片…");
        assert_eq!(en.image, "Image…");
        assert_eq!(zh.screen, "全屏识别");
        assert_eq!(en.screen, "Screen");
        assert_eq!(zh.scan_section, "或从以下来源识别");
        assert_eq!(en.scan_section, "Or scan from");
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
        assert_eq!(
            zh.scan_tip,
            "提示：Win+Shift+S 截取二维码后，选「扫描剪贴板」"
        );
        assert_eq!(
            en.scan_tip,
            "Tip: Win+Shift+S to snip a QR, then scan clipboard"
        );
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
            let error = contrast_ratio(theme.panel | 0xff, error_color(dark));
            assert!(error >= 4.5, "dark={dark} error={error}");
        }
    }

    #[test]
    fn scan_error_texts_are_fixed_and_bilingual() {
        let codes = [
            "text_too_large",
            "too_many_lines",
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
        assert_eq!(scan_error_text("qr_not_found", true), "未识别到二维码");
        assert_eq!(
            scan_error_text("qr_not_found", false),
            "No QR code detected"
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
        let single = state.begin_single().expect("应可单加");
        assert_eq!(single.len(), 1);
        assert!(single[0].secret == "JBSWY3DP");
        assert!(state.is_submitting());
        // 提交期间禁止重复提交、跳过与再取待处理项。
        assert!(state.begin_single().is_none());
        assert!(state.begin_all().is_none());
        assert!(!state.skip_current());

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
        assert!(state.skip_current());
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
        assert!(state.skip_current());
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
        assert!(state.skip_current());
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
        assert_eq!(zh.manual, "手动添加");
        assert_eq!(en.manual, "Add manually");
        assert_ne!(zh.back, zh.manual);
        assert_ne!(zh.back, en.back);
        assert_ne!(zh.manual, en.manual);
    }

    #[test]
    fn manual_editor_suppresses_header_tooltips_until_focus_returns() {
        let gate = TooltipGate::default();
        assert!(gate.allowed(), "初始应允许 500 ms 悬停提示");
        // 点击铅笔打开 New Account：立即进入抑制态并触发一次重绘以撤销现有/待出现提示。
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
