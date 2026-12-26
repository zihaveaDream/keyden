//! 主面板与运行时之间的窗口协调子模块：保护状态同步、焦点/悬停转发、
//! 位置持久化入口与本地化可恢复提示。原生 Win32 操作全部留在平台层。

use super::preferences::{minimum_logical_size, should_persist_manual_size};
use super::*;
use crate::platform::windows::panel::InteractionProtection;
use crate::services::preferences::{Edit, WindowPositionRecord};
use crate::ui::theme::InteractionGuard;

/// 运行时可恢复错误的固定提示种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowNotice {
    /// 位置记录损坏/不可读，已按默认位置显示且保留原件。
    PositionLoadFailed,
    /// 位置写入底层失败，当前会话仍可移动。
    PositionSaveFailed,
    /// 恢复默认位置排队或写盘失败。
    PositionResetFailed,
    /// 恢复默认位置成功。
    PositionResetDone,
    /// 原生窗口层级、显隐、计时、动画或指示线操作失败。
    WindowOperationFailed,
    /// 图钉层级切换未生效。
    PinFailed,
    /// 原生事件队列溢出，已合并/保留关键事件。
    EventQueueOverflow,
    /// 面板事件通道关闭，托盘入口仍可恢复。
    EventChannelClosed,
}

impl WindowNotice {
    /// 返回固定文案与提示类型；不携带任何路径、账户或原始错误内容。
    fn message(self) -> (&'static str, ToastKind) {
        match self {
            Self::PositionLoadFailed => (MSG_POSITION_LOAD_FAILED, ToastKind::Error),
            Self::PositionSaveFailed => (MSG_POSITION_SAVE_FAILED, ToastKind::Error),
            Self::PositionResetFailed => (MSG_POSITION_RESET_FAILED, ToastKind::Error),
            Self::PositionResetDone => (MSG_POSITION_RESET_DONE, ToastKind::Info),
            Self::WindowOperationFailed => (MSG_WINDOW_OPERATION_FAILED, ToastKind::Error),
            Self::PinFailed => (MSG_PIN_FAILED, ToastKind::Error),
            Self::EventQueueOverflow => (MSG_EVENT_OVERFLOW, ToastKind::Error),
            Self::EventChannelClosed => (MSG_EVENT_CHANNEL_CLOSED, ToastKind::Error),
        }
    }
}

/// 组合交互保护所需的界面输入；纯数据便于回归验证状态变化。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ProtectionParts {
    pub window_active: bool,
    pub search_copy_suppressed: bool,
    pub search: InteractionGuard,
    pub editor: InteractionGuard,
    pub add: InteractionGuard,
    pub settings: InteractionGuard,
    pub menu_open: bool,
    pub delete_confirm: bool,
    pub editor_open: bool,
    pub file_dialog: bool,
    pub saving: bool,
    pub submitting: bool,
    pub account_dragging: bool,
}

/// 合并页内保护：编辑、组合、拖动与录制只在窗口激活时生效，避免失焦后
/// GPUI 焦点句柄未失效导致非空文本永久阻止收起；菜单、模态、文件框与
/// 异步提交无论窗口激活与否都保持保护。
fn merge_page_guard(target: &mut InteractionGuard, field: InteractionGuard, active: bool) {
    target.modal |= field.modal;
    target.busy |= field.busy;
    if active {
        target.recording |= field.recording;
        target.dragging |= field.dragging;
        target.editing |= field.editing;
        target.composing |= field.composing;
    }
}

/// 由界面状态组合原生交互保护；空搜索框不产生保护，复制后的静态搜索词
/// 在抑制标记生效时也不再阻止贴边收起。
pub(super) fn compose_protection(parts: ProtectionParts) -> InteractionProtection {
    let mut guard = InteractionGuard::default();
    if parts.window_active && !parts.search_copy_suppressed {
        merge_page_guard(&mut guard, parts.search, true);
    }
    merge_page_guard(&mut guard, parts.editor, parts.window_active);
    merge_page_guard(&mut guard, parts.add, parts.window_active);
    merge_page_guard(&mut guard, parts.settings, parts.window_active);
    InteractionProtection {
        menu_open: parts.menu_open,
        modal_open: guard.modal || parts.delete_confirm || parts.editor_open,
        file_dialog_open: parts.file_dialog,
        ime_composing: guard.composing,
        selection_dragging: guard.dragging,
        account_reordering: parts.account_dragging,
        window_move_resize: false,
        hotkey_recording: guard.recording,
        pending_commit: guard.busy || parts.saving || parts.submitting,
        text_editing: guard.editing,
    }
}

