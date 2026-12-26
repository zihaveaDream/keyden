//! 同步设置：根据已保存的配置显示下一步，保留未提交草稿和会话进度。
//! 仅绘制并发出事件；网络、凭据、文件与同步队列均由协调者处理。

use gpui::prelude::*;
use gpui::{
    div, px, rgba, App, Context, CursorStyle, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, KeyDownEvent, Render, Stateful, Subscription, Window,
};

use super::page::{cycle_confirmation, icon_tile, section, warning, Controls};
use crate::services::cloud::Progress;
use crate::services::sync::{valid_gist_id, Config};
use crate::services::sync_queue::Operation;
use crate::ui::controls::input::Input;
use crate::ui::{
    overlays,
    theme::{
        button_border_color, button_hover_bg, danger_color, danger_hover_bg, danger_zone_bg_color,
        disabled_bg_color, filled_accent, hover_color, mix, muted_color, separator_color,
        success_color, switch_track_color, warning_color, InteractionGuard, Theme,
        TEXT_FONT_FAMILY,
    },
};

const FONT_FAMILY: &str = TEXT_FONT_FAMILY;
const FONT_SIZE: f32 = 13.;
const LINE_HEIGHT: f32 = 18.;
const CARD_RADIUS: f32 = 12.;
const CARD_PADDING: f32 = 12.;
const CONTENT_PADDING_X: f32 = 12.;
const GAP: f32 = 8.;
const BUTTON_HEIGHT: f32 = 32.;
const BUTTON_RADIUS: f32 = 8.;
const INPUT_HEIGHT: f32 = 32.;
const INPUT_RADIUS: f32 = 10.;
const SWITCH_WIDTH: f32 = 40.;
const SWITCH_HEIGHT: f32 = 22.;
const SWITCH_INSET: f32 = 2.;
const SWITCH_THUMB: f32 = 18.;
const ACTIONS: &[&str] = &[
    "sync-token-save",
    "sync-token-validate",
    "sync-token-clear",
    "sync-create",
    "sync-gist-bind",
    "sync-gist-unbind",
    "sync-auto-switch",
    "sync-push",
    "sync-check",
    "sync-pull",
    "sync-advanced",
    "sync-proxy-save",
    "sync-force",
];

/// 同步标签对外事件；不派生 Debug，避免输出令牌。
pub enum SyncEvent {
    /// 保存或清除（空串）GitHub Token。
    SetToken(String),
    /// 绑定或解绑（空串）Gist ID。
    Bind(String),
    /// 保存同步代理。
    Proxy(String),
    /// 切换变更后自动同步。
    Auto(bool),
    /// 请求协调者执行同步操作，附带验证用临时令牌。
    Run(Operation, Option<String>),
}

/// 固定中英文文案。
#[derive(Clone, Copy)]
struct Labels {
    warning: &'static str,
    purpose: &'static str,
    next_step: &'static str,
    next_hint: &'static str,
    create: &'static str,
    create_body: &'static str,
    existing: &'static str,
    advanced: &'static str,
    linked: &'static str,
    github_token: &'static str,
    token_placeholder: &'static str,
    save: &'static str,
    validate: &'static str,
    clear: &'static str,
    gist_id: &'static str,
    gist_placeholder: &'static str,
    bind: &'static str,
    unbind: &'static str,
    auto_sync: &'static str,
    push: &'static str,
    pull: &'static str,
    force_push: &'static str,
    force_hint: &'static str,
    check_remote: &'static str,
    proxy: &'static str,
    proxy_placeholder: &'static str,
    proxy_save: &'static str,
    syncing: &'static str,
    pull_confirm_title: &'static str,
    pull_confirm_body: &'static str,
    pull_confirm_ok: &'static str,
    force_confirm_title: &'static str,
    force_confirm_body: &'static str,
    force_confirm_ok: &'static str,
    cancel: &'static str,
}

impl Labels {
    fn new(zh: bool) -> Self {
        if zh {
            Self {
                warning: "Gist 备份为明文，包含账户密钥",
                purpose: "通过私密 Gist 在设备间备份和同步账户。",
                next_step: "选择备份",
                next_hint: "保存令牌后，可创建新备份或绑定已有 Gist。",
                create: "创建新备份",
                create_body: "将全部本地账户以明文推送到新建的私密 Gist，并将它绑定到本机。",
                existing: "绑定已有 Gist",
                advanced: "高级设置",
                linked: "已绑定 Gist",
                github_token: "GitHub Token（需 gist 权限）",
                token_placeholder: "输入 GitHub 个人访问令牌",
                save: "保存",
                validate: "验证",
                clear: "清除",
                gist_id: "Gist ID",
                gist_placeholder: "gist_id",
                bind: "绑定",
                unbind: "解绑",
                auto_sync: "变更后自动推送",
                push: "立即推送",
                pull: "从 Gist 拉取",
                force_push: "强制推送",
                force_hint: "强制推送会忽略远端冲突并覆盖备份",
                check_remote: "检查远端",
                proxy: "网络代理（可选）",
                proxy_placeholder: "http://proxy:8080",
                proxy_save: "保存",
                syncing: "同步中…",
                pull_confirm_title: "从 Gist 拉取？",
                pull_confirm_body: "远端备份将替换全部本地账户。建议先导出本地备份。",
                pull_confirm_ok: "从 Gist 拉取",
                force_confirm_title: "强制推送到 Gist？",
                force_confirm_body: "将用本地版本覆盖远端备份，且不检查远端冲突。",
                force_confirm_ok: "强制推送",
                cancel: "取消",
            }
        } else {
            Self {
                warning: "Gist backups include keys in plaintext.",
                purpose: "Back up and sync with a secret Gist.",
                next_step:"Choose a backup",
                next_hint: "Save your token, then create or link a Gist.",
                create:"Create backup",
                create_body:"Push all local accounts in plaintext to a new secret Gist and link it to this device.",
                existing:"Link an existing Gist",
                advanced:"Advanced settings",
                linked:"Linked Gist",
                github_token: "GitHub Token (PAT with gist scope)",
                token_placeholder: "Enter a personal access token",
                save: "Save",
                validate: "Validate",
                clear: "Clear",
                gist_id: "Gist ID",
                gist_placeholder: "gist_id",
                bind: "Bind",
                unbind: "Unbind",
                auto_sync: "Push changes automatically",
                push: "Push now",
                pull: "Pull from Gist",
                force_push: "Force Push",
                force_hint: "Force Push overwrites the remote backup without checking conflicts",
                check_remote: "Check Remote",
                proxy: "Network proxy (optional)",
                proxy_placeholder: "http://proxy:8080",
                proxy_save: "Save",
                syncing: "Syncing…",
                pull_confirm_title: "Pull from Gist?",
                pull_confirm_body: "This replaces ALL local accounts with the Gist version.",
                pull_confirm_ok: "Pull from Gist",
                force_confirm_title: "Force push to Gist?",
                force_confirm_body: "This overwrites the remote backup with the local version without checking conflicts.",
                force_confirm_ok: "Force Push",
                cancel: "Cancel",
            }
        }
    }
}

/// 需要二次确认的操作。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfirmKind {
    Create,
    Pull,
    ForcePush,
}

impl ConfirmKind {
    fn operation(self) -> Operation {
        match self {
            Self::Create => Operation::Push,
            Self::Pull => Operation::Pull,
            Self::ForcePush => Operation::ForcePush,
        }
    }

