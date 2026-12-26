//! 设置页数据标签：明文备份警示、JSON/TXT 导出、导入与清空二次确认。
//! 原生对话框与批量写入由协调者托管；本页只绘制内容并通过事件上报意图。

use super::page::{cycle_confirmation, glyph, icon_tile, warning, Controls};
use std::path::PathBuf;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    div, px, rgba, Context, CursorStyle, Div, EventEmitter, FocusHandle, KeyDownEvent, Render,
    Stateful, Window,
};
use keyden_core::models::{Token, Vault};

use crate::platform::windows::files::DialogKind;
use crate::services::data::{self, Format};
use crate::services::vault::BatchStats;
use crate::ui::{
    overlays,
    theme::{
        button_hover_bg, danger_color, danger_hover_bg, danger_zone_bg_color, muted_color,
        separator_color, success_color, InteractionGuard, Theme, TEXT_FONT_FAMILY,
    },
};

/// 面板字体族：统一引用主题的微软雅黑常量。
const FONT_FAMILY: &str = TEXT_FONT_FAMILY;
/// 正文字号。
const FONT_SIZE: f32 = 13.;
/// 正文行高。
const LINE_HEIGHT: f32 = 18.;
/// 卡片圆角。
const CARD_RADIUS: f32 = 12.;
/// 正文左右内边距。
const CONTENT_PADDING_X: f32 = 12.;
/// 正文上下内边距。
const CONTENT_PADDING_Y: f32 = 12.;
/// 正文底部留白，保证最后一个动作完整滚入视口。
const CONTENT_PADDING_BOTTOM: f32 = 16.;
/// 控件间距。
const GAP: f32 = 8.;
/// 风险区块与普通操作之间的间距。
const ZONE_GAP: f32 = 16.;

/// 数据页对外事件；不派生 Debug，避免输出含密钥的 Token。
pub enum DataEvent {
    /// 请求协调者打开指定类型的原生文件对话框。
    Choose(DialogKind),
    /// 导入解析出的待添加令牌，由协调者按 Batch(false) 写入。
    Import(Vec<Token>),
    /// 用户二次确认清空全部数据。
    Clear,
}

/// 固定中英文文案。
#[derive(Clone, Copy)]
struct Labels {
    warning: &'static str,
    export_json: &'static str,
    export_txt: &'static str,
    import_file: &'static str,
    descriptions: [&'static str; 3],
    danger_title: &'static str,
    clear_all: &'static str,
    clear_confirm_title: &'static str,
    clear_confirm_body: &'static str,
    cancel: &'static str,
    saved: &'static str,
    cleared: &'static str,
    export_failed: &'static str,
    import_failed: &'static str,
    clear_failed: &'static str,
}

impl Labels {
    fn new(zh: bool) -> Self {
        if zh {
            Self {
                warning: "明文备份包含密钥，请妥善保管",
                export_json: "导出完整备份",
                export_txt: "导出验证器链接",
                import_file: "导入账户",
                descriptions: [
                    "JSON · 保留账户、标签和置顶信息",
                    "TXT · 用于迁移到其他验证器",
                    "JSON / TXT · 按密钥去重，保留原账户",
                ],
                danger_title: "危险操作",
                clear_all: "清空本地账户",
                clear_confirm_title: "清空本地账户？",
                clear_confirm_body:
                    "将删除全部本地账户。普通推送会保留非空远端备份；强制推送会覆盖远端。",
                cancel: "取消",
                saved: "已保存",
                cleared: "已清空",
                export_failed: "导出失败，请重试",
                import_failed: "导入失败，请重试",
                clear_failed: "清空失败，请重试",
            }
        } else {
            Self {
                warning: "Plaintext backups contain secrets.",
                export_json: "Export full backup",
                export_txt: "Export authenticator links",
                import_file: "Import accounts",
                descriptions: [
                    "JSON · Accounts, labels and pins",
                    "TXT · Use in other authenticators",
                    "JSON / TXT · Keep local accounts and skip duplicate keys",
                ],
                danger_title: "Danger zone",
                clear_all: "Clear local accounts",
                clear_confirm_title: "Clear local accounts?",
                clear_confirm_body: "All local accounts will be deleted. A normal push protects a non-empty remote backup. Force push overwrites it.",
                cancel: "Cancel",
                saved: "Saved",
                cleared: "Cleared",
                export_failed: "Export failed, please try again",
                import_failed: "Import failed, please try again",
                clear_failed: "Clear failed, please try again",
            }
        }
    }
}

fn matches_clear_target(current: &Arc<Vault>, shown: &Arc<Vault>) -> bool {
    Arc::ptr_eq(current, shown) && !current.tokens.is_empty()
}

fn clear_body(count: usize, zh: bool, changed: bool) -> String {
    let impact = Labels::new(zh).clear_confirm_body;
    if zh {
        let notice = if changed {
            "账户已变化，请重新确认。"
        } else {
            ""
        };
        format!("{notice}当前共 {count} 个账户。{impact}")
    } else {
        let notice = if changed {
            "Accounts changed. Confirm again. "
        } else {
            ""
        };
        format!("{notice}Local accounts: {count}. {impact}")
    }
}

/// 提示语气。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Info,
    Success,
    Error,
}

/// 固定或带计数的本地化提示。
#[derive(Clone, PartialEq, Eq)]
struct Feedback {
    tone: Tone,
    text: String,
}

impl Feedback {
    fn success(text: &str) -> Self {
        Self {
            tone: Tone::Success,
            text: text.to_owned(),
        }
    }