impl Panel {
    /// 短时切换保留热页，持续隐藏后只执行一次。重开时取消，忙碌时跳过。
    pub(super) fn schedule_idle_trim(&mut self, cx: &mut Context<Self>) {
        let generation = self.visibility_generation;
        self.idle_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(10))
                .await;
            let _ = this.update(cx, |panel, cx| {
                let busy = panel.saving
                    || panel.pages.busy(cx)
                    || panel.qr_downloading
                    || panel.updating
                    || panel.cloud.read(cx).busy();
                if may_trim_idle(generation, panel.visibility_generation, panel.visible, busy) {
                    if let Err(error) = system::trim_idle_pages() {
                        eprintln!("keyden: trim inactive pages: {}", error.code());
                    }
                }
            });
        }));
    }

    /// 面板当前是否处于可见内容状态。
    pub(crate) fn is_content_visible(&self) -> bool {
        self.visible
    }

    /// 复查任务完成到运行时取出消息之间，窗口可能已重开、激活、置顶或进入交互。
    pub(crate) fn accepts_auto_hide(&self, generation: u64, window: &Window, cx: &App) -> bool {
        self.visible
            && self.visibility_generation == generation
            && !window.is_window_active()
            && !self.auto_hide_paused(window, cx)
    }

    /// 读取私有窗口位置记录的内存副本；None 表示跟随托盘或已重置。
    pub(crate) fn window_position_record(&self) -> Option<WindowPositionRecord> {
        self.prefs.window_position().cloned()
    }

    /// 当前字号下的最小合法逻辑窗口尺寸，用于校验手动缩放结果。
    pub(crate) fn minimum_window_logical_size(&self) -> (u32, u32) {
        minimum_logical_size(self.prefs.settings())
    }

    /// 仅由真实用户缩放结束写入逻辑客户区尺寸；与已有设置相同或无效时跳过，
    /// 写入失败给出固定本地化提示且不改变当前窗口尺寸。
    pub(crate) fn apply_manual_window_size(
        &mut self,
        logical: (u32, u32),
        cx: &mut Context<Self>,
    ) -> bool {
        let settings = self.prefs.settings();
        let minimum = minimum_logical_size(settings);
        if logical.0 < minimum.0 || logical.1 < minimum.1 {
            return false;
        }
        if !should_persist_manual_size(settings, logical) {
            return true;
        }
        match self
            .prefs
            .apply(Edit::Size(f64::from(logical.0), f64::from(logical.1)))
        {
            Ok(()) => true,
            Err(_) => {
                self.show_feedback(MSG_SAVE_FAILED, ToastKind::Error, cx);
                false
            }
        }
    }

    /// 是否存在加载位置记录时的受保护错误（原件保留至显式恢复默认）。
    pub(crate) fn has_window_position_error(&self) -> bool {
        self.prefs.window_position_error().is_some()
    }

    /// 保存用户拖动落点记录；底层写盘未确认时反馈固定本地化错误。
    pub(crate) fn apply_window_position(
        &mut self,
        record: WindowPositionRecord,
        cx: &mut Context<Self>,
    ) {
        self.position_feedback = None;
        if self.prefs.apply_window_position(record).is_err() {
            self.show_window_notice(WindowNotice::PositionSaveFailed, cx);
            return;
        }
        self.await_position_write(false, cx);
    }

    /// 重置内存与磁盘位置记录并反馈结果；保留页面、图钉、尺寸与其余偏好。
    pub(crate) fn reset_window_position_prefs(&mut self, cx: &mut Context<Self>) -> bool {
        self.position_feedback = None;
        if self.prefs.reset_window_position().is_err() {
            self.show_window_notice(WindowNotice::PositionResetFailed, cx);
            return false;
        }
        self.await_position_write(true, cx);
        true
    }

    /// 新一次移动或重置只取消旧提示，单写线程仍按入队顺序处理全部位置变更。
    fn await_position_write(&mut self, reset: bool, cx: &mut Context<Self>) {
        let failed = if reset {
            WindowNotice::PositionResetFailed
        } else {
            WindowNotice::PositionSaveFailed
        };
        let Ok(reply) = self.prefs.request_flush() else {
            self.show_window_notice(failed, cx);
            return;
        };
        self.position_feedback = Some(cx.spawn(async move |this, cx| {
            let notice = match reply.recv().await {
                Ok(Ok(())) if reset => WindowNotice::PositionResetDone,
                Ok(Ok(())) => return,
                _ => failed,
            };
            let _ = this.update(cx, |panel, cx| panel.show_window_notice(notice, cx));
        }));
    }

    /// 显示固定本地化提示；不携带路径或原始错误细节。
    pub(crate) fn show_window_notice(&mut self, notice: WindowNotice, cx: &mut Context<Self>) {
        let (message, kind) = notice.message();
        self.show_feedback(message, kind, cx);
    }

    /// 订阅的图钉事件：只向运行时投递请求，不改动本地置顶状态。
    pub(super) fn on_toggle_window_pin(&mut self, cx: &mut Context<Self>) {
        self.blur_task = None;
        self.visibility_generation = self.visibility_generation.wrapping_add(1);
        if self.tx.try_send(Action::ToggleWindowPin).is_err() {
            self.show_window_notice(WindowNotice::WindowOperationFailed, cx);
        }
    }

    /// 设置页重置入口：转发内部重置动作，由运行时排空写入并回正窗口位置。
    pub(super) fn send_reset_window_position(&mut self, cx: &mut Context<Self>) {
        if self.tx.try_send(Action::ResetWindowPosition).is_err() {
            self.show_window_notice(WindowNotice::PositionResetFailed, cx);
        }
    }

    /// 输入框发生编辑/选区/组合变化时清除复制抑制并请求下一帧同步保护。
    pub(super) fn on_search_input_activity(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        self.search_copy_suppressed = false;
        self.mark_window_protection_dirty(cx);
    }

    /// Ctrl+C 完成搜索框复制后，静态搜索词不再构成持续贴边保护。
    pub(super) fn on_search_copy_shortcut(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let focused = self.search.read(cx).focus_handle(cx).is_focused(window);
        if focused && !self.search_copy_suppressed {
            self.search_copy_suppressed = true;
            self.sync_window_protection(window, cx);
        }
    }

    /// 页面/子实体状态变化时请求重绘，由渲染统一比较并同步保护条件。
    pub(super) fn mark_window_protection_dirty(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    /// 计算当前界面交互保护快照。
    pub(crate) fn current_interaction_protection(
        &self,
        window: &Window,
        cx: &App,
    ) -> InteractionProtection {
        let active = window.is_window_active();
        let search = self.search.read(cx).interaction_guard(window);
        let editor = self
            .editor
            .as_ref()
            .map(|session| session.editor.read(cx).interaction_guard(window, cx))
            .unwrap_or_default();
        let add = self
            .pages
            .add
            .as_ref()
            .map(|page| page.read(cx).interaction_guard(window, cx))
            .unwrap_or_default();
        let settings = self
            .pages
            .settings
            .as_ref()
            .map(|page| page.read(cx).interaction_guard(window, cx))
            .unwrap_or_default();
        compose_protection(ProtectionParts {
            window_active: active,
            search_copy_suppressed: self.search_copy_suppressed,
            search,
            editor,
            add,
            settings,
            menu_open: self.menu_open
                || self.context_menu.is_some()
                || self.group_menu_anchor.is_some(),
            delete_confirm: self.delete_confirm.is_some(),
            editor_open: self.editor.is_some(),
            file_dialog: self.pages.dialog,
            saving: self.saving,
            submitting: self.pages.submitting || self.copy.waiting(),
            account_dragging: cx.has_active_drag(),
        })
    }

    /// 仅当保护条件与上次发送不同才投递运行时动作，避免重复通知与无谓重绘。
    pub(super) fn sync_window_protection(&mut self, window: &Window, cx: &mut Context<Self>) {
        let protection = self.current_interaction_protection(window, cx);
        if self.window_protection == Some(protection) {
            return;
        }
        if self
            .tx
            .try_send(Action::PanelProtection(protection))
            .is_ok()
        {
            self.window_protection = Some(protection);
        }
    }

    /// 原生托盘菜单状态变化后立即重算交互保护，避免菜单期间自动收起。
    pub(crate) fn apply_menu_state(&mut self, open: bool, window: &Window, cx: &mut Context<Self>) {
        self.menu_open = open;
        self.sync_window_protection(window, cx);
    }

    /// 窗口激活变化：普通失焦保留既有宽限复查；图钉、停靠或已受保护时
    /// 把失焦交给状态机记录，保护解除后统一重判。
    pub(super) fn on_window_activation_changed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.is_window_active() {
            // 即使旧回调已投递，再次切回后也要重新计算失焦宽限。
            self.visibility_generation = self.visibility_generation.wrapping_add(1);
            self.blur_task = None;
            self.sync_window_protection(window, cx);
            let _ = self.tx.try_send(Action::PanelFocus(true));
            return;
        }
        // 窗口失焦时收起账户右键菜单与分组菜单；原生托盘菜单打开标记保持独立。
        let menu_closed =
            self.context_menu.take().is_some() | self.group_menu_anchor.take().is_some();
        if menu_closed {
            self.focus_search_pending = true;
            cx.notify();
        }
        self.sync_window_protection(window, cx);
        if !self.visible {
            self.blur_task = None;
            return;
        }
        let protection = self.current_interaction_protection(window, cx);
        if self.pages.dialog || self.window_pinned || self.docked || protection.is_protected() {
            // 保护/图钉/停靠期间失焦立即通知状态机记录，不提前隐藏；
            // 保护解除或取消图钉后由状态机重新判断并计时。
            self.blur_task = None;
            let _ = self.tx.try_send(Action::PanelFocus(false));
            return;
        }
        if !blur_should_hide(self.blur_guard(cx)) {
            self.blur_task = None;
            return;
        }
        let wait_ms = blur_wait_ms(self.shown_at);
        let generation = self.visibility_generation;
        self.blur_task = None;
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(wait_ms))
                .await;
            let active = match cx.update(|window, _| window.is_window_active()) {
                Ok(active) => active,
                Err(_) => return,
            };
            if active {
                return;
            }
            let _ = this.update(cx, |panel, cx| {
                if !panel.visible || panel.visibility_generation != generation {
                    return;
                }
                if !blur_should_hide(panel.blur_guard(cx)) {
                    return;
                }
                let _ = panel.tx.try_send(Action::AutoHide(generation));
            });
        });
        self.blur_task = Some(task);
    }
}