    fn trigger(self) -> &'static str {
        match self {
            Self::Create => "sync-create",
            Self::Pull => "sync-pull",
            Self::ForcePush => "sync-force",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Token,
    Link,
    Bound,
}

/// 按忙碌与确认模态生成同步页保护条件。
fn guard_for_state(busy: bool, confirm: Option<ConfirmKind>) -> InteractionGuard {
    InteractionGuard {
        busy,
        modal: confirm.is_some(),
        ..InteractionGuard::default()
    }
}

/// 纯界面状态机：不依赖窗口与实体，便于单测禁用与确认路径。
struct Machine {
    config: Config,
    auto: bool,
    proxy: String,
    busy: bool,
    message: String,
    token_draft: String,
    gist_draft: String,
    proxy_draft: String,
    confirm: Option<ConfirmKind>,
    bind_pending: bool,
    validating_draft: Option<bool>,
    verified: bool,
    last_synced: Option<u64>,
    dialog_epoch: u64,
}

impl Machine {
    fn new(config: Config, auto: bool, proxy: String) -> Self {
        Self {
            config,
            auto,
            proxy_draft: proxy.clone(),
            proxy,
            busy: false,
            message: String::new(),
            token_draft: String::new(),
            gist_draft: String::new(),
            confirm: None,
            bind_pending: false,
            validating_draft: None,
            verified: false,
            last_synced: None,
            dialog_epoch: 0,
        }
    }

    fn set_drafts(&mut self, token: &str, gist: &str, proxy: &str) -> bool {
        let mut changed = false;
        if self.token_draft != token {
            self.validating_draft = None;
            self.verified = false;
            if matches!(self.message.as_str(), "validated" | "validated_draft") {
                self.message.clear();
            }
            self.token_draft = token.to_owned();
            changed = true;
        }
        if self.gist_draft != gist {
            if self.gist_draft.trim() != gist.trim() {
                self.bind_pending = false;
            }
            self.gist_draft = gist.to_owned();
            changed = true;
        }
        if self.proxy_draft != proxy {
            self.proxy_draft = proxy.to_owned();
            changed = true;
        }
        changed
    }

    fn token_trimmed(&self) -> &str {
        self.token_draft.trim()
    }

    fn has_token(&self) -> bool {
        self.config.token_tail.is_some()
    }

    fn bound(&self) -> bool {
        self.config.gist_id.is_some()
    }

    fn stage(&self) -> Stage {
        if !self.has_token() {
            Stage::Token
        } else if !self.bound() {
            Stage::Link
        } else {
            Stage::Bound
        }
    }

    /// 空闲且没有待确认操作时允许发起新操作。
    fn idle(&self) -> bool {
        !self.busy && self.confirm.is_none()
    }

    fn can_save_token(&self) -> bool {
        self.idle() && !self.token_trimmed().is_empty()
    }

    fn can_validate(&self) -> bool {
        self.idle() && (!self.token_trimmed().is_empty() || self.has_token())
    }

    fn can_clear_token(&self) -> bool {
        self.idle() && self.has_token()
    }

    fn can_bind(&self) -> bool {
        self.idle() && self.stage() == Stage::Link && valid_gist_id(self.gist_draft.trim())
    }

    fn can_unbind(&self) -> bool {
        self.idle() && self.bound()
    }

    fn can_auto(&self) -> bool {
        self.idle() && self.stage() == Stage::Bound
    }

    fn can_push(&self) -> bool {
        self.idle() && self.stage() == Stage::Bound
    }
    fn can_create(&self) -> bool {
        self.idle() && self.stage() == Stage::Link
    }

    fn can_pull(&self) -> bool {
        self.idle() && self.has_token() && self.bound()
    }

    fn can_force(&self) -> bool {
        self.idle() && self.has_token() && self.bound()
    }

    fn can_check(&self) -> bool {
        self.can_pull()
    }

    fn can_save_proxy(&self) -> bool {
        self.idle() && self.proxy_draft.trim() != self.proxy
    }

    /// 刷新权威状态；返回（是否重建代理输入，是否清空刚绑定成功的 Gist 草稿）。
    fn apply_refresh(
        &mut self,
        config: Config,
        auto: bool,
        proxy: String,
        busy: bool,
        message: String,
    ) -> (bool, bool) {
        let clean = self.proxy_draft == self.proxy || self.proxy_draft.trim() == proxy;
        let reset_proxy = clean && self.proxy_draft != proxy;
        let config_changed =
            self.config.gist_id != config.gist_id || self.config.token_tail != config.token_tail;
        if config_changed || busy {
            self.cancel_confirm();
        }
        self.config = config;
        self.auto = auto;
        self.busy = busy;
        self.message = message;
        if !busy {
            let validation = self.validating_draft.take();
            if self.message == "validated" {
                match validation {
                    Some(true) => {
                        self.verified = true;
                        self.message = "validated_draft".to_owned();
                    }
                    None if !self.token_trimmed().is_empty() => self.message.clear(),
                    _ => {}
                }
            }
        }
        self.proxy = proxy.clone();
        if clean {
            self.proxy_draft = proxy;
        }
        let clear_gist = self.bind_pending
            && !busy
            && self.config.gist_id.as_deref() == Some(self.gist_draft.trim());
        if !busy {
            self.bind_pending = false;
        }
        if clear_gist {
            self.gist_draft.clear();
        }
        (reset_proxy, clear_gist)
    }

    fn save_token(&mut self) -> Option<SyncEvent> {
        if !self.can_save_token() {
            return None;
        }
        let value = self.token_trimmed().to_owned();
        self.token_draft.clear();
        self.verified = false;
        self.busy = true;
        Some(SyncEvent::SetToken(value))
    }

    fn validate(&mut self) -> Option<SyncEvent> {
        if !self.can_validate() {
            return None;
        }
        let trimmed = self.token_trimmed();
        let temporary = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        self.validating_draft = Some(temporary.is_some());
        self.verified = false;
        self.busy = true;
        Some(SyncEvent::Run(Operation::Validate, temporary))
    }

    fn clear_token(&mut self) -> Option<SyncEvent> {
        if !self.can_clear_token() {
            return None;
        }
        self.busy = true;
        Some(SyncEvent::SetToken(String::new()))
    }

    fn bind(&mut self) -> Option<SyncEvent> {
        if !self.can_bind() {
            return None;
        }
        let value = self.gist_draft.trim().to_owned();
        self.gist_draft = value.clone();
        self.bind_pending = true;
        self.busy = true;
        Some(SyncEvent::Bind(value))
    }

    fn unbind(&mut self) -> Option<SyncEvent> {
        if !self.can_unbind() {
            return None;
        }
        self.busy = true;
        Some(SyncEvent::Bind(String::new()))
    }

    fn toggle_auto(&mut self) -> Option<SyncEvent> {
        if !self.can_auto() {
            return None;
        }
        self.busy = true;
        Some(SyncEvent::Auto(!self.auto))
    }

    fn push(&mut self) -> Option<SyncEvent> {
        if !self.can_push() {
            return None;
        }
        self.busy = true;
        Some(SyncEvent::Run(Operation::Push, None))
    }

    fn allowed(&self, kind: ConfirmKind) -> bool {
        match kind {
            ConfirmKind::Create => self.can_create(),
            ConfirmKind::Pull => self.can_pull(),
            ConfirmKind::ForcePush => self.can_force(),
        }
    }

    fn request_confirm(&mut self, kind: ConfirmKind) -> bool {
        if !self.allowed(kind) {
            return false;
        }
        self.dialog_epoch = self.dialog_epoch.wrapping_add(1);
        self.confirm = Some(kind);
        true
    }

    fn cancel_confirm(&mut self) -> bool {
        self.confirm.take().is_some()
    }

    fn escape(&mut self) -> bool {
        self.cancel_confirm()
    }

    fn vault_changed(&mut self) -> Option<ConfirmKind> {
        let kind = self.confirm.take()?;
        self.message = "reconfirm".to_owned();
        Some(kind)
    }

    fn confirm_pending(&mut self) -> Option<SyncEvent> {
        if self.busy {
            return None;
        }
        let kind = self.confirm.take()?;
        if !self.allowed(kind) {
            return None;
        }
        self.busy = true;
        Some(SyncEvent::Run(kind.operation(), None))
    }