    fn error(text: &str) -> Self {
        Self {
            tone: Tone::Error,
            text: text.to_owned(),
        }
    }

    fn counts(text: String, added: usize) -> Self {
        Self {
            tone: if added > 0 { Tone::Success } else { Tone::Info },
            text,
        }
    }
}

/// 导入解析后、写入完成前保留的原始坏行号与前置重复数。
#[derive(Clone, Debug, PartialEq, Eq)]
struct ImportPending {
    failed_lines: Vec<usize>,
    duplicates: usize,
}

/// 导入最终展示计数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImportCounts {
    added: usize,
    failed: usize,
    duplicates: usize,
    total: usize,
}

/// 页面阶段。
#[derive(Clone, PartialEq, Eq, Debug)]
enum Phase {
    /// 空闲。
    Idle,
    /// 已发出 Choose，等待对话框结果。
    Choosing(DialogKind),
    /// 后台导出执行中。
    Exporting(DialogKind),
    /// 后台导入解析执行中。
    ReadingImport,
    /// 已发出 Import，等待协调者提交结果。
    CommittingImport(ImportPending),
    /// 清空二次确认展示中。
    ConfirmingClear,
    /// 已发出 Clear，等待协调者提交结果。
    Clearing,
}

/// 对话框结果分类，供视图决定是否启动后台任务。
enum DialogOutcome {
    Ignore,
    Cancelled,
    Failed,
    Export(ExportJob),
    Import(PathBuf),
}

/// 导出后台任务参数。
struct ExportJob {
    kind: DialogKind,
    path: PathBuf,
    format: Format,
}

/// 导入解析计数：成功为 0，失败含原始坏行，重复保留前置重复数。
fn no_new_import_counts(import: &data::Import, total: usize) -> ImportCounts {
    ImportCounts {
        added: 0,
        failed: import.failed_lines.len(),
        duplicates: import.duplicates,
        total,
    }
}

/// 提交后计数：成功来自 BatchStats，失败叠加原始坏行，重复叠加前置重复数。
fn committed_import_counts(
    pending: &ImportPending,
    stats: &BatchStats,
    total: usize,
) -> ImportCounts {
    ImportCounts {
        added: stats.added.len(),
        failed: pending.failed_lines.len() + stats.failed.len(),
        duplicates: pending.duplicates + stats.duplicates.len(),
        total,
    }
}

/// 固定模板生成导入汇总文案。
fn format_import_summary(counts: ImportCounts, zh: bool) -> String {
    if zh {
        format!(
            "成功 {}，失败 {}，重复 {}，共 {} 个账户",
            counts.added, counts.failed, counts.duplicates, counts.total
        )
    } else {
        format!(
            "Added {}, failed {}, duplicates {}, total {} accounts",
            counts.added, counts.failed, counts.duplicates, counts.total
        )
    }
}

/// 按页面阶段生成数据页交互保护条件。
fn guard_for_phase(phase: &Phase) -> InteractionGuard {
    InteractionGuard {
        busy: !matches!(phase, Phase::Idle),
        modal: matches!(phase, Phase::ConfirmingClear),
        ..InteractionGuard::default()
    }
}

/// 纯界面状态机：不依赖窗口与实体，便于单测状态迁移和取消路径。
struct Machine {
    phase: Phase,
    feedback: Option<Feedback>,
}

impl Machine {
    fn new() -> Self {
        Self {
            phase: Phase::Idle,
            feedback: None,
        }
    }

