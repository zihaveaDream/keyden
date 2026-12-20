//! 04F-1 设置页同步标签：明文警示、Token/Gist/代理、开关与同步操作确认。
//! 仅绘制并发出事件；网络、凭据、文件与同步队列均由协调者处理。

use gpui::prelude::*;
use gpui::{
    div, px, rgba, App, Context, CursorStyle, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, KeyDownEvent, Render, Stateful, Subscription, Window,
};

use crate::services::sync::Config;
use crate::services::sync_queue::Operation;
use crate::ui::controls::input::Input;
use crate::ui::{
    overlays,
    theme::{
        button_border_color, button_hover_bg, danger_border_color, danger_color, danger_hover_bg,
        disabled_bg_color, disabled_border_color, filled_accent, hover_color, mix, muted_color,
        separator_color, switch_track_color, warning_bg_color, warning_border_color, warning_color,
        InteractionGuard, Theme, ICON_FONT_FAMILY, TEXT_FONT_FAMILY,
    },
};

const FONT_FAMILY: &str = TEXT_FONT_FAMILY;
const ICON_FONT: &str = ICON_FONT_FAMILY;
const ICON_WARNING: &str = "\u{e7ba}";
const FONT_SIZE: f32 = 13.;
const LINE_HEIGHT: f32 = 18.;
const CARD_RADIUS: f32 = 12.;
const CARD_PADDING: f32 = 12.;
const CONTENT_PADDING_X: f32 = 12.;
const GAP: f32 = 8.;
const BUTTON_HEIGHT: f32 = 32.;
const BUTTON_RADIUS: f32 = 9.;
const FIELD_ACTION_WIDTH: f32 = 72.;
const INPUT_HEIGHT: f32 = 32.;
const INPUT_RADIUS: f32 = 8.;
const SWITCH_WIDTH: f32 = 40.;
const SWITCH_HEIGHT: f32 = 22.;
const SWITCH_INSET: f32 = 2.;
const SWITCH_THUMB: f32 = 18.;
const GIST_ID_MAX: usize = 64;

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
                warning: "私密 Gist 中的备份是明文",
                github_token: "GitHub Token（需 gist 权限）",
                token_placeholder: "ghp_…",
                save: "保存",
                validate: "验证",
                clear: "清除",
                gist_id: "Gist ID",
                gist_placeholder: "gist_id",
                bind: "绑定",
                unbind: "解绑",
                auto_sync: "变更后自动同步",
                push: "推送到 Gist",
                pull: "从 Gist 拉取",
                force_push: "强制推送",
                force_hint: "强制推送会忽略远端冲突并覆盖备份",
                check_remote: "检查远端",
                proxy: "网络代理（可选）",
                proxy_placeholder: "http://proxy:8080",
                proxy_save: "保存",
                syncing: "同步中…",
                pull_confirm_title: "从 Gist 拉取？",
                pull_confirm_body: "本地全部账户将被 Gist 中的版本替换。",
                pull_confirm_ok: "从 Gist 拉取",
                force_confirm_title: "强制推送到 Gist？",
                force_confirm_body: "将用本地版本覆盖远端备份，且不检查远端冲突。",
                force_confirm_ok: "强制推送",
                cancel: "取消",
            }
        } else {
            Self {
                warning: "Backups in a private Gist are stored as plaintext",
                github_token: "GitHub Token (PAT with gist scope)",
                token_placeholder: "ghp_…",
                save: "Save",
                validate: "Validate",
                clear: "Clear",
                gist_id: "Gist ID",
                gist_placeholder: "gist_id",
                bind: "Bind",
                unbind: "Unbind",
                auto_sync: "Auto sync after changes",
                push: "Push to Gist",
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
    Pull,
    ForcePush,
}

impl ConfirmKind {
    fn operation(self) -> Operation {
        match self {
            Self::Pull => Operation::Pull,
            Self::ForcePush => Operation::ForcePush,
        }
    }
}

/// 按忙碌与确认模态生成同步页保护条件。
fn guard_for_state(busy: bool, confirm: Option<ConfirmKind>) -> InteractionGuard {
    InteractionGuard {
        busy,
        modal: confirm.is_some(),
        ..InteractionGuard::default()
    }
}

/// Gist ID：非空 ASCII 十六进制，最长 64。
fn valid_gist_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= GIST_ID_MAX && id.bytes().all(|byte| byte.is_ascii_hexdigit())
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
        }
    }

    fn set_drafts(&mut self, token: &str, gist: &str, proxy: &str) -> bool {
        let mut changed = false;
        if self.token_draft != token {
            self.token_draft = token.to_owned();
            changed = true;
        }
        if self.gist_draft != gist {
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
        self.idle() && !self.bound() && valid_gist_id(self.gist_draft.trim())
    }

    fn can_unbind(&self) -> bool {
        self.idle() && self.bound()
    }

    fn can_auto(&self) -> bool {
        self.idle()
    }

    /// 普通推送只需令牌，允许未绑定时首次创建绑定。
    fn can_push(&self) -> bool {
        self.idle() && self.has_token()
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
        self.idle()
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
        let clean = self.proxy_draft == self.proxy;
        let reset_proxy = clean && self.proxy != proxy;
        self.config = config;
        self.auto = auto;
        self.busy = busy;
        self.message = message;
        self.proxy = proxy.clone();
        if clean {
            self.proxy_draft = proxy;
        }
        let clear_gist = self.bind_pending && self.bound();
        self.bind_pending = false;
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
        self.busy = true;
        Some(SyncEvent::SetToken(value))
    }

    fn validate(&mut self) -> Option<SyncEvent> {
        if !self.can_validate() {
            return None;
        }
        let trimmed = self.token_trimmed();
        let temporary = (!trimmed.is_empty()).then(|| trimmed.to_owned());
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
        self.auto = !self.auto;
        self.busy = true;
        Some(SyncEvent::Auto(self.auto))
    }

    fn push(&mut self) -> Option<SyncEvent> {
        if !self.can_push() {
            return None;
        }
        self.busy = true;
        Some(SyncEvent::Run(Operation::Push, None))
    }

    fn request_confirm(&mut self, kind: ConfirmKind) -> bool {
        let allowed = match kind {
            ConfirmKind::Pull => self.can_pull(),
            ConfirmKind::ForcePush => self.can_force(),
        };
        if !allowed {
            return false;
        }
        self.confirm = Some(kind);
        true
    }

    fn cancel_confirm(&mut self) -> bool {
        self.confirm.take().is_some()
    }

    fn escape(&mut self) -> bool {
        self.cancel_confirm()
    }

    fn confirm_pending(&mut self) -> Option<SyncEvent> {
        if self.busy {
            return None;
        }
        let kind = self.confirm.take()?;
        self.busy = true;
        Some(SyncEvent::Run(kind.operation(), None))
    }

    fn save_proxy(&mut self) -> Option<SyncEvent> {
        if !self.can_save_proxy() {
            return None;
        }
        let value = self.proxy_draft.trim().to_owned();
        self.proxy = value.clone();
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
    return_focus: Option<FocusHandle>,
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
                input.set_colors(dark, None);
                input.set_placeholder(placeholder, cx);
                cx.notify();
            });
        }
        cx.notify();
    }

    /// 创建设置同步页视图。
    pub fn new(
        config: Config,
        auto: bool,
        proxy: String,
        theme: Theme,
        dark: bool,
        zh: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let labels = Labels::new(zh);
        let token_input = make_input(labels.token_placeholder, "", true, dark, cx);
        let gist_input = make_input(labels.gist_placeholder, "", false, dark, cx);
        let proxy_input = make_input(labels.proxy_placeholder, &proxy, true, dark, cx);
        let token_sub = cx.observe(&token_input, |this, _input, cx| this.on_input_changed(cx));
        let gist_sub = cx.observe(&gist_input, |this, _input, cx| this.on_input_changed(cx));
        let proxy_sub = cx.observe(&proxy_input, |this, _input, cx| this.on_input_changed(cx));
        Self {
            machine: Machine::new(config, auto, proxy),
            theme,
            dark,
            zh,
            focus_handle: cx.focus_handle(),
            return_focus: None,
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

    /// 是否存在拉取/强制推送确认模态。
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
        busy: bool,
        message: String,
        cx: &mut Context<Self>,
    ) {
        self.on_input_changed(cx);
        let (reset_proxy, clear_gist) = self
            .machine
            .apply_refresh(config, auto, proxy, busy, message);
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
        let token = self.token_input.read(cx).text().to_owned();
        let gist = self.gist_input.read(cx).text().to_owned();
        let proxy = self.proxy_input.read(cx).text().to_owned();
        if self.machine.set_drafts(&token, &gist, &proxy) {
            cx.notify();
        }
    }

    /// 重建代理输入框，保持敏感与主题配色。
    fn reset_proxy_input(&mut self, value: &str, cx: &mut Context<Self>) {
        let placeholder = Labels::new(self.zh).proxy_placeholder;
        self.proxy_input = make_input(placeholder, value, true, self.dark, cx);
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
            let value = self.machine.proxy.clone();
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
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn on_confirm(&mut self, confirmed: bool, cx: &mut Context<Self>) {
        if confirmed {
            if let Some(event) = self.machine.confirm_pending() {
                cx.emit(event);
            }
            cx.notify();
        } else if self.machine.cancel_confirm() {
            cx.notify();
        }
    }

    /// 记录设置标签栏的返回焦点，供 Tab 从同步页输入框回到标签栏。
    pub(super) fn set_return_focus(&mut self, handle: FocusHandle) {
        self.return_focus = Some(handle);
    }

    /// 标签聚焦后按 Tab 进入同步页：向后聚焦 Token，向前聚焦代理。
    pub(super) fn focus_content(
        &mut self,
        backward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_slot(if backward { 2 } else { 0 }, window, cx);
    }

    /// 将焦点落到同步页输入框槽位，或返回设置标签栏。
    fn focus_slot(&self, slot: usize, window: &mut Window, cx: &mut Context<Self>) {
        match slot {
            0 => {
                let handle = self.token_input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            1 => {
                let handle = self.gist_input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            2 => {
                let handle = self.proxy_input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            _ => {
                if let Some(handle) = self.return_focus.as_ref() {
                    window.focus(handle, cx);
                }
            }
        }
    }

    fn any_composing(&self, cx: &App) -> bool {
        [&self.token_input, &self.gist_input, &self.proxy_input]
            .into_iter()
            .any(|input| input.read(cx).composing())
    }

    fn input_focus_slot(&self, window: &Window, cx: &App) -> Option<usize> {
        if self
            .token_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            Some(0)
        } else if self.gist_input.read(cx).focus_handle(cx).is_focused(window) {
            Some(1)
        } else if self
            .proxy_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            Some(2)
        } else {
            None
        }
    }

    /// 输入框内 Tab 在 Token、Gist（未绑定时）、代理与设置标签栏间循环；IME 组合中不拦截。
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.is_held {
            return;
        }
        let key = event.keystroke.key.as_str();
        if key == "tab" && self.machine.confirm.is_none() {
            if self.any_composing(cx) {
                return;
            }
            if let Some(current) = self.input_focus_slot(window, cx) {
                cx.stop_propagation();
                let target = sync_tab_target(
                    current,
                    event.keystroke.modifiers.shift,
                    self.machine.bound(),
                );
                self.focus_slot(target, window, cx);
            }
            return;
        }
        if key != "escape" {
            return;
        }
        if self.machine.escape() {
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn card(&self) -> Div {
        let glass = (self.theme.card & 0xff) != 0xff;
        div()
            .flex_none()
            .w_full()
            .p(px(CARD_PADDING))
            .rounded(px(CARD_RADIUS))
            .when(glass, |d| {
                d.border_1().border_color(rgba(separator_color(self.dark)))
            })
            .bg(rgba(self.theme.card))
            .flex()
            .flex_col()
            .gap(px(GAP))
    }

    fn input_box(&self, input: &Entity<Input>, focused: bool) -> Div {
        div()
            .w_full()
            .h(px(INPUT_HEIGHT))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(INPUT_RADIUS))
            .bg(rgba(self.theme.input))
            .border_1()
            .border_color(rgba(if focused {
                self.theme.accent
            } else {
                button_border_color(self.dark)
            }))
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
        let (bg, text, border) = if !enabled {
            (
                disabled_bg_color(dark),
                muted_color(dark),
                disabled_border_color(dark),
            )
        } else if primary {
            let accent = filled_accent(theme, dark);
            (accent, 0xffff_ffff, accent)
        } else if danger {
            (theme.card, danger_color(dark), danger_border_color(dark))
        } else {
            (theme.input, theme.text, button_border_color(dark))
        };
        let button = div()
            .id(id)
            .occlude()
            .w_full()
            .h(px(BUTTON_HEIGHT))
            .px(px(12.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(BUTTON_RADIUS))
            .border_1()
            .border_color(rgba(border))
            .bg(rgba(bg))
            .font_family(FONT_FAMILY)
            .text_size(px(FONT_SIZE))
            .font_weight(if primary && enabled {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(rgba(text))
            .child(div().min_w_0().truncate().child(label));
        if enabled {
            let mut button = button.cursor(CursorStyle::PointingHand);
            if primary {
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
        let track = if !enabled {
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
                    .bg(rgba(0xffff_ffff)),
            )
    }

    fn title(label: &'static str, color: u32) -> Div {
        div()
            .w_full()
            .text_size(px(12.))
            .line_height(px(16.))
            .font_weight(FontWeight::BOLD)
            .text_color(rgba(color))
            .child(label)
    }

    fn warning_banner(&self, text: &'static str) -> Div {
        let ink = warning_color(self.dark);
        let bg = warning_bg_color(self.dark);
        let border = warning_border_color(self.dark);
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgba(border))
            .bg(rgba(bg))
            .child(
                div()
                    .flex_none()
                    .font_family(ICON_FONT)
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(rgba(ink))
                    .child(ICON_WARNING),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(FONT_SIZE))
                    .line_height(px(LINE_HEIGHT))
                    .text_color(rgba(ink))
                    .child(text),
            )
    }
}

impl EventEmitter<SyncEvent> for SyncView {}

impl Render for SyncView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let dark = self.dark;
        let labels = Labels::new(self.zh);
        let muted = muted_color(dark);

        let warning_row = self.warning_banner(labels.warning);

        let token_focused = self
            .token_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let token_buttons = div()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(GAP))
            .child(div().flex_1().min_w_0().child(self.button(
                "sync-token-save",
                labels.save,
                self.machine.can_save_token(),
                true,
                false,
                cx,
                |this, _window, cx| this.on_save_token(cx),
            )))
            .child(div().flex_1().min_w_0().child(self.button(
                "sync-token-validate",
                labels.validate,
                self.machine.can_validate(),
                false,
                false,
                cx,
                |this, _window, cx| {
                    let event = this.machine.validate();
                    this.emit(event, cx);
                },
            )))
            .child(div().flex_1().min_w_0().child(self.button(
                "sync-token-clear",
                labels.clear,
                self.machine.can_clear_token(),
                false,
                true,
                cx,
                |this, _window, cx| {
                    let event = this.machine.clear_token();
                    this.emit(event, cx);
                },
            )));
        let mut token_card = self
            .card()
            .child(Self::title(labels.github_token, muted))
            .child(self.input_box(&self.token_input, token_focused))
            .child(token_buttons);
        if let Some(tail) = self.machine.config.token_tail.as_ref() {
            token_card = token_card.child(
                div()
                    .w_full()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(rgba(muted))
                    .child(format!("Token {tail}")),
            );
        }

        let gist_focused = self.gist_input.read(cx).focus_handle(cx).is_focused(window);
        let gist_card = self.card().child(Self::title(labels.gist_id, muted));
        let gist_card = if let Some(id) = self.machine.config.gist_id.clone() {
            gist_card.child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(GAP))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(INPUT_HEIGHT))
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .rounded(px(INPUT_RADIUS))
                            .bg(rgba(theme.input))
                            .border_1()
                            .border_color(rgba(button_border_color(dark)))
                            .text_size(px(12.))
                            .child(div().min_w_0().truncate().child(id)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(FIELD_ACTION_WIDTH))
                            .child(self.button(
                                "sync-gist-unbind",
                                labels.unbind,
                                self.machine.can_unbind(),
                                false,
                                false,
                                cx,
                                |this, _window, cx| {
                                    let event = this.machine.unbind();
                                    this.emit(event, cx);
                                },
                            )),
                    ),
            )
        } else {
            gist_card.child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(GAP))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.input_box(&self.gist_input, gist_focused)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(FIELD_ACTION_WIDTH))
                            .child(self.button(
                                "sync-gist-bind",
                                labels.bind,
                                self.machine.can_bind(),
                                false,
                                false,
                                cx,
                                |this, _window, cx| this.on_bind(cx),
                            )),
                    ),
            )
        };

        let auto_enabled = self.machine.can_auto();
        let auto_hover = hover_color(dark);
        let auto_card = self.card().child(
            div()
                .id("sync-auto-switch")
                .occlude()
                .w_full()
                .min_h(px(30.))
                .py(px(3.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(GAP))
                .rounded(px(8.))
                .cursor(if auto_enabled {
                    CursorStyle::PointingHand
                } else {
                    CursorStyle::Arrow
                })
                .when(auto_enabled, |d| {
                    d.hover(move |style| style.bg(rgba(auto_hover)))
                        .on_click(cx.listener(|this, _, _window, cx| {
                            let event = this.machine.toggle_auto();
                            this.emit(event, cx);
                        }))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .child(labels.auto_sync),
                )
                .child(self.switch_visual(self.machine.auto, auto_enabled)),
        );

        let actions_card = self
            .card()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .gap(px(GAP))
                    .child(div().flex_1().min_w_0().child(self.button(
                        "sync-push",
                        labels.push,
                        self.machine.can_push(),
                        true,
                        false,
                        cx,
                        |this, _window, cx| {
                            let event = this.machine.push();
                            this.emit(event, cx);
                        },
                    )))
                    .child(div().flex_1().min_w_0().child(self.button(
                        "sync-pull",
                        labels.pull,
                        self.machine.can_pull(),
                        false,
                        false,
                        cx,
                        |this, window, cx| this.open_confirm(ConfirmKind::Pull, window, cx),
                    ))),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .gap(px(GAP))
                    .child(div().flex_1().min_w_0().child(self.button(
                        "sync-check",
                        labels.check_remote,
                        self.machine.can_check(),
                        false,
                        false,
                        cx,
                        |this, _window, cx| this.on_check(cx),
                    )))
                    .child(div().flex_1().min_w_0().child(self.button(
                        "sync-force",
                        labels.force_push,
                        self.machine.can_force(),
                        false,
                        true,
                        cx,
                        |this, window, cx| this.open_confirm(ConfirmKind::ForcePush, window, cx),
                    ))),
            )
            .child(
                div()
                    .w_full()
                    .whitespace_normal()
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(rgba(muted))
                    .child(labels.force_hint),
            );

        let proxy_focused = self
            .proxy_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let proxy_card = self.card().child(Self::title(labels.proxy, muted)).child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(GAP))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.input_box(&self.proxy_input, proxy_focused)),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(FIELD_ACTION_WIDTH))
                        .child(self.button(
                            "sync-proxy-save",
                            labels.proxy_save,
                            self.machine.can_save_proxy(),
                            false,
                            false,
                            cx,
                            |this, _window, cx| this.on_save_proxy(cx),
                        )),
                ),
        );

        let body = div()
            .id("sync-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .px(px(CONTENT_PADDING_X))
            .pt(px(12.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(warning_row)
            .child(token_card)
            .child(gist_card)
            .child(auto_card)
            .child(actions_card)
            .child(proxy_card);

        let status = if self.machine.busy {
            Some(labels.syncing.to_owned())
        } else if self.machine.message.is_empty() {
            None
        } else {
            Some(self.machine.message.clone())
        };

        let mut root = div()
            .id("sync-view")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus_handle)
            .font_family(FONT_FAMILY)
            .text_size(px(FONT_SIZE))
            .line_height(px(LINE_HEIGHT))
            .text_color(rgba(theme.text))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(body);

        // 忙碌与错误反馈固定在底部，滚动到代理区时也能看到当前状态。
        if let Some(text) = status {
            root = root.child(
                div()
                    .id("sync-feedback")
                    .flex_none()
                    .w_full()
                    .px(px(CONTENT_PADDING_X))
                    .pt(px(4.))
                    .pb(px(10.))
                    .whitespace_normal()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(rgba(theme.accent))
                    .child(text),
            );
        }

        if let Some(kind) = self.machine.confirm {
            let (title, body_text, ok) = match kind {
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
            let confirm = overlays::confirm(
                title.to_owned(),
                body_text.to_owned(),
                ok.to_owned(),
                labels.cancel.to_owned(),
                theme,
                self.machine.busy,
                move |confirmed, _window, cx| {
                    let _ = weak.update(cx, |view, cx| view.on_confirm(confirmed, cx));
                },
            );
            root = root.child(confirm);
        }

        root
    }
}

/// 创建带初始值、敏感标记与主题配色的持久输入框实体。
fn make_input(
    placeholder: &str,
    value: &str,
    sensitive: bool,
    dark: bool,
    cx: &mut Context<SyncView>,
) -> Entity<Input> {
    cx.new(|cx| {
        let mut input = Input::with_value(placeholder, value, sensitive, cx);
        input.set_colors(dark, None);
        input
    })
}

/// 同步页输入框 Tab 顺序槽位：0 Token、1 Gist、2 代理、3 设置标签栏；
/// Gist 已绑定时不渲染输入框，跳过该槽位。
fn sync_tab_target(current: usize, backward: bool, bound: bool) -> usize {
    let mut slots = vec![0usize, 2];
    if !bound {
        slots.insert(1, 1);
    }
    slots.push(3);
    let len = slots.len();
    match slots.iter().position(|&slot| slot == current) {
        Some(index) if backward => slots[(index + len - 1) % len],
        Some(index) => slots[(index + 1) % len],
        None if backward => slots[len - 1],
        None => slots[0],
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
    fn tab_cycle_moves_through_inputs_and_returns_to_settings_tabs() {
        // 未绑定：Token -> Gist -> 代理 -> 标签栏 -> Token。
        assert_eq!(sync_tab_target(0, false, false), 1);
        assert_eq!(sync_tab_target(1, false, false), 2);
        assert_eq!(sync_tab_target(2, false, false), 3);
        assert_eq!(sync_tab_target(0, true, false), 3);
        assert_eq!(sync_tab_target(3, true, false), 2);
        // 已绑定：跳过 Gist，Token -> 代理 -> 标签栏 -> Token。
        assert_eq!(sync_tab_target(0, false, true), 2);
        assert_eq!(sync_tab_target(2, false, true), 3);
        assert_eq!(sync_tab_target(0, true, true), 3);
        assert_eq!(sync_tab_target(3, true, true), 2);
        assert_eq!(sync_tab_target(0, false, true), 2);
        // 意外的当前槽位不困住：正向回首个输入、反向回标签栏。
        assert_eq!(sync_tab_target(9, false, true), 0);
        assert_eq!(sync_tab_target(9, true, true), 3);
    }

    #[test]
    fn buttons_disable_on_invalid_busy_and_unbound() {
        let mut m = machine(None, None);
        assert!(!m.can_save_token() && !m.can_validate() && !m.can_clear_token());
        assert!(!m.can_bind());
        m.set_drafts("synthetic-token", "xyz", "");
        assert!(m.can_save_token() && m.can_validate() && !m.can_bind());
        m.set_drafts("synthetic-token", "abcdef", "");
        assert!(m.can_bind());

        let mut unbound = machine(Some("1234"), None);
        assert!(unbound.can_push(), "首次普通推送无需绑定");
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
        let mut m = machine(None, None);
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
    fn normal_push_allows_unbound_and_never_emits_auto_push() {
        let mut m = machine(Some("1234"), None);
        assert!(matches!(
            m.push(),
            Some(SyncEvent::Run(Operation::Push, None))
        ));
        assert!(m.busy && m.push().is_none(), "忙碌时拒绝重复推送");

        m.busy = false;
        assert!(matches!(m.push(), Some(SyncEvent::Run(op, None)) if op != Operation::AutoPush));
        m.busy = false;
        assert!(!m.request_confirm(ConfirmKind::ForcePush));
        m.config.gist_id = Some("abcdef".into());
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

        let mut bound = machine(None, None);
        bound.set_drafts("", "abcdef", "");
        assert!(bound.bind().is_some());
        bound.busy = false;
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
        assert!(draft.push().is_some());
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

        let mut ctl = machine(None, None);
        assert!(matches!(ctl.toggle_auto(), Some(SyncEvent::Auto(true))));
        assert!(ctl.busy);
        ctl.busy = false;
        ctl.set_drafts("", "", "  http://127.0.0.1:7890  ");
        assert!(matches!(ctl.save_proxy(),
            Some(SyncEvent::Proxy(v)) if v == "http://127.0.0.1:7890"));
        assert!(ctl.proxy == "http://127.0.0.1:7890");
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
        assert_eq!(zh.warning, "私密 Gist 中的备份是明文");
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