    fn save_proxy(&mut self) -> Option<SyncEvent> {
        if !self.can_save_proxy() {
            return None;
        }
        let value = self.proxy_draft.trim().to_owned();
        self.proxy_draft = value.clone();
        self.busy = true;
        Some(SyncEvent::Proxy(value))
    }
}

/// 同步标签页视图。
pub struct SyncView {
    machine: Machine,
    theme: Theme,
    dark: bool,
    zh: bool,
    focus_handle: FocusHandle,
    pub(super) controls: Controls,
    scale: f32,
    confirm_focus: [FocusHandle; 2],
    restore_trigger: Option<&'static str>,
    advanced: bool,
    token_input: Entity<Input>,
    gist_input: Entity<Input>,
    proxy_input: Entity<Input>,
    _token_sub: Subscription,
    _gist_sub: Subscription,
    _proxy_sub: Subscription,
}

impl SyncView {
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
        let labels = Labels::new(zh);
        for (field, placeholder) in [
            (&self.token_input, labels.token_placeholder),
            (&self.gist_input, labels.gist_placeholder),
            (&self.proxy_input, labels.proxy_placeholder),
        ] {
            field.update(cx, |input, cx| {
                input.set_colors(
                    dark,
                    theme.high_contrast().then_some((theme.text, theme.accent)),
                );
                input.set_placeholder(placeholder, cx);
                cx.notify();
            });
        }
        cx.notify();
    }