    fn busy(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    /// 点击按钮：空闲时只进入选择阶段并返回 Choose；忙时忽略。
    fn choose(&mut self, kind: DialogKind) -> Option<DataEvent> {
        if self.busy()
            || !matches!(
                kind,
                DialogKind::ExportJson | DialogKind::ExportTxt | DialogKind::Import
            )
        {
            return None;
        }
        self.phase = Phase::Choosing(kind);
        self.feedback = None;
        Some(DataEvent::Choose(kind))
    }

    /// 处理原生对话框结果：只接受当前等待类型；取消恢复空闲不写盘。
    fn dialog_result(
        &mut self,
        kind: DialogKind,
        result: Result<Option<PathBuf>, String>,
        zh: bool,
    ) -> DialogOutcome {
        if self.phase != Phase::Choosing(kind) {
            return DialogOutcome::Ignore;
        }
        let labels = Labels::new(zh);
        match result {
            Ok(None) => {
                self.phase = Phase::Idle;
                DialogOutcome::Cancelled
            }
            Err(_) => {
                self.phase = Phase::Idle;
                let text = if matches!(kind, DialogKind::ExportJson | DialogKind::ExportTxt) {
                    labels.export_failed
                } else {
                    labels.import_failed
                };
                self.feedback = Some(Feedback::error(text));
                DialogOutcome::Failed
            }
            Ok(Some(path)) => match kind {
                DialogKind::ExportJson => {
                    self.phase = Phase::Exporting(DialogKind::ExportJson);
                    DialogOutcome::Export(ExportJob {
                        kind,
                        path,
                        format: Format::Json,
                    })
                }
                DialogKind::ExportTxt => {
                    self.phase = Phase::Exporting(DialogKind::ExportTxt);
                    DialogOutcome::Export(ExportJob {
                        kind,
                        path,
                        format: Format::Txt,
                    })
                }
                DialogKind::Import => {
                    self.phase = Phase::ReadingImport;
                    DialogOutcome::Import(path)
                }
                DialogKind::Image => {
                    self.phase = Phase::Idle;
                    self.feedback = Some(Feedback::error(labels.import_failed));
                    DialogOutcome::Failed
                }
            },
        }
    }

    /// 后台导出完成：仅匹配当前导出阶段才更新提示。
    fn export_finished(&mut self, kind: DialogKind, result: Result<(), String>, zh: bool) -> bool {
        if self.phase != Phase::Exporting(kind) {
            return false;
        }
        self.phase = Phase::Idle;
        let labels = Labels::new(zh);
        self.feedback = Some(match result {
            Ok(()) => Feedback::success(labels.saved),
            Err(_) => Feedback::error(labels.export_failed),
        });
        true
    }

    /// 后台导入解析完成：无新增不发写请求；有效项保留坏行号与前置重复后发 Import。
    fn import_loaded(
        &mut self,
        result: Result<data::Import, String>,
        total: usize,
        zh: bool,
    ) -> Option<DataEvent> {
        if self.phase != Phase::ReadingImport {
            return None;
        }
        let labels = Labels::new(zh);
        match result {
            Err(_) => {
                self.phase = Phase::Idle;
                self.feedback = Some(Feedback::error(labels.import_failed));
                None
            }
            Ok(import) => {
                if import.tokens.is_empty() {
                    let counts = no_new_import_counts(&import, total);
                    self.phase = Phase::Idle;
                    self.feedback = Some(Feedback::counts(
                        format_import_summary(counts, zh),
                        counts.added,
                    ));
                    None
                } else {
                    let pending = ImportPending {
                        failed_lines: import.failed_lines,
                        duplicates: import.duplicates,
                    };
                    self.phase = Phase::CommittingImport(pending);
                    self.feedback = None;
                    Some(DataEvent::Import(import.tokens))
                }
            }
        }
    }

    /// 协调者提交完成：导入展示实际计数，清空成功清状态、失败保留固定错误。
    fn committed(
        &mut self,
        result: Result<Option<BatchStats>, String>,
        total: usize,
        zh: bool,
    ) -> bool {
        let labels = Labels::new(zh);
        match self.phase.clone() {
            Phase::CommittingImport(pending) => {
                self.phase = Phase::Idle;
                match result {
                    Ok(Some(stats)) => {
                        let counts = committed_import_counts(&pending, &stats, total);
                        self.feedback = Some(Feedback::counts(
                            format_import_summary(counts, zh),
                            counts.added,
                        ));
                    }
                    Ok(None) | Err(_) => {
                        self.feedback = Some(Feedback::error(labels.import_failed));
                    }
                }
                true
            }
            Phase::Clearing => {
                self.phase = Phase::Idle;
                self.feedback = Some(match result {
                    Ok(_) => Feedback::success(labels.cleared),
                    Err(_) => Feedback::error(labels.clear_failed),
                });
                true
            }
            _ => false,
        }
    }

    /// 打开清空确认；忙时忽略。
    fn open_clear_confirm(&mut self) -> bool {
        if self.busy() {
            return false;
        }
        self.phase = Phase::ConfirmingClear;
        true
    }

    /// 取消清空确认：不写盘、不改变已有提示。
    fn cancel_clear_confirm(&mut self) -> bool {
        if self.phase != Phase::ConfirmingClear {
            return false;
        }
        self.phase = Phase::Idle;
        true
    }

    /// Esc 与取消共用同一恢复路径。
    fn escape(&mut self) -> bool {
        self.cancel_clear_confirm()
    }

    /// 仅在确认后发出 Clear，之后等待提交结果。
    fn confirm_clear(&mut self) -> Option<DataEvent> {
        if self.phase != Phase::ConfirmingClear {
            return None;
        }
        self.phase = Phase::Clearing;
        self.feedback = None;
        Some(DataEvent::Clear)
    }
}

/// 数据页视图。
pub struct DataView {
    vault: Arc<Vault>,
    theme: Theme,
    dark: bool,
    zh: bool,
    focus_handle: FocusHandle,
    pub(super) controls: Controls,
    pub(super) scale: f32,
    confirm_focus: [FocusHandle; 2],
    changed: bool,
    reset_focus: bool,
    machine: Machine,
}

impl DataView {
    pub(super) fn appearance(
        &mut self,
        theme: Theme,
        dark: bool,
        zh: bool,
        cx: &mut Context<Self>,
    ) {
        self.theme = theme;
        self.dark = dark;
        self.zh = zh;
        cx.notify();
    }

    /// 创建设置数据页视图。
    pub fn new(
        vault: Arc<Vault>,
        scale: f32,
        theme: Theme,
        dark: bool,
        zh: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            vault,
            theme,
            dark,
            zh,
            focus_handle: cx.focus_handle(),
            scale,
            controls: Controls::new(
                &[
                    "data-export-json",
                    "data-export-txt",
                    "data-import",
                    "data-clear",
                ],
                cx,
            ),
            confirm_focus: [cx.focus_handle(), cx.focus_handle()],
            changed: false,
            reset_focus: false,
            machine: Machine::new(),
        }
    }

    /// 当前是否处于对话框、导入导出、清空确认或等待提交状态。
    pub fn busy(&self) -> bool {
        self.machine.busy()
    }

    /// 是否存在清空确认模态。
    pub fn modal_open(&self) -> bool {
        matches!(self.machine.phase, Phase::ConfirmingClear)
    }

    /// 读取数据页的交互保护条件：忙碌与清空确认模态。
    pub fn interaction_guard(&self) -> InteractionGuard {
        guard_for_phase(&self.machine.phase)
    }