fn may_trim_idle(scheduled: u64, current: u64, visible: bool, busy: bool) -> bool {
    scheduled == current && !visible && !busy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_trim_skips_reopened_rehidden_and_busy_panels() {
        assert!(may_trim_idle(3, 3, false, false));
        assert!(!may_trim_idle(3, 3, true, false));
        assert!(!may_trim_idle(3, 5, false, false));
        assert!(!may_trim_idle(3, 3, false, true));
    }

    fn active_search_guard() -> InteractionGuard {
        InteractionGuard {
            editing: true,
            composing: true,
            dragging: true,
            ..InteractionGuard::default()
        }
    }

    #[test]
    fn 空搜索框不产生保护而真实编辑组合与选区会保护() {
        let empty = compose_protection(ProtectionParts {
            window_active: true,
            ..ProtectionParts::default()
        });
        assert!(!empty.is_protected());

        let editing = compose_protection(ProtectionParts {
            window_active: true,
            search: InteractionGuard {
                editing: true,
                ..InteractionGuard::default()
            },
            ..ProtectionParts::default()
        });
        assert!(editing.text_editing);
        assert!(editing.is_protected());

        let composing = compose_protection(ProtectionParts {
            window_active: true,
            search: active_search_guard(),
            ..ProtectionParts::default()
        });
        assert!(composing.ime_composing);
        assert!(composing.selection_dragging);
        assert!(composing.is_protected());
    }

    #[test]
    fn 切出或复制完成后的静态搜索词不再持续保护() {
        // 失焦时 GPUI 焦点句柄可能仍为 focused，界面保护必须按窗口激活态收敛。
        let inactive = compose_protection(ProtectionParts {
            window_active: false,
            search: active_search_guard(),
            ..ProtectionParts::default()
        });
        assert!(!inactive.text_editing);
        assert!(!inactive.ime_composing);
        assert!(!inactive.selection_dragging);
        assert!(!inactive.is_protected());

        // Ctrl+C 后即使搜索词非空、窗口仍激活也不再保护。
        let copied = compose_protection(ProtectionParts {
            window_active: true,
            search_copy_suppressed: true,
            search: active_search_guard(),
            ..ProtectionParts::default()
        });
        assert!(!copied.is_protected());

        // 菜单、弹层、文件框与异步提交在切出后仍保持保护。
        let persistent = compose_protection(ProtectionParts {
            window_active: false,
            menu_open: true,
            delete_confirm: true,
            file_dialog: true,
            saving: true,
            settings: InteractionGuard {
                busy: true,
                recording: true,
                editing: true,
                ..InteractionGuard::default()
            },
            ..ProtectionParts::default()
        });
        assert!(persistent.menu_open);
        assert!(persistent.modal_open);
        assert!(persistent.file_dialog_open);
        assert!(persistent.pending_commit);
        // 页内编辑/录制随窗口失焦释放，但忙碌保持。
        assert!(!persistent.hotkey_recording);
        assert!(!persistent.text_editing);
        assert!(persistent.is_protected());

        // 保护解除后回到默认可收起状态。
        let released = compose_protection(ProtectionParts::default());
        assert!(!released.is_protected());
    }

    #[test]
    fn 拖动账户与页内组合输入映射到独立保护字段() {
        let protection = compose_protection(ProtectionParts {
            window_active: true,
            account_dragging: true,
            add: InteractionGuard {
                composing: true,
                busy: true,
                ..InteractionGuard::default()
            },
            ..ProtectionParts::default()
        });
        assert!(protection.account_reordering);
        assert!(protection.ime_composing);
        assert!(protection.pending_commit);
        // 原生移动缩放由平台子类合并，界面层不重复置位。
        assert!(!protection.window_move_resize);
    }
}