    pub(super) fn set_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        self.scale = scale;
        for input in [&self.token_input, &self.gist_input, &self.proxy_input] {
            input.update(cx, |input, cx| {
                input.set_font_size((FONT_SIZE * scale).round() as u32);
                cx.notify();
            });
        }
        cx.notify();
    }

    pub(super) fn vault_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(kind) = self.machine.vault_changed() {
            self.restore_trigger = Some(kind.trigger());
            cx.notify();
        }
    }

    /// 创建设置同步页视图。
    pub fn new(
        config: Config,
        auto: bool,
        proxy: String,
        scale: f32,
        theme: Theme,
        dark: bool,
        zh: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let labels = Labels::new(zh);
        let token_input = make_input(labels.token_placeholder, "", true, theme, dark, scale, cx);
        let gist_input = make_input(labels.gist_placeholder, "", false, theme, dark, scale, cx);
        let proxy_input = make_input(
            labels.proxy_placeholder,
            &proxy,
            true,
            theme,
            dark,
            scale,
            cx,
        );
        let token_sub = cx.observe(&token_input, |this, _input, cx| this.on_input_changed(cx));
        let gist_sub = cx.observe(&gist_input, |this, _input, cx| this.on_input_changed(cx));
        let proxy_sub = cx.observe(&proxy_input, |this, _input, cx| this.on_input_changed(cx));
        Self {
            machine: Machine::new(config, auto, proxy),
            theme,
            dark,
            zh,
            focus_handle: cx.focus_handle(),
            controls: Controls::new(ACTIONS, cx),
            scale,
            confirm_focus: [cx.focus_handle(), cx.focus_handle()],
            restore_trigger: None,
            advanced: false,
            token_input,
            gist_input,
            proxy_input,
            _token_sub: token_sub,
            _gist_sub: gist_sub,
            _proxy_sub: proxy_sub,
        }
    }

    /// 当前是否处于同步忙碌状态。
    pub fn busy(&self) -> bool {
        self.machine.busy
    }

    /// 是否正在确认创建、拉取或强制推送。
    pub fn modal_open(&self) -> bool {
        self.machine.confirm.is_some()
    }

    /// 任一输入框是否处于输入法组合态。
    pub fn composing(&self, cx: &App) -> bool {
        self.any_composing(cx)
    }

    /// 读取同步页的交互保护条件：忙碌、模态、组合输入与三个输入框的编辑/选区。
    pub fn interaction_guard(&self, window: &Window, cx: &App) -> InteractionGuard {
        let mut guard = guard_for_state(self.machine.busy, self.machine.confirm);
        guard.composing = self.composing(cx);
        for input in [&self.token_input, &self.gist_input, &self.proxy_input] {
            let field = input.read(cx).interaction_guard(window);
            guard.dragging |= field.dragging;
            guard.editing |= field.editing;
            guard.composing |= field.composing;
        }
        guard
    }

    /// 同步页是否处于任一交互保护状态。
    #[allow(dead_code)] // 供集成运行时读取，本树仅单测覆盖。
    pub fn interaction_protected(&self, window: &Window, cx: &App) -> bool {
        self.interaction_guard(window, cx).protected()
    }

    /// 用协调者给出的权威状态刷新显示，保留未提交的令牌、Gist 与代理草稿。
    pub fn refresh(
        &mut self,
        config: Config,
        auto: bool,
        proxy: String,
        progress: Progress,
        cx: &mut Context<Self>,
    ) {
        self.on_input_changed(cx);
        let prior = self.machine.confirm;
        let stage = self.machine.stage();
        self.machine.last_synced = progress.last_synced;
        let (reset_proxy, clear_gist) =
            self.machine
                .apply_refresh(config, auto, proxy, progress.busy, progress.code);
        if prior.is_some() && self.machine.confirm.is_none() {
            self.restore_trigger = prior.map(ConfirmKind::trigger);
        }
        if stage != self.machine.stage() {
            self.restore_trigger = Some(match self.machine.stage() {
                Stage::Bound => "sync-check",
                Stage::Link => "sync-create",
                Stage::Token => "sync-token-validate",
            });
        }
        if reset_proxy {
            let value = self.machine.proxy.clone();
            self.reset_proxy_input(&value, cx);
        }
        if clear_gist {
            self.gist_input.update(cx, |input, cx| input.clear(cx));
        }
        cx.notify();
    }

    /// 输入变化时同步草稿并重绘按钮禁用状态。
    fn on_input_changed(&mut self, cx: &mut Context<Self>) {
        let token = self.token_input.read(cx).text();
        let gist = self.gist_input.read(cx).text();
        let proxy = self.proxy_input.read(cx).text();
        if self.machine.set_drafts(token, gist, proxy) {
            cx.notify();
        }
    }

    /// 重建代理输入框，保持敏感与主题配色。
    fn reset_proxy_input(&mut self, value: &str, cx: &mut Context<Self>) {
        let placeholder = Labels::new(self.zh).proxy_placeholder;
        self.proxy_input = make_input(
            placeholder,
            value,
            true,
            self.theme,
            self.dark,
            self.scale,
            cx,
        );
        let sub = cx.observe(&self.proxy_input, |this, _input, cx| {
            this.on_input_changed(cx)
        });
        self._proxy_sub = sub;
    }

    fn emit(&mut self, event: Option<SyncEvent>, cx: &mut Context<Self>) {
        if let Some(event) = event {
            cx.emit(event);
            cx.notify();
        }
    }

    fn on_save_token(&mut self, cx: &mut Context<Self>) {
        if let Some(event) = self.machine.save_token() {
            self.token_input.update(cx, |input, cx| input.clear(cx));
            cx.emit(event);
            cx.notify();
        }
    }

    fn on_bind(&mut self, cx: &mut Context<Self>) {
        if let Some(event) = self.machine.bind() {
            cx.emit(event);
            cx.notify();
        }
    }

    fn on_save_proxy(&mut self, cx: &mut Context<Self>) {
        if let Some(event) = self.machine.save_proxy() {
            let value = self.machine.proxy_draft.clone();
            self.reset_proxy_input(&value, cx);
            cx.emit(event);
            cx.notify();
        }
    }

    fn on_check(&mut self, cx: &mut Context<Self>) {
        if self.machine.can_check() {
            self.machine.busy = true;
            cx.emit(SyncEvent::Run(Operation::Check, None));
            cx.notify();
        }
    }

    fn open_confirm(&mut self, kind: ConfirmKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.machine.request_confirm(kind) {
            window.focus(&self.confirm_focus[0], cx);
            cx.notify();
        }
    }

    fn on_confirm(
        &mut self,
        confirmed: bool,
        epoch: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(kind) = self.machine.confirm else {
            return;
        };
        if self.machine.dialog_epoch != epoch {
            return;
        }
        self.controls
            .focus(self.controls.handle(kind.trigger()), window, cx);
        if confirmed {
            if let Some(event) = self.machine.confirm_pending() {
                cx.emit(event);
            }
        } else {
            self.machine.escape();
        }
        cx.notify();
    }

    fn any_composing(&self, cx: &App) -> bool {
        [&self.token_input, &self.gist_input, &self.proxy_input]
            .into_iter()
            .any(|input| input.read(cx).composing())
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
                if !event.is_held {
                    self.on_confirm(false, self.machine.dialog_epoch, window, cx);
                }
            }
            _ => {}
        }
    }

    fn secondary(&self) -> u32 {
        if self.theme.high_contrast() {
            self.theme.text
        } else {
            muted_color(self.dark)
        }
    }

    fn card(&self) -> Div {
        let glass = (self.theme.card & 0xff) != 0xff;
        div()
            .flex_none()
            .w_full()
            .p(px(CARD_PADDING))
            .rounded(px(CARD_RADIUS))
            .when(glass || self.theme.high_contrast(), |d| {
                d.border_1()
                    .border_color(rgba(if self.theme.high_contrast() {
                        self.theme.text
                    } else {
                        separator_color(self.dark)
                    }))
            })
            .bg(rgba(self.theme.card))
            .flex()
            .flex_col()
            .gap(px(GAP))
    }

    fn input_box(&self, input: &Entity<Input>, window: &Window, cx: &App) -> Div {
        let handle = input
            .read(cx)
            .focus_handle(cx)
            .tab_stop(self.machine.idle());
        let focused = handle.is_focused(window);
        div()
            .relative()
            .w_full()
            .h(px((INPUT_HEIGHT * self.scale).max(INPUT_HEIGHT)))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(INPUT_RADIUS))
            .bg(rgba(self.theme.input))
            .border_1()
            .border_color(rgba(if focused {
                self.theme.accent
            } else if self.theme.high_contrast() {
                self.theme.text
            } else {
                button_border_color(self.dark)
            }))
            .child(self.controls.marker(&handle))
            .child(input.clone())
    }

    /// 按钮视觉：禁用态改用可读的中性底色与文字，避免整块降低透明度导致看不清。
    fn button(
        &self,
        id: &'static str,
        label: &'static str,
        enabled: bool,
        primary: bool,
        danger: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let dark = self.dark;
        let (bg, text, border) = if theme.high_contrast() {
            if primary && enabled {
                (theme.text, theme.card, theme.text)
            } else {
                (theme.card, theme.text, theme.text)
            }
        } else if !enabled {
            let base = if primary {
                mix(theme.card | 0xff, theme.accent, 0.1)
            } else {
                disabled_bg_color(dark)
            };
            (base, muted_color(dark), 0)
        } else if primary {
            let accent = filled_accent(theme, dark);
            (accent, 0xffff_ffff, accent)
        } else if danger {
            (danger_zone_bg_color(dark), danger_color(dark), 0)
        } else {
            (theme.input, theme.text, 0)
        };
        let label = if self.machine.busy && busy_button(&self.machine.message) == Some(id) {
            sync_message(&self.machine.message, self.zh)
        } else {
            label
        };
        let outline = if primary && enabled {
            text
        } else {
            theme.accent
        };
        let button = self
            .controls
            .button(id, enabled, outline)
            .occlude()
            .w_full()
            .flex_none()
            .min_h(px((BUTTON_HEIGHT * self.scale).max(if primary {
                36.
            } else {
                BUTTON_HEIGHT
            })))
            .py(px(4.))
            .px(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(BUTTON_RADIUS))
            .border_1()
            .border_color(rgba(border))
            .bg(rgba(bg))
            .font_family(FONT_FAMILY)
            .text_size(px(FONT_SIZE * self.scale))
            .font_weight(if primary && enabled {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(rgba(text))
            .child(
                div()
                    .min_w_0()
                    .text_center()
                    .whitespace_normal()
                    .child(label),
            );
        if enabled {
            let mut button = button.cursor(CursorStyle::PointingHand);
            if theme.high_contrast() {
                button = button.hover(move |style| style.border_color(rgba(theme.accent)));
            } else if primary {
                button = button.hover(|style| style.opacity(0.92));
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
        } else {
            button.cursor(CursorStyle::Arrow)
        }
    }

    fn switch_visual(&self, on: bool, enabled: bool) -> Div {
        let track = if self.theme.high_contrast() {
            self.theme.text
        } else if !enabled {
            let base = if on {
                filled_accent(self.theme, self.dark)
            } else {
                switch_track_color(self.dark)
            };
            mix(base, self.theme.card | 0xff, 0.45)
        } else if on {
            filled_accent(self.theme, self.dark)
        } else {
            switch_track_color(self.dark)
        };
        div()
            .flex_none()
            .w(px(SWITCH_WIDTH))
            .h(px(SWITCH_HEIGHT))
            .p(px(SWITCH_INSET))
            .flex()
            .flex_row()
            .items_center()
            .when(on, |d| d.justify_end())
            .when(!on, |d| d.justify_start())
            .rounded(px(SWITCH_HEIGHT / 2.))
            .bg(rgba(track))
            .child(
                div()
                    .w(px(SWITCH_THUMB))
                    .h(px(SWITCH_THUMB))
                    .rounded(px(SWITCH_THUMB / 2.))
                    .bg(rgba(if self.theme.high_contrast() {
                        self.theme.card
                    } else {
                        0xffff_ffff
                    })),
            )
    }

    fn title(&self, label: &'static str) -> Div {
        div()
            .w_full()
            .text_size(px(12. * self.scale))
            .line_height(px(16. * self.scale))
            .font_weight(FontWeight::BOLD)
            .text_color(rgba(self.secondary()))
            .child(label)
    }

    fn intro(&self, labels: &Labels, short: bool) -> Div {
        let theme = self.theme;
        div()
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(4.))
            .py(px(if short { 0. } else { 8. }))
            .child(icon_tile(theme, self.scale, "\u{e753}", theme.accent, 44.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(16. * self.scale))
                            .line_height(px(22. * self.scale))
                            .child("GitHub Gist"),
                    )
                    .child(
                        div()
                            .w_full()
                            .whitespace_normal()
                            .text_color(rgba(self.secondary()))
                            .text_size(px(12. * self.scale))
                            .line_height(px(18. * self.scale))
                            .child(labels.purpose),
                    ),
            )
    }

    fn setup_step(&self, active: bool, label: &'static str) -> Div {
        let high = self.theme.high_contrast();
        let ink = if high {
            self.theme.text
        } else if active {
            self.theme.accent
        } else {
            self.secondary()
        };
        let base = if high {
            self.theme.card
        } else {
            mix(self.theme.card | 0xff, ink, 0.1)
        };
        div()
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .size(px(22. * self.scale))
                    .rounded(px(11. * self.scale))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgba(base))
                    .when(high, |d| d.border_1().border_color(rgba(ink)))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgba(ink))
                    .text_size(px(12. * self.scale))
                    .line_height(px(16. * self.scale))
                    .child(if active { "1" } else { "2" }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgba(if active {
                        self.theme.text
                    } else {
                        self.secondary()
                    }))
                    .child(label),
            )
    }
}

impl EventEmitter<SyncEvent> for SyncView {}