    /// 数据页是否处于任一交互保护状态。
    #[allow(dead_code)] // 供集成运行时读取，本树仅单测覆盖。
    pub fn interaction_protected(&self) -> bool {
        self.interaction_guard().protected()
    }

    /// 发出 Choose 并进入忙碌；同一时刻只允许一个操作。
    fn choose(&mut self, kind: DialogKind, cx: &mut Context<Self>) {
        if let Some(event) = self.machine.choose(kind) {
            cx.emit(event);
            cx.notify();
        }
    }

    /// 原生对话框返回：取消恢复空闲；确认后后台执行导出或导入解析。
    pub fn file_selected(
        &mut self,
        kind: DialogKind,
        result: Result<Option<PathBuf>, String>,
        cx: &mut Context<Self>,
    ) {
        match self.machine.dialog_result(kind, result, self.zh) {
            DialogOutcome::Ignore => {}
            DialogOutcome::Cancelled | DialogOutcome::Failed => cx.notify(),
            DialogOutcome::Export(job) => {
                let ExportJob { kind, path, format } = job;
                let vault = Arc::clone(&self.vault);
                let background = cx
                    .background_executor()
                    .spawn(async move { data::export(path.as_path(), vault.as_ref(), format) });
                let foreground = cx.spawn(async move |this, cx| {
                    let result = background.await;
                    let _ = this.update(cx, |view, cx| {
                        if view.machine.export_finished(kind, result, view.zh) {
                            cx.notify();
                        }
                    });
                });
                foreground.detach();
                cx.notify();
            }
            DialogOutcome::Import(path) => {
                let vault = Arc::clone(&self.vault);
                let background = cx
                    .background_executor()
                    .spawn(async move { data::read_import(path.as_path(), vault.as_ref()) });
                let foreground = cx.spawn(async move |this, cx| {
                    let result = background.await;
                    let _ = this.update(cx, |view, cx| {
                        let total = view.vault.tokens.len();
                        let event = view.machine.import_loaded(result, total, view.zh);
                        if let Some(event) = event {
                            cx.emit(event);
                        }
                        cx.notify();
                    });
                });
                foreground.detach();
                cx.notify();
            }
        }
    }

    /// 协调者提交完成回交：更新快照并按阶段展示实际结果或固定错误。
    pub fn committed(
        &mut self,
        result: Result<Option<BatchStats>, String>,
        vault: Arc<Vault>,
        cx: &mut Context<Self>,
    ) {
        let total = vault.tokens.len();
        if self.machine.committed(result, total, self.zh) {
            self.vault = vault;
            cx.notify();
        }
    }

    /// 即使账户数相同，新快照也使上次确认失效。
    pub(super) fn vault_changed(&mut self, vault: Arc<Vault>, cx: &mut Context<Self>) {
        if self.modal_open() && !Arc::ptr_eq(&self.vault, &vault) {
            self.changed = true;
            self.reset_focus = true;
            if vault.tokens.is_empty() {
                self.machine.cancel_clear_confirm();
            }
        }
        self.vault = vault;
        cx.notify();
    }