impl SyncView {
    fn token_card(&self, labels: &Labels, window: &Window, cx: &mut Context<Self>) -> Div {
        let m = &self.machine;
        let primary = m.stage() == Stage::Token;
        let validate = self.button(
            "sync-token-validate",
            labels.validate,
            m.can_validate(),
            primary && !m.verified,
            false,
            cx,
            |view, _, cx| {
                let event = view.machine.validate();
                view.emit(event, cx);
            },
        );
        let save = self.button(
            "sync-token-save",
            labels.save,
            m.can_save_token(),
            m.verified,
            false,
            cx,
            |view, _, cx| view.on_save_token(cx),
        );
        let mut buttons = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(GAP))
            .child(div().flex_1().min_w_0().child(validate))
            .child(div().flex_1().min_w_0().child(save));
        if m.has_token() {
            buttons = buttons.child(div().flex_1().min_w_0().child(self.button(
                "sync-token-clear",
                labels.clear,
                m.can_clear_token(),
                false,
                true,
                cx,
                |view, _, cx| {
                    let event = view.machine.clear_token();
                    view.emit(event, cx);
                },
            )));
        }
        let short = window.viewport_size().height.as_f32() <= 420. * self.scale;
        let mut card = self
            .card()
            .gap(px(if short { 8. } else { 12. }))
            .child(if primary {
                self.setup_step(true, labels.github_token)
            } else {
                self.title(labels.github_token)
            });
        if let Some(tail) = m.config.token_tail.as_deref() {
            let title = if self.zh {
                "已保存令牌"
            } else {
                "Saved token"
            };
            card = card.child(
                div()
                    .text_color(rgba(self.secondary()))
                    .child(format!("{title} · ••••{tail}")),
            );
        }
        card = card
            .child(self.input_box(&self.token_input, window, cx))
            .child(buttons);
        if primary {
            card = card
                .child(
                    div()
                        .h(px(1.))
                        .w_full()
                        .bg(rgba(if self.theme.high_contrast() {
                            self.theme.text
                        } else {
                            separator_color(self.dark)
                        })),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(self.setup_step(false, labels.next_step))
                        .child(
                            div()
                                .w_full()
                                .pl(px(22. * self.scale + 8.))
                                .whitespace_normal()
                                .text_size(px(12. * self.scale))
                                .line_height(px(18. * self.scale))
                                .text_color(rgba(self.secondary()))
                                .child(labels.next_hint),
                        ),
                );
        }
        card
    }

    fn link_card(&self, labels: &Labels, window: &Window, cx: &mut Context<Self>) -> Div {
        let m = &self.machine;
        let mut card = self
            .card()
            .child(self.button(
                "sync-create",
                labels.create,
                m.can_create(),
                !m.verified,
                false,
                cx,
                |view, window, cx| view.open_confirm(ConfirmKind::Create, window, cx),
            ))
            .child(section(self.theme, self.scale, "\u{e71b}", labels.existing).mt(px(8.)))
            .child(self.title(labels.gist_id))
            .child(self.input_box(&self.gist_input, window, cx));
        if !m.gist_draft.trim().is_empty() && !valid_gist_id(m.gist_draft.trim()) {
            card = card.child(
                div()
                    .w_full()
                    .whitespace_normal()
                    .text_color(rgba(if self.theme.high_contrast() {
                        self.theme.text
                    } else {
                        danger_color(self.dark)
                    }))
                    .child(sync_message("invalid_gist_id", self.zh)),
            );
        }
        card.child(self.button(
            "sync-gist-bind",
            labels.bind,
            m.can_bind(),
            false,
            false,
            cx,
            |view, _, cx| view.on_bind(cx),
        ))
    }

    fn bound_card(&self, labels: &Labels, cx: &mut Context<Self>) -> Div {
        let m = &self.machine;
        let hover = hover_color(self.dark);
        let enabled = m.can_auto();
        let auto = self
            .controls
            .button("sync-auto-switch", enabled, self.theme.accent)
            .occlude()
            .w_full()
            .min_h(px(32.))
            .py(px(4.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(GAP))
            .rounded(px(8.))
            .when(enabled, |d| {
                d.cursor(CursorStyle::PointingHand)
                    .hover(move |s| s.bg(rgba(hover)))
                    .on_click(cx.listener(|view, _, _, cx| {
                        let event = view.machine.toggle_auto();
                        view.emit(event, cx);
                    }))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .child(labels.auto_sync),
            )
            .child(self.switch_visual(m.auto, enabled));
        let actions = div()
            .w_full()
            .flex()
            .gap(px(GAP))
            .child(div().flex_1().min_w_0().child(self.button(
                "sync-check",
                labels.check_remote,
                m.can_check(),
                false,
                false,
                cx,
                |view, _, cx| view.on_check(cx),
            )))
            .child(div().flex_1().min_w_0().child(self.button(
                "sync-pull",
                labels.pull,
                m.can_pull(),
                false,
                false,
                cx,
                |view, window, cx| view.open_confirm(ConfirmKind::Pull, window, cx),
            )));
        self.card()
            .child(section(self.theme, self.scale, "\u{e73e}", labels.linked))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .truncate()
                    .child(m.config.gist_id.clone().unwrap_or_default()),
            )
            .child(
                div()
                    .w_full()
                    .whitespace_normal()
                    .text_color(rgba(self.secondary()))
                    .child(last_sync_text(m.last_synced, self.zh)),
            )
            .child(auto)
            .child(self.button(
                "sync-push",
                labels.push,
                m.can_push(),
                !m.verified,
                false,
                cx,
                |view, _, cx| {
                    let event = view.machine.push();
                    view.emit(event, cx);
                },
            ))
            .child(actions)
            .child(self.button(
                "sync-gist-unbind",
                labels.unbind,
                m.can_unbind(),
                false,
                false,
                cx,
                |view, _, cx| {
                    let event = view.machine.unbind();
                    view.emit(event, cx);
                },
            ))
    }

    fn advanced_card(&self, labels: &Labels, window: &Window, cx: &mut Context<Self>) -> Div {
        let m = &self.machine;
        let mut card = self
            .card()
            .child(self.title(labels.proxy))
            .child(self.input_box(&self.proxy_input, window, cx))
            .child(self.button(
                "sync-proxy-save",
                labels.proxy_save,
                m.can_save_proxy(),
                false,
                false,
                cx,
                |view, _, cx| view.on_save_proxy(cx),
            ));
        if m.stage() == Stage::Bound {
            let danger = if self.theme.high_contrast() {
                self.theme.text
            } else {
                danger_color(self.dark)
            };
            card = card
                .child(
                    div()
                        .w_full()
                        .mt(px(4.))
                        .pt(px(8.))
                        .border_t_1()
                        .border_color(rgba(danger))
                        .whitespace_normal()
                        .text_color(rgba(danger))
                        .child(labels.force_hint),
                )
                .child(self.button(
                    "sync-force",
                    labels.force_push,
                    m.can_force(),
                    false,
                    true,
                    cx,
                    |view, window, cx| view.open_confirm(ConfirmKind::ForcePush, window, cx),
                ));
        }
        card
    }
}

impl Render for SyncView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let labels = Labels::new(self.zh);
        if let Some(trigger) = self.restore_trigger.take() {
            let target = self.controls.handle(trigger);
            if self.focus_handle.contains_focused(window, cx)
                || self.confirm_focus.iter().any(|h| h.is_focused(window))
            {
                if trigger == "sync-token-validate" {
                    self.controls
                        .focus(&self.token_input.read(cx).focus_handle(cx), window, cx);
                } else {
                    self.controls.focus(target, window, cx);
                }
            }
        }
        let short = window.viewport_size().height.as_f32() <= 420. * self.scale;
        let spacing = if short { 8. } else { 12. };
        let mut body = div()
            .id("sync-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.controls.scroll)
            .px(px(CONTENT_PADDING_X))
            .pt(px(spacing))
            .pb(px(16.))
            .flex()
            .flex_col()
            .gap(px(spacing));
        match self.machine.stage() {
            Stage::Token => {
                body = body.child(self.intro(&labels, short));
            }
            Stage::Link => {
                body = body.child(self.link_card(&labels, window, cx));
            }
            Stage::Bound => {
                body = body.child(self.bound_card(&labels, cx));
            }
        }
        let toggle = self
            .controls
            .disclosure(
                "sync-advanced",
                theme,
                self.scale,
                "\u{e713}",
                labels.advanced,
                self.advanced,
                self.machine.idle(),
            )
            .on_click(cx.listener(|view, _, _, cx| {
                if view.machine.idle() {
                    view.advanced = !view.advanced;
                    cx.notify();
                }
            }));
        body = body
            .child(self.token_card(&labels, window, cx))
            .child(toggle);
        if self.advanced {
            body = body.child(self.advanced_card(&labels, window, cx));
        }

        let m = &self.machine;
        let message = if m.busy && m.message.is_empty() {
            labels.syncing
        } else {
            sync_message(&m.message, self.zh)
        };
        let color = if theme.high_contrast() {
            theme.text
        } else if m.busy {
            theme.accent
        } else if matches!(
            m.message.as_str(),
            "token_saved"
                | "token_cleared"
                | "validated"
                | "validated_draft"
                | "up_to_date"
                | "gist_bound"
                | "gist_unbound"
                | "saved"
                | "pushed"
                | "pulled"
        ) {
            success_color(self.dark)
        } else if matches!(
            m.message.as_str(),
            "remote_newer" | "reconfirm" | "retry_pending" | "empty_local" | "conflict"
        ) {
            warning_color(self.dark)
        } else {
            danger_color(self.dark)
        };
        let mut root = div()
            .id("sync-view")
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
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .px(px(CONTENT_PADDING_X))
                    .pt(px(spacing))
                    .child(warning(theme, self.dark, self.scale, labels.warning)),
            )
            .child(body);
        if !message.is_empty() {
            root = root.child(
                div()
                    .id("sync-feedback")
                    .flex_none()
                    .w_full()
                    .px(px(CONTENT_PADDING_X))
                    .py(px(6.))
                    .whitespace_normal()
                    .text_size(px(12. * self.scale))
                    .line_height(px(17. * self.scale))
                    .text_color(rgba(color))
                    .child(message),
            );
        }
        if let Some(kind) = m.confirm {
            let (title, body, ok) = match kind {
                ConfirmKind::Create => (labels.create, labels.create_body, labels.create),
                ConfirmKind::Pull => (
                    labels.pull_confirm_title,
                    labels.pull_confirm_body,
                    labels.pull_confirm_ok,
                ),
                ConfirmKind::ForcePush => (
                    labels.force_confirm_title,
                    labels.force_confirm_body,
                    labels.force_confirm_ok,
                ),
            };
            let weak = cx.weak_entity();
            let epoch = m.dialog_epoch;
            root = root.child(overlays::confirm(
                title.to_owned(),
                body.to_owned(),
                ok.to_owned(),
                labels.cancel.to_owned(),
                theme,
                m.busy,
                self.scale,
                &self.confirm_focus,
                move |confirmed, window, cx| {
                    let _ =
                        weak.update(cx, |view, cx| view.on_confirm(confirmed, epoch, window, cx));
                },
            ));
        }
        root
    }
}

/// 创建带初始值、敏感标记与主题配色的持久输入框实体。
fn make_input(
    placeholder: &str,
    value: &str,
    sensitive: bool,
    theme: Theme,
    dark: bool,
    scale: f32,
    cx: &mut Context<SyncView>,
) -> Entity<Input> {
    cx.new(|cx| {
        let mut input = Input::with_value(placeholder, value, sensitive, cx);
        input.set_colors(
            dark,
            theme.high_contrast().then_some((theme.text, theme.accent)),
        );
        input.set_font_size((FONT_SIZE * scale).round() as u32);
        input
    })
}

fn busy_button(code: &str) -> Option<&'static str> {
    Some(match code {
        "saving_token" => "sync-token-save",
        "clearing_token" => "sync-token-clear",
        "validating" => "sync-token-validate",
        "binding" => "sync-gist-bind",
        "unbinding" => "sync-gist-unbind",
        "pushing" | "auto_pushing" => "sync-push",
        "creating" | "binding_created" => "sync-create",
        "pulling" | "saving_pull" => "sync-pull",
        "checking" => "sync-check",
        "force_pushing" => "sync-force",
        _ => return None,
    })
}