    /// 打开清空二次确认，默认聚焦取消。
    fn open_clear_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.vault.tokens.is_empty() && self.machine.open_clear_confirm() {
            self.changed = false;
            window.focus(&self.confirm_focus[0], cx);
            cx.notify();
        }
    }

    /// 确认框取消或确认：取消只恢复空闲，确认后才发 Clear。
    fn on_confirm_clear(
        &mut self,
        confirmed: bool,
        shown: &Arc<Vault>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.modal_open() || !matches_clear_target(&self.vault, shown) {
            return;
        }
        self.controls
            .focus(self.controls.handle("data-clear"), window, cx);
        if confirmed {
            if let Some(event) = self.machine.confirm_clear() {
                cx.emit(event);
                cx.notify();
            }
        } else if self.machine.cancel_clear_confirm() {
            cx.notify();
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.modal_open() {
            return;
        }
        match event.keystroke.key.as_str() {
            "tab" => {
                cx.stop_propagation();
                if !event.is_held {
                    cycle_confirmation(&self.confirm_focus, window, cx);
                }
            }
            "escape" => {
                cx.stop_propagation();
                if !event.is_held && self.machine.escape() {
                    self.controls
                        .focus(self.controls.handle("data-clear"), window, cx);
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    /// 单个操作行的说明和标题共用可点击区域。
    fn action_button(
        &self,
        id: &'static str,
        label: &'static str,
        description: Option<&'static str>,
        busy: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let dark = self.dark;
        let theme = self.theme;
        let danger = description.is_none();
        let high = theme.high_contrast();
        let muted = if high { theme.text } else { muted_color(dark) };
        let (symbol, ink) = match id {
            "data-export-json" => ("\u{e896}", theme.accent),
            "data-export-txt" => ("\u{e71b}", theme.accent),
            "data-import" => ("\u{e898}", theme.accent),
            _ => ("\u{e74d}", danger_color(dark)),
        };
        let ink = if busy || high { muted } else { ink };
        let text = if danger || busy { ink } else { theme.text };
        let detail = match description {
            Some(detail) => detail.to_owned(),
            None if self.zh => format!("当前共 {} 个本地账户", self.vault.tokens.len()),
            None => format!("Local accounts: {}", self.vault.tokens.len()),
        };
        let button = self
            .controls
            .button(id, !busy, theme.accent)
            .occlude()
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .min_h(px(68. * self.scale))
            .px(px(12.))
            .py(px(12.))
            .gap(px(12.))
            .rounded(px(CARD_RADIUS))
            .when(high, |d| d.border_color(rgba(theme.text)))
            .when(danger && !high && !busy, |d| {
                d.bg(rgba(danger_zone_bg_color(dark)))
            })
            .child(icon_tile(theme, self.scale, symbol, ink, 32.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .w_full()
                            .whitespace_normal()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgba(text))
                            .child(label),
                    )
                    .child(
                        div()
                            .w_full()
                            .whitespace_normal()
                            .text_size(px(12. * self.scale))
                            .line_height(px(18. * self.scale))
                            .text_color(rgba(muted))
                            .child(detail),
                    ),
            )
            .child(glyph(
                "\u{e76c}",
                12. * self.scale,
                if danger { ink } else { muted },
            ));
        if busy {
            button.cursor(CursorStyle::Arrow)
        } else {
            let mut button = button.cursor(CursorStyle::PointingHand);
            if theme.high_contrast() {
                button = button.hover(move |style| style.border_color(rgba(theme.accent)));
            } else if danger {
                let hover = danger_hover_bg(dark);
                button = button.hover(move |style| style.bg(rgba(hover)));
            } else {
                let hover = button_hover_bg(dark);
                button = button.hover(move |style| style.bg(rgba(hover)));
            }
            button
                .active(|style| style.opacity(0.88))
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        }
    }

    fn section_label(&self, label: &'static str, color: u32) -> Div {
        div()
            .flex_none()
            .w_full()
            .px(px(4.))
            .whitespace_normal()
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(rgba(color))
            .text_size(px(13. * self.scale))
            .line_height(px(20. * self.scale))
            .child(label)
    }
}

impl EventEmitter<DataEvent> for DataView {}

impl Render for DataView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.reset_focus) {
            let target = if self.modal_open() {
                &self.confirm_focus[0]
            } else {
                self.controls.handle("data-import")
            };
            window.focus(target, cx);
        }
        let theme = self.theme;
        let dark = self.dark;
        let zh = self.zh;
        let labels = Labels::new(zh);
        let busy = self.machine.busy();
        let high = theme.high_contrast();
        let muted = if high { theme.text } else { muted_color(dark) };
        let success = if high {
            theme.text
        } else {
            success_color(dark)
        };
        let danger = if high { theme.text } else { danger_color(dark) };

        let warning_row = warning(theme, dark, self.scale, labels.warning);

        let mut actions_card = div()
            .flex_none()
            .w_full()
            .rounded(px(CARD_RADIUS))
            .when((theme.card & 0xff) != 0xff || high, |d| {
                d.border_1().border_color(rgba(if high {
                    theme.text
                } else {
                    separator_color(dark)
                }))
            })
            .bg(rgba(theme.card))
            .flex()
            .flex_col();
        for (index, (id, label, kind)) in [
            (
                "data-export-json",
                labels.export_json,
                DialogKind::ExportJson,
            ),
            ("data-export-txt", labels.export_txt, DialogKind::ExportTxt),
            ("data-import", labels.import_file, DialogKind::Import),
        ]
        .into_iter()
        .enumerate()
        {
            if index > 0 && !high {
                actions_card = actions_card.child(
                    div()
                        .flex_none()
                        .h(px(1.))
                        .ml(px(24. + 32. * self.scale))
                        .mr(px(12.))
                        .bg(rgba(separator_color(dark))),
                );
            }
            actions_card = actions_card.child(self.action_button(
                id,
                label,
                Some(labels.descriptions[index]),
                busy,
                cx,
                move |view, _, cx| view.choose(kind, cx),
            ));
        }

        let clear_button = self.action_button(
            "data-clear",
            labels.clear_all,
            None,
            busy || self.vault.tokens.is_empty(),
            cx,
            |view, window, cx| view.open_clear_confirm(window, cx),
        );
        let danger_zone = div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(self.section_label(labels.danger_title, if busy { muted } else { danger }))
            .child(clear_button);

        let mut body = div()
            .id("data-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.controls.scroll)
            .px(px(CONTENT_PADDING_X))
            .pt(px(CONTENT_PADDING_Y))
            .pb(px(CONTENT_PADDING_BOTTOM))
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(warning_row)
            .child(
                self.section_label(
                    if zh {
                        "备份与迁移"
                    } else {
                        "Backup and migration"
                    },
                    theme.text,
                )
                .mt(px(8.)),
            )
            .child(actions_card);

        if let Some(feedback) = self.machine.feedback.as_ref() {
            let color = match feedback.tone {
                Tone::Info => muted,
                Tone::Success => success,
                Tone::Error => danger,
            };
            body = body.child(
                div()
                    .id("data-feedback")
                    .flex_none()
                    .w_full()
                    .whitespace_normal()
                    .text_size(px(12. * self.scale))
                    .line_height(px(18. * self.scale))
                    .text_color(rgba(color))
                    .child(feedback.text.clone()),
            );
        }

        body = body.child(
            div()
                .flex_none()
                .w_full()
                .pt(px(ZONE_GAP - GAP))
                .child(danger_zone),
        );

        let mut root = div()
            .id("data-view")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus_handle)
            .font_family(FONT_FAMILY)
            .text_size(px(FONT_SIZE * self.scale))
            .line_height(px(LINE_HEIGHT * self.scale))
            .text_color(rgba(theme.text))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(body);

        if matches!(self.machine.phase, Phase::ConfirmingClear) {
            let weak = cx.weak_entity();
            let shown = self.vault.clone();
            let confirm = overlays::confirm(
                labels.clear_confirm_title.to_owned(),
                clear_body(shown.tokens.len(), zh, self.changed),
                labels.clear_all.to_owned(),
                labels.cancel.to_owned(),
                theme,
                false,
                self.scale,
                &self.confirm_focus,
                move |confirmed, window, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        view.on_confirm_clear(confirmed, &shown, window, cx)
                    });
                },
            );
            root = root.child(confirm);
        }

        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::vault::BatchStats;
    use keyden_core::base32;

    fn token(issuer: &str) -> Token {
        let secret = base32::encode(format!("data-view-{issuer}").as_bytes());
        Token::new(issuer, "user@example.test", "", &secret)
    }

    fn expect_choose(event: Option<DataEvent>, kind: DialogKind) {
        match event {
            Some(DataEvent::Choose(actual)) => assert_eq!(actual, kind),
            _ => panic!("应发出 Choose 事件"),
        }
    }

    fn expect_clear(event: Option<DataEvent>) {
        assert!(matches!(event, Some(DataEvent::Clear)), "应发出 Clear 事件");
    }

    #[test]
    fn import_counts_five_plus_two_equals_seven() {
        let pending = ImportPending {
            failed_lines: Vec::new(),
            duplicates: 5,
        };
        let stats = BatchStats {
            added: vec![0, 1],
            duplicates: Vec::new(),
            failed: Vec::new(),
        };
        let counts = committed_import_counts(&pending, &stats, 7);
        assert_eq!(
            counts,
            ImportCounts {
                added: 2,
                failed: 0,
                duplicates: 5,
                total: 7,
            }
        );
        assert_eq!(counts.added + 5, counts.total, "原有 5 加新增 2 应等于 7");

        let no_new = data::Import {
            tokens: Vec::new(),
            failed_lines: vec![3, 8],
            duplicates: 4,
        };
        assert_eq!(
            no_new_import_counts(&no_new, 5),
            ImportCounts {
                added: 0,
                failed: 2,
                duplicates: 4,
                total: 5,
            }
        );
    }

    #[test]
    fn import_counts_keep_original_bad_lines_and_pre_duplicates() {
        let pending = ImportPending {
            failed_lines: vec![3, 8],
            duplicates: 2,
        };
        assert_eq!(pending.failed_lines, vec![3, 8]);
        let stats = BatchStats {
            added: vec![0, 3],
            duplicates: vec![1],
            failed: vec![2],
        };
        let counts = committed_import_counts(&pending, &stats, 8);
        assert_eq!(
            counts,
            ImportCounts {
                added: 2,
                failed: 3,
                duplicates: 3,
                total: 8,
            }
        );
        assert_eq!(
            format_import_summary(counts, true),
            "成功 2，失败 3，重复 3，共 8 个账户"
        );
        assert_eq!(
            format_import_summary(counts, false),
            "Added 2, failed 3, duplicates 3, total 8 accounts"
        );
    }

    #[test]
    fn choose_cancel_and_error_restore_idle() {
        let mut machine = Machine::new();
        assert!(!machine.busy());

        expect_choose(
            machine.choose(DialogKind::ExportJson),
            DialogKind::ExportJson,
        );
        assert!(machine.busy());
        assert!(matches!(
            machine.phase,
            Phase::Choosing(DialogKind::ExportJson)
        ));

        // 忙时重复点击与错配回调均忽略。
        assert!(machine.choose(DialogKind::Import).is_none());
        assert!(matches!(
            machine.dialog_result(DialogKind::Import, Ok(None), true),
            DialogOutcome::Ignore
        ));
        assert!(machine.busy());

        // 取消恢复空闲且不产生提示或写盘。
        assert!(matches!(
            machine.dialog_result(DialogKind::ExportJson, Ok(None), true),
            DialogOutcome::Cancelled
        ));
        assert!(!machine.busy());
        assert!(machine.feedback.is_none());

        // 对话框错误只显示固定本地化文本，不携带原始错误码。
        expect_choose(machine.choose(DialogKind::Import), DialogKind::Import);
        assert!(matches!(
            machine.dialog_result(
                DialogKind::Import,
                Err("file_dialog_show_failed".to_owned()),
                true,
            ),
            DialogOutcome::Failed
        ));
        assert!(!machine.busy());
        let feedback = machine.feedback.as_ref().expect("应显示固定错误");
        assert_eq!(feedback.tone, Tone::Error);
        assert_eq!(feedback.text, "导入失败，请重试");
        assert!(!feedback.text.contains("file_dialog"));

        expect_choose(machine.choose(DialogKind::ExportTxt), DialogKind::ExportTxt);
        assert!(matches!(
            machine.dialog_result(DialogKind::ExportTxt, Err("x".to_owned()), false),
            DialogOutcome::Failed
        ));
        assert_eq!(
            machine.feedback.as_ref().expect("应显示固定错误").text,
            "Export failed, please try again"
        );
    }

    #[test]
    fn export_path_runs_once_and_finishes_with_fixed_message() {
        let mut machine = Machine::new();
        expect_choose(
            machine.choose(DialogKind::ExportJson),
            DialogKind::ExportJson,
        );
        let outcome = machine.dialog_result(
            DialogKind::ExportJson,
            Ok(Some(PathBuf::from("synthetic-backup.json"))),
            true,
        );
        let job = match outcome {
            DialogOutcome::Export(job) => job,
            _ => panic!("确认路径应进入导出任务"),
        };
        assert_eq!(job.kind, DialogKind::ExportJson);
        assert_eq!(job.path, PathBuf::from("synthetic-backup.json"));
        assert!(matches!(job.format, Format::Json));
        assert!(machine.busy());
        assert!(matches!(
            machine.phase,
            Phase::Exporting(DialogKind::ExportJson)
        ));

        // 导出中重复回调与再次点击均不产生新任务。
        assert!(matches!(
            machine.dialog_result(
                DialogKind::ExportJson,
                Ok(Some(PathBuf::from("second.json"))),
                true,
            ),
            DialogOutcome::Ignore
        ));
        assert!(machine.choose(DialogKind::ExportTxt).is_none());

        assert!(machine.export_finished(DialogKind::ExportJson, Ok(()), true));
        assert!(!machine.busy());
        assert_eq!(
            machine.feedback.as_ref().expect("应显示成功提示").text,
            "已保存"
        );
        // 迟到的重复完成回调不覆盖现有提示。
        assert!(!machine.export_finished(DialogKind::ExportJson, Err("late".to_owned()), true));
        assert_eq!(
            machine.feedback.as_ref().expect("应保留成功提示").text,
            "已保存"
        );
    }

    #[test]
    fn import_with_no_new_tokens_does_not_emit_write() {
        let mut machine = Machine::new();
        expect_choose(machine.choose(DialogKind::Import), DialogKind::Import);
        assert!(matches!(
            machine.dialog_result(
                DialogKind::Import,
                Ok(Some(PathBuf::from("backup.txt"))),
                true,
            ),
            DialogOutcome::Import(_)
        ));
        assert!(matches!(machine.phase, Phase::ReadingImport));
        assert!(machine.busy());

        let parsed = data::Import {
            tokens: Vec::new(),
            failed_lines: vec![3, 8],
            duplicates: 3,
        };
        let event = machine.import_loaded(Ok(parsed), 5, true);
        assert!(event.is_none(), "无新增不应发出 Import 写请求");
        assert!(!machine.busy());
        assert!(matches!(machine.phase, Phase::Idle));
        let feedback = machine.feedback.as_ref().expect("应显示汇总");
        assert_eq!(feedback.tone, Tone::Info);
        assert_eq!(feedback.text, "成功 0，失败 2，重复 3，共 5 个账户");
    }

    #[test]
    fn valid_import_awaits_commit_then_reports_actual_counts() {
        let mut machine = Machine::new();
        expect_choose(machine.choose(DialogKind::Import), DialogKind::Import);
        let outcome = machine.dialog_result(
            DialogKind::Import,
            Ok(Some(PathBuf::from("backup.json"))),
            true,
        );
        assert!(matches!(outcome, DialogOutcome::Import(_)));

        let parsed = data::Import {
            tokens: vec![token("new-one"), token("new-two")],
            failed_lines: Vec::new(),
            duplicates: 5,
        };
        let event = machine.import_loaded(Ok(parsed), 5, true);
        match event {
            Some(DataEvent::Import(tokens)) => assert_eq!(tokens.len(), 2),
            _ => panic!("有效项应发出 Import 事件"),
        }
        assert!(machine.busy(), "等待提交期间保持忙碌");
        assert!(machine.feedback.is_none(), "提交前不展示最终计数");
        let pending = match &machine.phase {
            Phase::CommittingImport(pending) => pending.clone(),
            _ => panic!("应进入等待提交阶段"),
        };
        assert_eq!(pending.duplicates, 5);
        assert!(pending.failed_lines.is_empty());

        let stats = BatchStats {
            added: vec![0, 1],
            duplicates: Vec::new(),
            failed: Vec::new(),
        };
        assert!(machine.committed(Ok(Some(stats)), 7, true));
        assert!(!machine.busy());
        assert!(matches!(machine.phase, Phase::Idle));
        let feedback = machine.feedback.as_ref().expect("应展示最终计数");
        assert_eq!(feedback.tone, Tone::Success);
        assert_eq!(feedback.text, "成功 2，失败 0，重复 5，共 7 个账户");
    }

    #[test]
    fn import_commit_failure_keeps_fixed_error() {
        let mut machine = Machine::new();
        expect_choose(machine.choose(DialogKind::Import), DialogKind::Import);
        assert!(matches!(
            machine.dialog_result(
                DialogKind::Import,
                Ok(Some(PathBuf::from("backup.txt"))),
                true,
            ),
            DialogOutcome::Import(_)
        ));
        let parsed = data::Import {
            tokens: vec![token("new-one")],
            failed_lines: vec![3, 8],
            duplicates: 2,
        };
        match machine.import_loaded(Ok(parsed), 5, true) {
            Some(DataEvent::Import(tokens)) => assert_eq!(tokens.len(), 1),
            _ => panic!("有效项应发出 Import 事件"),
        }
        let pending = match &machine.phase {
            Phase::CommittingImport(pending) => pending.clone(),
            _ => panic!("应进入等待提交阶段"),
        };
        assert_eq!(pending.failed_lines, vec![3, 8]);
        assert_eq!(pending.duplicates, 2);

        assert!(machine.committed(Err("save failed".to_owned()), 5, true));
        assert!(!machine.busy());
        assert!(matches!(machine.phase, Phase::Idle));
        let feedback = machine.feedback.as_ref().expect("应显示失败文本");
        assert_eq!(feedback.tone, Tone::Error);
        assert_eq!(feedback.text, "导入失败，请重试");
        assert!(!feedback.text.contains("save failed"));
    }

    #[test]
    fn clear_confirm_cancel_escape_and_commit_states() {
        let mut machine = Machine::new();
        assert!(machine.open_clear_confirm());
        assert!(machine.busy());
        assert!(matches!(machine.phase, Phase::ConfirmingClear));
        assert!(machine.choose(DialogKind::ExportJson).is_none());
        assert!(machine.escape(), "Esc 应取消确认");
        assert!(!machine.busy());
        assert!(matches!(machine.phase, Phase::Idle));
        assert!(machine.confirm_clear().is_none(), "取消后不应发出 Clear");
        assert!(machine.feedback.is_none());

        // 界面取消按钮与遮罩按下走同一取消路径。
        assert!(machine.open_clear_confirm());
        assert!(machine.cancel_clear_confirm());
        assert!(!machine.busy());
        assert!(machine.confirm_clear().is_none());

        // 只有点击确认才发出 Clear；失败保留错误并恢复空闲。
        assert!(machine.open_clear_confirm());
        expect_clear(machine.confirm_clear());
        assert!(matches!(machine.phase, Phase::Clearing));
        assert!(machine.busy());
        assert!(machine.committed(Err("save failed".to_owned()), 5, true));
        assert!(!machine.busy());
        let failed = machine.feedback.as_ref().expect("应保留清空失败提示");
        assert_eq!(failed.tone, Tone::Error);
        assert_eq!(failed.text, "清空失败，请重试");
        assert!(!failed.text.contains("save failed"));

        // 再次确认成功后清空状态并显示完成提示。
        assert!(machine.open_clear_confirm());
        expect_clear(machine.confirm_clear());
        assert!(machine.committed(Ok(None), 0, true));
        assert!(!machine.busy());
        assert!(matches!(machine.phase, Phase::Idle));
        let cleared = machine.feedback.as_ref().expect("应显示清空成功");
        assert_eq!(cleared.tone, Tone::Success);
        assert_eq!(cleared.text, "已清空");
    }

    #[test]
    fn clear_requires_the_same_nonempty_snapshot_even_when_counts_match() {
        let mut vault = Vault::new();
        vault.tokens.push(token("first"));
        let current = Arc::new(vault);
        let old = current.clone();
        assert!(matches_clear_target(&current, &old));
        let updated = Arc::new(current.as_ref().clone());
        assert!(!matches_clear_target(&updated, &old));
        let empty = Arc::new(Vault::new());
        assert!(!matches_clear_target(&empty, &empty));
    }

    #[test]
    fn clear_confirm_body_matches_push_semantics() {
        let zh = Labels::new(true);
        let en = Labels::new(false);
        assert_eq!(
            zh.clear_confirm_body,
            "将删除全部本地账户。普通推送会保留非空远端备份；强制推送会覆盖远端。"
        );
        assert_eq!(
            en.clear_confirm_body,
            "All local accounts will be deleted. A normal push protects a non-empty remote backup. Force push overwrites it."
        );
        assert!(zh.clear_confirm_body.contains("保留非空远端备份"));
        assert!(zh.clear_confirm_body.contains("强制推送会覆盖远端"));
        assert!(en
            .clear_confirm_body
            .contains("normal push protects a non-empty remote backup"));
        assert!(en.clear_confirm_body.contains("Force push overwrites it"));
    }

    #[test]
    fn labels_are_fixed_and_localized() {
        let zh = Labels::new(true);
        let en = Labels::new(false);
        assert_eq!(zh.warning, "明文备份包含密钥，请妥善保管");
        assert_eq!(en.warning, "Plaintext backups contain secrets.");
        assert!(en.warning.ends_with('.'));
        assert!(!en.warning.contains("safe"));
        assert_eq!(zh.export_json, "导出完整备份");
        assert_eq!(zh.export_txt, "导出验证器链接");
        assert_eq!(zh.clear_all, "清空本地账户");
        assert_eq!(en.export_json, "Export full backup");
        assert_eq!(en.export_txt, "Export authenticator links");
        assert_eq!(en.clear_all, "Clear local accounts");
        for labels in [zh, en] {
            assert!(labels.descriptions[0].contains("JSON"));
            assert!(labels.descriptions[1].contains("TXT"));
            assert!(
                labels.descriptions[2].contains("TXT") && labels.descriptions[2].contains("JSON")
            );
        }
        assert!(clear_body(23, true, false).contains("23 个账户"));
        assert!(clear_body(15, true, true).contains("重新确认"));
        assert!(clear_body(1, false, true).contains("Confirm again"));
        assert_ne!(zh.danger_title, en.danger_title);
        for (zh_text, en_text) in [
            (zh.export_failed, en.export_failed),
            (zh.import_failed, en.import_failed),
            (zh.clear_failed, en.clear_failed),
        ] {
            assert_ne!(zh_text, en_text);
            assert!(!zh_text.contains("failed"));
            assert!(!en_text.is_empty());
        }
    }

    #[test]
    fn interaction_guard_tracks_busy_and_confirm_modal() {
        let idle = guard_for_phase(&Phase::Idle);
        assert!(!idle.protected());
        assert!(!idle.blocks_navigation());
        for phase in [
            Phase::Choosing(DialogKind::ExportJson),
            Phase::Exporting(DialogKind::ExportTxt),
            Phase::ReadingImport,
            Phase::Clearing,
        ] {
            let guard = guard_for_phase(&phase);
            assert!(guard.busy, "{phase:?} 应为忙碌");
            assert!(!guard.modal);
            assert!(guard.protected());
            assert!(guard.blocks_navigation());
        }
        let confirm = guard_for_phase(&Phase::ConfirmingClear);
        assert!(confirm.busy && confirm.modal);
        assert!(confirm.protected());
        assert!(confirm.blocks_navigation());
    }
}