fn last_sync_text(when: Option<u64>, zh: bool) -> String {
    let Some(seconds) = when else {
        return if zh {
            "本次启动后尚未同步"
        } else {
            "No sync this session"
        }
        .to_owned();
    };
    let label = if zh { "最近同步" } else { "Last sync" };
    format!(
        "{label} · {:02}:{:02}:{:02} UTC",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// 状态码保留到渲染阶段，切换语言时也能更新已显示的反馈。
pub(crate) fn sync_message(code: &str, zh: bool) -> &'static str {
    let (cn, en) = match code {
        "" => ("", ""),
        "saving_token" => ("正在保存令牌…", "Saving token…"),
        "clearing_token" => ("正在清除令牌…", "Clearing token…"),
        "validating" => ("正在验证…", "Validating…"),
        "binding" => ("正在绑定…", "Linking…"),
        "unbinding" => ("正在解绑…", "Unlinking…"),
        "creating" => ("正在创建备份…", "Creating backup…"),
        "binding_created" => ("正在绑定新备份…", "Linking new backup…"),
        "pushing" => ("正在推送…", "Pushing…"),
        "auto_pushing" => ("正在自动推送…", "Pushing automatically…"),
        "pulling" => ("正在拉取…", "Pulling…"),
        "saving_pull" => ("正在保存远端账户…", "Saving remote accounts…"),
        "checking" => ("正在检查远端…", "Checking remote…"),
        "force_pushing" => ("正在强制推送…", "Force pushing…"),
        "saved" => ("已保存", "Saved"),
        "token_saved" => ("令牌已保存", "Token saved"),
        "token_cleared" => ("令牌已清除", "Token cleared"),
        "gist_bound" => ("已绑定 Gist，可检查远端", "Gist linked. Check remote next."),
        "gist_unbound" => ("已解除绑定", "Gist unlinked"),
        "binding_changed" => (
            "Gist 绑定已变化，操作已取消。请核对后重试。",
            "Gist binding changed. Action canceled. Check the binding and retry.",
        ),
        "validated" => ("验证通过", "Token verified"),
        "validated_draft" => ("验证通过，请保存令牌", "Token verified. Save the token."),
        "pushed" => ("推送成功", "Pushed"),
        "pulled" => ("拉取成功", "Pulled"),
        "up_to_date" => ("远端没有更新", "No newer remote backup"),
        "remote_newer" => (
            "远端较新。先备份本地账户，再拉取。",
            "Remote is newer. Back up local accounts before pulling.",
        ),
        "conflict" => (
            "同版本内容冲突。先备份本地账户，再核对远端。",
            "Same version, different contents. Back up locally before checking the remote backup.",
        ),
        "reconfirm" => (
            "本地账户已变化，请重新确认",
            "Local accounts changed. Confirm again.",
        ),
        "empty_local" => (
            "本地为空，已保护远端备份。可拉取恢复。",
            "Local vault empty. Pull to restore the protected backup.",
        ),
        "no_token" => ("请先保存令牌", "Save a token first"),
        "unauthorized" => ("令牌无效，请重新验证", "Invalid token. Verify it again."),
        "forbidden" => (
            "请求被拒绝，请检查 gist 权限并重新验证",
            "Access denied. Check gist permissions and verify the token again.",
        ),
        "unbound" => ("请先绑定 Gist", "Link a Gist first"),
        "invalid_gist_id" => (
            "Gist ID 应为 1–64 位十六进制字符",
            "Use 1–64 hexadecimal characters for the Gist ID.",
        ),
        "busy" => ("操作进行中", "Operation in progress"),
        "offline" => ("隔离构建已禁用网络", "Network disabled for this build"),
        "timeout" => ("连接超时，请核对远端状态", "Timed out. Check remote state."),
        "retry_pending" => (
            "推送暂时失败，将自动重试",
            "Push failed. Will retry automatically.",
        ),
        "temporary" => (
            "服务暂时不可用，请稍后推送",
            "Service unavailable. Push again later.",
        ),
        "not_found" => (
            "未找到 Gist，请检查 ID 和访问权限",
            "Gist not found. Check the ID and permissions.",
        ),
        "invalid_response" | "invalid_content" => (
            "远端备份格式无效，请核对 Gist 文件",
            "Invalid remote backup. Check the Gist file.",
        ),
        "pull_failed" | "save_failed" => ("本地保存失败，请重试", "Local save failed. Try again."),
        "secret_failed" | "secret_mismatch" => (
            "凭据存储失败，请检查凭据管理器",
            "Could not store credentials. Check Credential Manager.",
        ),
        _ => (
            "同步失败，请检查配置和网络",
            "Sync failed. Check settings and network.",
        ),
    };
    if zh {
        cn
    } else {
        en
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(tail: Option<&str>, gist: Option<&str>) -> Config {
        Config {
            token_tail: tail.map(str::to_owned),
            gist_id: gist.map(str::to_owned),
        }
    }

    fn machine(tail: Option<&str>, gist: Option<&str>) -> Machine {
        Machine::new(cfg(tail, gist), false, String::new())
    }

    #[test]
    fn progress_buttons_and_session_time_are_localized() {
        assert_eq!(last_sync_text(None, true), "本次启动后尚未同步");
        assert_eq!(
            last_sync_text(Some(86_400 + 3723), false),
            "Last sync · 01:02:03 UTC"
        );
        for code in [
            "creating",
            "binding_created",
            "checking",
            "saving_pull",
            "clearing_token",
            "saving_token",
            "validating",
            "binding",
            "unbinding",
            "pushing",
            "auto_pushing",
            "force_pushing",
            "pulling",
        ] {
            let id = busy_button(code).unwrap();
            assert!(ACTIONS.contains(&id));
            assert_ne!(sync_message(code, true), sync_message(code, false));
            assert_ne!(sync_message(code, true), sync_message("unknown", true));
        }
        assert!(sync_message("conflict", true).contains("同版本"));
        assert!(sync_message("conflict", false).contains("Back up"));
        assert!(sync_message("forbidden", true).contains("重新验证"));
        assert!(sync_message("binding_changed", true).contains("已取消"));
    }

    #[test]
    fn validation_only_promotes_an_unchanged_draft() {
        let mut m = machine(None, None);
        m.set_drafts("synthetic", "", "");
        assert!(m.validate().is_some());
        m.apply_refresh(
            cfg(None, None),
            false,
            String::new(),
            true,
            "validating".into(),
        );
        m.apply_refresh(
            cfg(None, None),
            false,
            String::new(),
            false,
            "validated".into(),
        );
        assert!(m.verified);
        assert_eq!(m.message, "validated_draft");
        m.set_drafts("new", "", "");
        assert!(!m.verified && m.message.is_empty());
        assert!(m.validate().is_some());
        m.set_drafts("different", "", "");
        m.apply_refresh(
            cfg(None, None),
            false,
            String::new(),
            false,
            "validated".into(),
        );
        assert!(!m.verified && m.message.is_empty());
    }

    #[test]
    fn vault_change_invalidates_pending_confirmations() {
        for kind in [
            ConfirmKind::Create,
            ConfirmKind::Pull,
            ConfirmKind::ForcePush,
        ] {
            let mut m = machine(
                Some("1234"),
                if kind == ConfirmKind::Create {
                    None
                } else {
                    Some("abc")
                },
            );
            assert!(m.request_confirm(kind));
            let epoch = m.dialog_epoch;
            assert!(m.vault_changed().is_some());
            assert_eq!(m.message, "reconfirm");
            assert!(m.confirm_pending().is_none());
            assert!(m.request_confirm(kind));
            assert_ne!(epoch, m.dialog_epoch);
        }
    }

    #[test]
    fn buttons_disable_on_invalid_busy_and_unbound() {
        let mut m = machine(None, None);
        assert!(!m.can_save_token() && !m.can_validate() && !m.can_clear_token());
        assert!(!m.can_bind());
        m.set_drafts("synthetic-token", "xyz", "");
        assert!(m.can_save_token() && m.can_validate() && !m.can_bind());
        m.set_drafts("synthetic-token", "abcdef", "");
        assert!(!m.can_bind());
        assert_eq!(m.stage(), Stage::Token);

        let mut unbound = machine(Some("1234"), None);
        assert!(!unbound.can_push() && unbound.can_create());
        assert_eq!(unbound.stage(), Stage::Link);
        unbound.set_drafts("", "abcdef", "");
        assert!(unbound.can_bind());
        assert!(!unbound.can_pull() && !unbound.can_force() && !unbound.can_check());
        assert!(unbound.can_validate() && unbound.can_clear_token());
        unbound.set_drafts("", "", "http://127.0.0.1:7890");
        assert!(unbound.can_save_proxy());
        unbound.busy = true;
        assert!(
            !unbound.can_push()
                && !unbound.can_pull()
                && !unbound.can_save_proxy()
                && !unbound.can_validate()
                && !unbound.can_clear_token()
                && !unbound.can_bind()
                && !unbound.can_auto()
        );

        let mut bound = machine(Some("1234"), Some("abcdef"));
        assert!(bound.can_push() && bound.can_pull() && bound.can_force() && bound.can_check());
        assert!(bound.request_confirm(ConfirmKind::Pull));
        assert!(
            !bound.can_push() && !bound.can_pull() && !bound.can_save_proxy(),
            "确认期间拒绝其他操作"
        );
    }

    #[test]
    fn token_actions_clear_immediately_and_validate_temp_or_saved() {
        let mut m = machine(None, None);
        m.set_drafts("  temp-token  ", "", "");
        assert!(matches!(m.save_token(), Some(SyncEvent::SetToken(v)) if v == "temp-token"));
        assert!(m.token_draft.is_empty(), "保存后立即清空令牌草稿");
        assert!(m.busy && !m.can_save_token() && m.save_token().is_none());

        m.busy = false;
        m.set_drafts("  temp  ", "", "");
        assert!(matches!(m.validate(),
            Some(SyncEvent::Run(Operation::Validate, Some(v))) if v == "temp"));
        assert!(m.busy && m.validate().is_none(), "忙碌时拒绝重复验证");

        m.busy = false;
        m.set_drafts("", "", "");
        assert!(m.validate().is_none(), "无已保存令牌且无临时令牌时禁用");

        let mut saved = machine(Some("1234"), None);
        assert!(matches!(
            saved.validate(),
            Some(SyncEvent::Run(Operation::Validate, None))
        ));
        saved.busy = false;
        assert!(matches!(saved.clear_token(), Some(SyncEvent::SetToken(v)) if v.is_empty()));
    }

    #[test]
    fn bind_validates_hex_and_unbind_emits_empty() {
        let mut m = machine(Some("1234"), None);
        let long = "a".repeat(65);
        for bad in ["", "  ", "xyz", "0x12", "abc def", long.as_str()] {
            m.busy = false;
            m.set_drafts("", bad, "");
            assert!(!m.can_bind() && m.bind().is_none());
        }
        let id64 = "0123456789abcdefABCDEF".repeat(3)[..64].to_string();
        m.set_drafts("", &format!("  {id64}  "), "");
        assert!(m.can_bind());
        assert!(matches!(m.bind(), Some(SyncEvent::Bind(v)) if v == id64));
        assert!(m.gist_draft == id64, "绑定提交后保留草稿直至权威刷新");

        let mut bound = machine(None, Some("abcdef"));
        assert!(bound.can_unbind() && !bound.can_bind());
        assert!(matches!(bound.unbind(), Some(SyncEvent::Bind(v)) if v.is_empty()));
    }

    #[test]
    fn pull_and_force_require_confirm_cancel_and_escape_do_not_emit() {
        let mut pull = machine(Some("1234"), Some("abcdef"));
        assert!(pull.request_confirm(ConfirmKind::Pull));
        assert!(!pull.request_confirm(ConfirmKind::Pull), "拒绝重复操作");
        assert!(!pull.request_confirm(ConfirmKind::ForcePush));
        assert!(
            pull.cancel_confirm() && pull.confirm_pending().is_none(),
            "取消后不得提交"
        );
        assert!(!pull.busy);

        assert!(pull.request_confirm(ConfirmKind::ForcePush));
        assert!(
            pull.escape() && pull.confirm_pending().is_none(),
            "Esc 后不得提交"
        );
        assert!(!pull.busy);

        assert!(pull.request_confirm(ConfirmKind::Pull));
        assert!(matches!(
            pull.confirm_pending(),
            Some(SyncEvent::Run(Operation::Pull, None))
        ));
        assert!(pull.busy && !pull.cancel_confirm() && pull.confirm_pending().is_none());

        let mut force = machine(Some("1234"), Some("abcdef"));
        assert!(force.request_confirm(ConfirmKind::ForcePush));
        assert!(matches!(
            force.confirm_pending(),
            Some(SyncEvent::Run(Operation::ForcePush, None))
        ));
        assert!(force.busy);
    }

    #[test]
    fn unbound_push_requires_confirmation_and_never_emits_auto_push() {
        let mut m = machine(Some("1234"), None);
        assert!(m.push().is_none());
        assert!(m.request_confirm(ConfirmKind::Create));
        assert!(m.escape());
        assert!(m.confirm_pending().is_none());
        assert!(m.request_confirm(ConfirmKind::Create));
        assert!(matches!(
            m.confirm_pending(),
            Some(SyncEvent::Run(Operation::Push, None))
        ));
        assert!(m.busy && m.push().is_none(), "忙碌时拒绝重复推送");
        m.busy = false;
        assert!(!m.request_confirm(ConfirmKind::ForcePush));
        m.config.gist_id = Some("abcdef".into());
        assert!(!m.request_confirm(ConfirmKind::Create));
        assert!(matches!(
            m.push(),
            Some(SyncEvent::Run(Operation::Push, None))
        ));
        m.busy = false;
        assert!(m.request_confirm(ConfirmKind::ForcePush));
        assert!(matches!(
            m.confirm_pending(),
            Some(SyncEvent::Run(op, None))
                if op == Operation::ForcePush && op != Operation::AutoPush
        ));
    }

    #[test]
    fn auto_proxy_and_refresh_preserve_uncommitted_drafts() {
        let mut m = machine(Some("1234"), None);
        m.set_drafts("draft-token", "", "old-proxy");
        assert!(
            !m.apply_refresh(
                cfg(Some("9999"), Some("abcdef")),
                true,
                "new-proxy".to_owned(),
                false,
                "status".to_owned(),
            )
            .0
        );
        assert!(m.token_draft == "draft-token" && m.gist_draft.is_empty());
        assert!(m.proxy == "new-proxy" && m.proxy_draft == "old-proxy");
        assert!(m.auto && !m.busy && m.message == "status");

        let mut clean = machine(None, None);
        assert!(
            clean
                .apply_refresh(
                    cfg(None, None),
                    false,
                    "new-proxy".to_owned(),
                    false,
                    String::new(),
                )
                .0
        );
        assert!(clean.proxy_draft == "new-proxy");

        let mut bound = machine(Some("1234"), None);
        bound.set_drafts("", "abcdef", "");
        assert!(bound.bind().is_some());
        bound.apply_refresh(
            cfg(Some("1234"), None),
            false,
            String::new(),
            true,
            "binding".into(),
        );
        assert!(
            bound
                .apply_refresh(
                    cfg(None, Some("abcdef")),
                    false,
                    String::new(),
                    false,
                    String::new(),
                )
                .1
        );
        assert!(bound.gist_draft.is_empty());

        let mut draft = machine(Some("1234"), None);
        draft.set_drafts("", "abcdef", "");
        assert!(draft.request_confirm(ConfirmKind::Create));
        assert!(draft.confirm_pending().is_some());
        draft.busy = false;
        assert!(
            !draft
                .apply_refresh(
                    cfg(Some("1234"), Some("abcdef")),
                    false,
                    String::new(),
                    false,
                    String::new(),
                )
                .1
        );
        assert!(
            draft.gist_draft == "abcdef",
            "推送创建绑定不得清掉 Gist 草稿"
        );

        let mut ctl = machine(Some("1234"), Some("abc"));
        assert!(matches!(ctl.toggle_auto(), Some(SyncEvent::Auto(true))));
        assert!(ctl.busy);
        ctl.busy = false;
        ctl.set_drafts("", "", "  http://127.0.0.1:7890  ");
        assert!(matches!(ctl.save_proxy(),
            Some(SyncEvent::Proxy(v)) if v == "http://127.0.0.1:7890"));
        assert!(ctl.proxy.is_empty());
        ctl.apply_refresh(
            cfg(Some("1234"), Some("abc")),
            false,
            String::new(),
            false,
            "save_failed".into(),
        );
        assert!(ctl.can_save_proxy());
        assert!(ctl.proxy_draft == "http://127.0.0.1:7890");
    }

    #[test]
    fn interaction_guard_tracks_busy_and_confirm_modal() {
        let idle = guard_for_state(false, None);
        assert!(!idle.protected());
        assert!(!idle.blocks_navigation());
        let busy = guard_for_state(true, None);
        assert!(busy.busy && !busy.modal && busy.blocks_navigation());
        for kind in [ConfirmKind::Pull, ConfirmKind::ForcePush] {
            let confirm = guard_for_state(false, Some(kind));
            assert!(!confirm.busy && confirm.modal);
            assert!(confirm.protected());
            assert!(confirm.blocks_navigation());
        }
    }

    #[test]
    fn labels_are_fixed_and_bilingual() {
        let zh = Labels::new(true);
        let en = Labels::new(false);
        assert!(zh.warning.contains("Gist 备份为明文"));
        assert!(en.warning.contains("Gist") && en.warning.contains("plaintext"));
        assert!(zh.warning != en.warning && zh.syncing != en.syncing);
        assert!(zh.pull_confirm_title != en.pull_confirm_title);
        assert!(zh.force_confirm_title != en.force_confirm_title);
        assert!(zh.cancel != en.cancel);
        assert_ne!(zh.force_hint, en.force_hint);
        assert!(zh.force_hint.contains("覆盖"));
        assert!(en.force_hint.contains("overwrites"));
        assert_eq!(zh.proxy, "网络代理（可选）");
        assert_eq!(en.proxy, "Network proxy (optional)");
        assert_eq!(zh.proxy_placeholder, "http://proxy:8080");
        assert_eq!(en.proxy_placeholder, "http://proxy:8080");
        assert!(!zh.proxy.contains("自动"));
        assert!(!en.proxy.to_ascii_lowercase().contains("auto"));
        assert!(!zh.proxy_placeholder.contains("127.0.0.1"));
        assert!(!en.proxy_placeholder.contains("empty"));
    }
}
