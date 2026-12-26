//! 主面板：GPUI 根实体、固定头尾、虚拟化账户列表、整秒刷新与失焦隐藏。
//! 持有单个右键菜单、删除确认与编辑弹层，目标按账户 ID 与本地修订号跟踪。

use std::collections::HashSet;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::prelude::*;
use gpui::{
    div, list, px, rgba, AnyElement, App, Background, Context, CursorStyle, Div, ElementId, Entity,
    EventEmitter, Focusable, FontWeight, KeyDownEvent, ListAlignment, ListState, MouseButton,
    MouseDownEvent, Pixels, Point, Render, Stateful, Subscription, Task, Window, WindowAppearance,
};
use keyden_core::models::Token;
use keyden_core::settings::ThemeMode;

use super::controls::input::Input;
use super::edit::{Editor, EditorEvent};
use super::overlays::{self, GroupMenuAction, MenuAction};
use super::theme;
use super::token_row::{self, Row, RowEdges};
use crate::platform::windows::material::Material;
use crate::platform::windows::system;
use crate::platform::windows::tray::Action;
use crate::services::accounts::{Accounts, Item};
use crate::services::cloud::Cloud;
use crate::services::preferences::{Edit, Preferences};
use crate::services::vault::Snapshot;
use crate::services::vault::{Change, Commit, Writer};
mod copy;
mod footer;
mod i18n;
mod layout;
mod navigation;
mod pages;
mod preferences;
mod window;
use copy::{CopyState, Response};
use layout::{bottom_gap_px, item_bottom_gap, row_placements, RowIdentity, RowKind, RowPlacement};
use pages::{Pages, Route};
pub(crate) use preferences::{minimum_logical_size, preferred_logical_size};
pub(crate) use window::WindowNotice;

/// 面板字体族。
const FONT_FAMILY: &str = "Microsoft YaHei";
/// 图标字体族：Win10 使用 Segoe MDL2 Assets，选择与 Segoe Fluent Icons 共用的字形。
const ICON_FONT: &str = "Segoe MDL2 Assets";
/// 搜索图标字形。
const ICON_SEARCH: &str = "\u{e721}";
/// 清空图标字形。
const ICON_CLEAR: &str = "\u{e711}";
/// 添加图标字形（空状态按钮）。
const ICON_ADD: &str = "\u{e710}";
/// 展开分组箭头字形。
const ICON_CHEVRON_DOWN: &str = "\u{e70d}";
/// 折叠分组箭头字形。
const ICON_CHEVRON_RIGHT: &str = "\u{e76c}";
/// 置顶标记字形。
const ICON_PIN: &str = "\u{e718}";
/// 面板外圆角。
const PANEL_RADIUS: f32 = 12.;
/// 顶部固定高度：只容纳独占搜索框与上下留白。
const HEADER_HEIGHT: f32 = 56.;
/// 头部左右内边距。
const HEADER_PADDING_X: f32 = 12.;
/// 搜索框高度。
const SEARCH_HEIGHT: f32 = 36.;
/// 搜索框圆角。
const SEARCH_RADIUS: f32 = 10.;
/// 空状态主操作按钮高度。
const EMPTY_ACTION_HEIGHT: f32 = 36.;
/// 列表预取（上下各约一行）的绘制范围。
const LIST_OVERDRAW: f32 = 80.;
/// 每次显示后的失焦宽限毫秒数。
const BLUR_GRACE_MS: u64 = 600;
/// 失焦复查的最小延迟毫秒数。
const BLUR_RECHECK_MS: u64 = 120;
/// 底部提示保留毫秒数。
const FEEDBACK_MS: u64 = 2000;
/// 点击底栏图标后短暂抑制工具提示的毫秒数，确保旧提示与待出现提示被撤销。
const FOOTER_TOOLTIP_DISMISS_MS: u64 = 60;
/// 分组展开/收起的轻微可见内容过渡时长（毫秒），不做高度动画。
const GROUP_TRANSITION_MS: u64 = 120;
/// 搜索框占位文字。
const PLACEHOLDER_SEARCH: &str = "搜索账户";
/// 复制成功提示（用于复制链接/命令等文本动作）。
const MSG_COPIED: &str = "已复制";
/// 复制失败固定错误。
const MSG_COPY_FAILED: &str = "复制失败，请重试";
const MSG_ACCOUNT_CHANGED: &str = "账户已变化，请重新选择";
/// 拖动预览文案。
const MSG_DRAG_MOVE: &str = "移动账户";
/// 密钥重复固定错误。
const MSG_DUPLICATE: &str = "密钥重复";
/// 修订过期固定错误。
const MSG_STALE: &str = "数据已变化，请重新操作";
/// 保存失败固定错误。
const MSG_SAVE_FAILED: &str = "保存失败，请重试";
/// 本地保存成功提示。
const MSG_SAVED: &str = "已保存";
/// 远端替换成功提示。
const MSG_UPDATED: &str = "已更新";
/// 删除确认标题。
const CONFIRM_DELETE_TITLE: &str = "删除账户";
/// 删除确认按钮。
const CONFIRM_DELETE_OK: &str = "删除";
/// 删除取消按钮。
const CONFIRM_DELETE_CANCEL: &str = "取消";
/// 二维码下载成功提示。
const MSG_QR_SAVED: &str = "二维码已保存";
/// 二维码已保存但定位失败提示。
const MSG_QR_REVEAL_FAILED: &str = "二维码已保存，定位失败";
/// 二维码下载失败提示。
const MSG_QR_FAILED: &str = "二维码保存失败";
/// 窗口位置记录加载失败提示。
const MSG_POSITION_LOAD_FAILED: &str = "窗口位置记录不可用，已按默认位置显示；原文件已保留。";
/// 窗口位置写入失败提示。
const MSG_POSITION_SAVE_FAILED: &str = "窗口位置保存失败，当前会话仍可继续移动。";
/// 恢复默认窗口位置失败提示。
const MSG_POSITION_RESET_FAILED: &str = "恢复默认窗口位置失败，请重试。";
/// 恢复默认窗口位置成功提示。
const MSG_POSITION_RESET_DONE: &str = "已恢复默认窗口位置";
/// 窗口原生操作失败的可恢复提示。
const MSG_WINDOW_OPERATION_FAILED: &str = "窗口操作失败，已保留可恢复状态。";
/// 窗口置顶切换未生效提示。
const MSG_PIN_FAILED: &str = "窗口置顶状态未能生效。";
/// 面板事件队列溢出提示。
const MSG_EVENT_OVERFLOW: &str = "窗口事件过多，已合并部分事件。";
/// 面板事件通道关闭提示。
const MSG_EVENT_CHANNEL_CLOSED: &str = "窗口事件通道已关闭，仍可通过托盘恢复。";

/// 窗口图钉切换请求事件：面板只发出意图，不直接改动窗口层级或本地状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ToggleWindowPin;

/// 底部提示类型。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    /// 普通状态。
    Info,
    /// 成功反馈。
    Success,
    Warning,
    /// 失败反馈。
    Error,
}

/// 底部短提示。
struct Toast {
    text: &'static str,
    kind: ToastKind,
}

/// 拖动负载：仅包含投影行号、源账户 ID 与提交时修订号。
#[derive(Clone, Debug, PartialEq, Eq)]
struct DragPayload {
    row: usize,
    id: String,
    revision: u64,
}

/// 拖动预览：固定尺寸与“移动账户”文案，不包含密钥或验证码。
struct DragPreview {
    theme: theme::Theme,
    zh: bool,
}

/// 右键菜单目标：按稳定账户 ID 与本地修订号跟踪，仅保存锚点坐标。
struct AccountMenu {
    id: String,
    revision: u64,
    anchor: Point<Pixels>,
}

/// 删除确认目标：按稳定账户 ID 与本地修订号跟踪，仅保存确认正文。
struct DeleteConfirm {
    id: String,
    revision: u64,
    display_name: String,
}

/// 单个编辑弹层及其事件订阅；target 为 None 表示新建。
struct EditorSession {
    editor: Entity<Editor>,
    return_focus: Option<gpui::FocusHandle>,
    target: Option<String>,
    revision: u64,
    _subscriptions: [Subscription; 2],
}

/// 空状态的主/次操作。
#[derive(Clone, Copy, PartialEq, Eq)]
enum EmptyAction {
    /// 直接进入现有添加账户流程。
    Add,
    /// 清空搜索并还焦搜索框。
    ClearSearch,
}

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(86.))
            .h(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .bg(rgba(self.theme.card))
            .font_family(FONT_FAMILY)
            .text_size(px(11.))
            .text_color(rgba(self.theme.text))
            .child(if self.zh {
                MSG_DRAG_MOVE
            } else {
                "Move account"
            })
    }
}

/// 分组展开/收起的可见内容过渡类型；只影响绘制透明度，不改变布局与命中区。
#[derive(Clone, Debug, PartialEq, Eq)]
enum GroupTransitionKind {
    ExpandGroup(String),
    CollapseGroup(String),
    ExpandAll,
    CollapseAll,
}

/// 当前进行中的分组过渡；只在变化期间使用，不创建每行时钟。
#[derive(Clone, Debug)]
struct ActiveGroupTransition {
    kind: GroupTransitionKind,
    started_at: Instant,
}

/// 每帧计算一次的分组过渡参数，由虚拟列表所有可见行共享。
#[derive(Clone, Debug)]
struct TransitionFrame {
    kind: GroupTransitionKind,
    progress: f32,
}

/// GPUI 根实体，持有列表投影、搜索框、提示与计时任务。
pub struct Panel {
    prefs: Preferences,
    cloud: Entity<Cloud>,
    material: Material,
    zh: bool,
    remote_write: bool,
    autostart: bool,
    startup_pending: bool,
    release: Option<String>,
    updating: bool,
    pages: Pages,
    accounts: Accounts,
    writer: Writer,
    tx: async_channel::Sender<Action>,
    theme: theme::Theme,
    dark: bool,
    /// 隔离夹具通过 --dark 显式强制深色，外观事件不得回退为系统浅色。
    dark_override: bool,
    high_contrast: bool,
    animate: bool,
    search: Entity<Input>,
    query: String,
    grouped: bool,
    by_name: bool,
    /// 持久化的折叠集合；搜索临时折叠不写入这里。
    collapsed: HashSet<String>,
    /// 搜索期间用户主动折叠的分组；改关键词或退出搜索时清空。
    search_collapsed: HashSet<String>,
    /// 已排序投影对应的修订号。None 表示下次绘制或 Enter 前需更新。
    projection_revision: Option<u64>,
    nav: navigation::Navigation,
    pressed: Option<(u64, usize, usize)>,
    compact: bool,
    confirm_focus: [gpui::FocusHandle; 2],
    menu_focus: [gpui::FocusHandle; 8],
    footer_focus: [gpui::FocusHandle; 4],
    wait_focus: gpui::FocusHandle,
    items: Vec<Item>,
    empty_library: bool,
    no_results: bool,
    list_state: ListState,
    measured_width: Option<gpui::Pixels>,
    now: u64,
    visible: bool,
    shown_at: Option<Instant>,
    visibility_generation: u64,
    position_feedback: Option<Task<()>>,
    menu_open: bool,
    /// 点击底栏图标后短暂撤销工具提示，使旧提示/待出现提示立即取消。
    footer_tooltip_hidden: bool,
    footer_tooltip_task: Option<Task<()>>,
    /// 分组展开/收起过渡；无过渡时为空，空闲不请求动画帧。
    group_transition: Option<ActiveGroupTransition>,
    transition_frame: Option<TransitionFrame>,
    context_menu: Option<AccountMenu>,
    group_menu_anchor: Option<Point<Pixels>>,
    delete_confirm: Option<DeleteConfirm>,
    editor: Option<EditorSession>,
    focus_search_pending: bool,
    qr_downloading: bool,
    copy: CopyState,
    copy_task: Option<Task<()>>,
    /// 运行时确认的窗口置顶状态；点击图钉只发出事件，不回填本地状态。
    window_pinned: bool,
    /// 运行时确认的贴边停靠状态；停靠移离与 300ms 计时由运行时接管。
    docked: bool,
    /// 最近一次已成功投递给运行时的界面交互保护；None 表示尚未同步。
    window_protection: Option<crate::platform::windows::panel::InteractionProtection>,
    /// 搜索框 Ctrl+C 复制完成后，静态搜索词不再构成持续贴边保护。
    search_copy_suppressed: bool,
    /// 当前投影对应的账户行首尾位置，按真实邻项一次计算。
    placements: Vec<Option<RowPlacement>>,
    /// 快照修订号对应的只读行身份元数据，避免每帧扫描全库。
    identities: Vec<RowIdentity>,
    identity_revision: Option<u64>,
    saving: bool,
    toast: Option<Toast>,
    feedback_generation: u64,
    tick_task: Option<Task<()>>,
    idle_task: Option<Task<()>>,
    blur_task: Option<Task<()>>,
    feedback_task: Option<Task<()>>,
    /// 上一帧或本帧列表实际绘制过的账户索引，用于裁剪验证码缓存。
    rendered: HashSet<usize>,
    /// 输入与窗口激活订阅，随实体存活。
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ToggleWindowPin> for Panel {}

impl Panel {
    /// 创建根实体；初始隐藏，由 `set_visible` 控制显示。
    pub fn new(
        accounts: Accounts,
        writer: Writer,
        tx: async_channel::Sender<Action>,
        material: Material,
        dark: bool,
        dark_override: bool,
        prefs: Preferences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // 高对比度优先使用系统调色板，否则按浅深色与玻璃开关生成。
        let theme = material
            .high_contrast
            .unwrap_or_else(|| theme::palette(dark, material.glass));
        let high_contrast = material.high_contrast.is_some();
        let cfg = prefs.settings();
        let zh = system::chinese(cfg.language);
        let snapshot = Snapshot {
            vault: accounts.snapshot(),
            revision: accounts.revision(),
        };
        let cloud = cx.new(|cx| Cloud::new(snapshot, cfg.auto_sync, cfg.proxy.clone(), cx));
        let cloud_sub = cx.subscribe(&cloud, |this, _, event, cx| this.on_cloud(event, cx));
        let search = cx.new(|cx| {
            let mut input = Input::new(
                if zh {
                    PLACEHOLDER_SEARCH
                } else {
                    "Search accounts"
                },
                cx,
            );
            input.set_colors(dark, material.high_contrast.map(|t| (t.text, t.accent)));
            input.set_font_size(theme::font_px(cfg.font_scale));
            input
        });

        let query = String::new();
        #[cfg(not(feature = "migration-fixture"))]
        let (grouped, compact) = (true, false);
        #[cfg(feature = "migration-fixture")]
        let (grouped, compact) = match std::env::var("KEYDEN_FIXTURE_VIEW").as_deref() {
            Ok("flat-compact") => (false, true),
            Ok("flat-standard") => (false, false),
            Ok("grouped-compact") => (true, true),
            Ok("grouped-standard") | Err(_) => (true, false),
            _ => panic!("未知的隔离列表视图"),
        };
        let by_name = cfg.sort_mode == "name";
        let collapsed = prefs.collapsed().clone();
        let search_collapsed = HashSet::new();
        let effective = effective_collapsed(&query, &collapsed, &search_collapsed);
        let items = accounts.project_sorted(&query, grouped, effective, by_name);
        Self::prepare_search(&accounts, cx);
        let revision = accounts.revision();
        let identities: Vec<RowIdentity> = accounts
            .snapshot()
            .tokens
            .iter()
            .map(RowIdentity::from_token)
            .collect();
        let placements = row_placements(&items, |index| {
            identities
                .get(index)
                .is_some_and(|identity| identity.pinned)
        });
        let nav = navigation::Navigation::initial(&accounts, &items);
        let empty_library = accounts.is_empty();
        let no_results = !empty_library && items.is_empty();
        let list_state = ListState::new(items.len(), ListAlignment::Top, px(LIST_OVERDRAW))
            .with_uniform_item_height(px(token_row::row_height(
                theme::font_px(cfg.font_scale) as f32,
                compact,
            )));

        // 输入框任何通知都先比较文本，只有文本变化才重建投影，避免光标移动触发重建。
        let input_observation = cx.observe(&search, |this, input, cx| {
            this.on_search_input_activity(cx);
            if input.read(cx).text() != this.query {
                this.sync_query(&input.read(cx).text().to_owned(), cx);
            }
        });
        // 图钉事件真实订阅并保存在实体中；只转发运行时动作，不直接改层级。
        let pin_subscription = cx.subscribe_self(|this, _: &ToggleWindowPin, cx| {
            this.on_toggle_window_pin(cx);
        });
        // 窗口激活变化用于失焦隐藏，订阅保存在实体中避免提前释放。
        let activation_observation = cx.observe_window_activation(window, |this, window, cx| {
            this.on_activation_changed(window, cx);
        });
        let appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            if this.prefs.settings().theme == ThemeMode::System && !this.dark_override {
                this.dark = resolve_dark(
                    this.prefs.settings().theme,
                    window.appearance(),
                    this.dark_override,
                );
                this.theme = this
                    .material
                    .high_contrast
                    .unwrap_or_else(|| theme::palette(this.dark, this.material.glass));
                this.search.update(cx, |input, cx| {
                    input.set_colors(
                        this.dark,
                        this.material.high_contrast.map(|t| (t.text, t.accent)),
                    );
                    cx.notify();
                });
                this.refresh_appearance(cx);
                this.refresh_general(cx);
                cx.notify();
            }
        });

        let now = keyden_core::unix_now();
        Self {
            prefs,
            cloud,
            material,
            zh,
            remote_write: false,
            autostart: false,
            startup_pending: false,
            release: None,
            updating: false,
            pages: Pages::default(),
            accounts,
            writer,
            tx,
            theme,
            dark,
            dark_override,
            high_contrast,
            animate: material.animate,
            search,
            query,
            grouped,
            by_name,
            collapsed,
            search_collapsed,
            projection_revision: Some(revision),
            nav,
            pressed: None,
            compact,
            confirm_focus: std::array::from_fn(|_| cx.focus_handle()),
            menu_focus: std::array::from_fn(|_| cx.focus_handle()),
            footer_focus: std::array::from_fn(|_| cx.focus_handle().tab_index(0).tab_stop(true)),
            wait_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            items,
            empty_library,
            no_results,
            list_state,
            measured_width: None,
            now,
            visible: false,
            shown_at: None,
            visibility_generation: 0,
            position_feedback: None,
            menu_open: false,
            footer_tooltip_hidden: false,
            footer_tooltip_task: None,
            group_transition: None,
            transition_frame: None,
            context_menu: None,
            group_menu_anchor: None,
            delete_confirm: None,
            editor: None,
            focus_search_pending: false,
            qr_downloading: false,
            copy: CopyState::default(),
            copy_task: None,
            window_pinned: false,
            docked: false,
            window_protection: None,
            search_copy_suppressed: false,
            placements,
            identities,
            identity_revision: Some(revision),
            saving: false,
            toast: None,
            feedback_generation: 0,
            tick_task: None,
            idle_task: None,
            blur_task: None,
            feedback_task: None,
            rendered: HashSet::new(),
            _subscriptions: vec![
                input_observation,
                activation_observation,
                cloud_sub,
                appearance_sub,
                pin_subscription,
            ],
        }
    }

    fn prepare_search(accounts: &Accounts, cx: &mut Context<Self>) {
        if let Some(prepare) = accounts.search_warmup() {
            cx.background_executor()
                .spawn(async move { prepare() })
                .detach();
        }
    }

    /// 关闭写线程发送端并等待队列排空，复用写线程自身关闭逻辑。
    pub fn shutdown_writer(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        self.cloud.update(cx, |cloud, _| cloud.shutdown());
        let written = self.writer.shutdown();
        let settings = self.prefs.shutdown();
        written.and(settings)
    }

    /// 切换名称排序；变化时按名称模式重建列表投影。
    pub fn set_sort_by_name(&mut self, by_name: bool, cx: &mut Context<Self>) {
        if self.by_name != by_name {
            self.by_name = by_name;
            self.rebuild_projection(cx);
        }
    }

    /// 提交变更并异步等待写线程结果；保存中拒绝重复提交，入队失败立即显示固定错误。
    fn submit_change(&mut self, change: Change, cx: &mut Context<Self>) -> bool {
        if self.saving {
            return false;
        }
        let receiver = match self.writer.submit(self.accounts.revision(), change) {
            Ok(receiver) => receiver,
            Err(error) => {
                self.show_submit_error(&error, cx);
                return false;
            }
        };
        self.saving = true;
        // 保存/异步提交期间立即同步交互保护，避免停靠移离提前收起。
        cx.notify();
        // 任务不随隐藏取消，弱实体释放后结果自动丢弃。
        let task = cx.spawn(async move |this, cx| {
            let result = match receiver.recv().await {
                Ok(result) => result,
                Err(_) => Err(String::new()),
            };
            let _ = this.update(cx, |panel, cx| {
                panel.handle_commit(result, cx);
            });
        });
        task.detach();
        true
    }

    /// 处理写线程结果：成功发布才关闭编辑弹层或删除确认；失败按弹层类型回交错误。
    fn handle_commit(&mut self, result: Result<Commit, String>, cx: &mut Context<Self>) {
        self.saving = false;
        match result {
            Ok(commit) => {
                let Commit {
                    snapshot,
                    schedule_push,
                    batch,
                } = commit;
                if batch.as_ref().is_some_and(|stats| stats.added.is_empty()) {
                    self.finish_page(Ok(batch), cx);
                    self.show_feedback("未新增账户", ToastKind::Info, cx);
                    return;
                }
                let old_len = self.accounts.snapshot().tokens.len();
                if self
                    .accounts
                    .publish(snapshot.vault.clone(), snapshot.revision)
                {
                    if let Some(page) = &self.pages.settings {
                        page.update(cx, |page, cx| {
                            page.vault_changed(snapshot.vault.clone(), cx)
                        });
                    }
                    if let Some(target) = self
                        .editor
                        .as_ref()
                        .and_then(|editor| editor.target.as_ref())
                    {
                        self.nav.edited = Some(target.clone());
                    } else if batch.is_some() || self.editor.is_some() {
                        // stage_batch 仅按提交顺序追加成功项，保留多次提交的 ID 至返回列表。
                        self.nav.added.extend(
                            snapshot
                                .vault
                                .tokens
                                .iter()
                                .skip(old_len)
                                .map(|token| token.id.clone()),
                        );
                    }
                    self.remote_write = false;
                    self.cloud
                        .update(cx, |sync, cx| sync.saved(snapshot, schedule_push, cx));
                    self.finish_page(Ok(batch), cx);
                    let editor_closed = self.editor.take().is_some();
                    if editor_closed && self.pages.add.is_some() {
                        self.pages.pending = Some(Route::List);
                    }
                    let confirm_closed = self.delete_confirm.take().is_some();
                    if editor_closed || confirm_closed {
                        self.focus_search_pending = true;
                    }
                    // 添加向导、设置页和隐藏状态下不绘制列表，返回时按最新快照构建一次。
                    if self.visible && self.pages.on_list() {
                        self.rebuild_projection(cx);
                    } else {
                        self.projection_revision = None;
                        self.copy.clear();
                        self.copy_task = None;
                    }
                    Self::prepare_search(&self.accounts, cx);
                    self.after_commit(schedule_push, cx);
                } else {
                    self.handle_commit_error("stale", cx);
                }
            }
            Err(error) => self.handle_commit_error(&error, cx),
        }
    }

    /// 提交失败：编辑器保留草稿并显示行内固定错误，其余动作使用底部固定提示。
    fn handle_commit_error(&mut self, error: &str, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.remote_write) {
            self.cloud.update(cx, |cloud, cx| cloud.pull_failed(cx));
        }
        self.finish_page(Err(error.to_owned()), cx);
        let message = commit_error_message(error);
        if self.editor.is_some() {
            self.fail_editor(message, cx);
        } else {
            self.show_submit_error(error, cx);
        }
    }

    /// 成功发布后的固定阶段：本地写入显示“已保存”，远端替换显示“已更新”。
    fn after_commit(&mut self, schedule_push: bool, cx: &mut Context<Self>) {
        let message = if schedule_push {
            MSG_SAVED
        } else {
            MSG_UPDATED
        };
        self.show_feedback(message, ToastKind::Success, cx);
    }

    /// 将写线程错误映射为固定本地化文案；成功对勾由独立一次性任务管理。
    fn show_submit_error(&mut self, error: &str, cx: &mut Context<Self>) {
        let message = commit_error_message(error);
        self.show_feedback(message, ToastKind::Error, cx);
    }

    /// 拖动落点：校验保存状态、修订号、源 ID 与投影映射后提交移动。
    fn handle_drop(&mut self, payload: &DragPayload, target_row: usize, cx: &mut Context<Self>) {
        if let Some(change) = move_change(
            &self.accounts,
            &self.items,
            self.by_name,
            self.saving,
            payload,
            target_row,
        ) {
            let _ = self.submit_change(change, cx);
        }
    }

    /// 结构或排序变化时立即重建并通知视图。
    fn rebuild_projection(&mut self, cx: &mut Context<Self>) {
        self.update_projection();
        cx.notify();
    }

    fn ensure_projection(&mut self) {
        if projection_stamp_stale(self.projection_revision, self.accounts.revision()) {
            self.update_projection();
        }
    }

    fn update_projection(&mut self) {
        let previous_top = self.list_state.logical_scroll_top();
        let items = {
            let collapsed =
                effective_collapsed(&self.query, &self.collapsed, &self.search_collapsed);
            self.accounts
                .project_sorted(&self.query, self.grouped, collapsed, self.by_name)
        };
        let empty_library = self.accounts.is_empty();
        // 现有投影有匹配时至少保留 Header 或 Account，空投影即无结果。
        let no_results = !empty_library && items.is_empty();
        let count = items.len();
        self.sync_identities();
        let placements = row_placements(&items, |index| {
            self.identities
                .get(index)
                .is_some_and(|identity| identity.pinned)
        });
        self.placements = placements;
        self.items = items;
        self.empty_library = empty_library;
        self.no_results = no_results;
        self.projection_revision = Some(self.accounts.revision());
        self.group_transition = None;
        self.transition_frame = None;
        if self.copy.invalidate_revision(self.accounts.revision()) {
            self.copy_task = None;
        }
        self.list_state
            .reset_with_uniform_height(count, px(self.account_height()));
        self.remap_selection(previous_top);
        self.rendered.clear();
        self.accounts.clear_codes();
    }

    /// 快照修订号变化时一次构建只读行身份元数据；不在每帧遍历全库。
    fn sync_identities(&mut self) {
        let revision = self.accounts.revision();
        if self.identity_revision == Some(revision) {
            return;
        }
        let snapshot = self.accounts.snapshot();
        self.identities = snapshot
            .tokens
            .iter()
            .map(RowIdentity::from_token)
            .collect();
        self.identity_revision = Some(revision);
    }

    /// 重新显示或返回列表时复用已测行高，避免按账户总数重建 GPUI 列表树。
    fn refresh_for_display(&mut self, cx: &mut Context<Self>) {
        if projection_stamp_stale(self.projection_revision, self.accounts.revision()) {
            self.rebuild_projection(cx);
        }
        self.restore_position();
        self.rendered.clear();
    }

    /// 控制面板显示状态：显示时清缓存、重读并恢复聚焦；隐藏时释放任务与验证码并暂停编辑器。
    pub fn set_visible(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.set_visible_with_focus(visible, true, window, cx);
    }

    /// 按运行时实际显隐同步面板内容；`focus` 为 false 表示边缘悬停非激活展开，
    /// 不抢原应用输入焦点，只有显式唤出才恢复搜索框、编辑器或添加页焦点。
    pub(crate) fn set_visible_with_focus(
        &mut self,
        visible: bool,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.visibility_generation = self.visibility_generation.wrapping_add(1);
        self.idle_task = None;
        let editor = self.editor.as_ref().map(|session| session.editor.clone());
        if visible {
            self.visible = true;
            self.search_copy_suppressed = false;
            self.shown_at = Some(Instant::now());
            self.accounts.clear_codes();
            self.rendered.clear();
            self.copy.clear();
            self.copy_task = None;
            self.toast = None;
            self.focus_search_pending = false;
            self.context_menu = None;
            self.group_menu_anchor = None;
            self.footer_tooltip_hidden = false;
            self.footer_tooltip_task = None;
            self.group_transition = None;
            self.transition_frame = None;
            self.feedback_generation = self.feedback_generation.wrapping_add(1);
            self.feedback_task = None;
            self.tick_task = None;
            self.blur_task = None;
            self.now = keyden_core::unix_now();
            // 保持原有显示时序：先清理验证码并刷新投影，再启动整秒任务与还焦。
            if self.pages.on_list() {
                self.refresh_for_display(cx);
                self.tick_task = Some(Self::spawn_tick(window, cx));
            }
            if let Some(editor) = editor {
                editor.update(cx, |editor, cx| {
                    editor.set_visible(true, cx);
                    if focus {
                        editor.focus_first(window, cx);
                    }
                });
            } else if let Some(page) = &self.pages.add {
                if focus {
                    page.update(cx, |add, cx| add.focus_paste(window, cx));
                }
            } else if self.pages.on_list() && focus {
                let focus_handle = self.search.read(cx).focus_handle(cx);
                window.focus(&focus_handle, cx);
            }
            self.sync_window_protection(window, cx);
            cx.notify();
        } else {
            self.visible = false;
            self.pressed = None;
            if let Some(add) = &self.pages.add {
                add.update(cx, |page, _| page.cancel_scan());
            }
            if self.window_pinned && self.pages.on_list() {
                self.remember_position();
            }
            self.stop_row_feedback();
            self.search_copy_suppressed = false;
            self.shown_at = None;
            self.tick_task = None;
            self.blur_task = None;
            self.feedback_task = None;
            self.copy_task = None;
            self.focus_search_pending = false;
            self.context_menu = None;
            self.group_menu_anchor = None;
            self.footer_tooltip_hidden = false;
            self.footer_tooltip_task = None;
            self.group_transition = None;
            self.transition_frame = None;
            self.delete_confirm = None;
            self.feedback_generation = self.feedback_generation.wrapping_add(1);
            self.copy.clear();
            self.toast = None;
            self.accounts.clear_codes();
            self.rendered.clear();
            // 非置顶实际收起后清空列表搜索与临时折叠，下次显示恢复完整列表；
            // 置顶期间主动收起保留本次搜索，由运行时回填图钉状态。
            if should_clear_search_on_hide(self.window_pinned) {
                let had_search = !self.query.is_empty()
                    || !self.search_collapsed.is_empty()
                    || !self.search.read(cx).text().is_empty();
                self.query.clear();
                self.search_collapsed.clear();
                let search = self.search.clone();
                search.update(cx, |input, cx| input.clear(cx));
                if had_search {
                    self.projection_revision = None;
                }
                self.reset_top();
            }
            if let Some(editor) = editor {
                editor.update(cx, |editor, cx| editor.set_visible(false, cx));
            }
            self.schedule_idle_trim(cx);
            self.sync_window_protection(window, cx);
            cx.notify();
        }
    }

    /// 标记原生托盘菜单是否打开；打开期间失焦复查禁止发送隐藏。
    pub fn menu(&mut self, open: bool) {
        self.menu_open = open;
    }

    /// 回填运行时确认的窗口置顶状态；只更新界面与失焦复查，不执行任何原生调用。
    /// 状态变化时使旧失焦/延迟任务失效。
    #[allow(dead_code)]
    pub(crate) fn set_window_pinned(&mut self, pinned: bool, cx: &mut Context<Self>) {
        if self.window_pinned == pinned {
            return;
        }
        self.window_pinned = pinned;
        self.visibility_generation = self.visibility_generation.wrapping_add(1);
        self.blur_task = None;
        cx.notify();
    }

    /// 当前已确认的窗口置顶状态。
    #[allow(dead_code)]
    pub(crate) fn window_pinned(&self) -> bool {
        self.window_pinned
    }

    /// 回填运行时确认的贴边停靠状态；停靠状态变化时使旧失焦任务失效，
    /// 移离后的 300ms 计时与收起由运行时接管。
    #[allow(dead_code)]
    pub(crate) fn set_docked(&mut self, docked: bool, cx: &mut Context<Self>) {
        if self.docked == docked {
            return;
        }
        self.docked = docked;
        self.visibility_generation = self.visibility_generation.wrapping_add(1);
        self.blur_task = None;
        cx.notify();
    }

    /// 当前已确认的贴边停靠状态。
    #[allow(dead_code)]
    pub(crate) fn docked(&self) -> bool {
        self.docked
    }

    /// 自动隐藏的交互保护条件：托盘/弹出菜单、编辑与确认弹层、文件对话框、
    /// 输入法组合、搜索正文编辑、保存/提交中与账户拖动。不含图钉/停靠本身，
    /// 由运行时结合 window_pinned()/docked() 分别处理普通失焦与停靠移离。
    #[allow(dead_code)]
    pub(crate) fn auto_hide_protected(&self, window: &Window, cx: &App) -> bool {
        self.current_interaction_protection(window, cx)
            .is_protected()
    }

    /// 自动隐藏整体暂停条件：图钉、停靠或任一交互保护。停靠移离请使用
    /// auto_hide_protected() 与 window_pinned() 区分，避免停靠自身永久阻止移离收起。
    #[allow(dead_code)]
    pub(crate) fn auto_hide_paused(&self, window: &Window, cx: &App) -> bool {
        self.window_pinned || self.docked || self.auto_hide_protected(window, cx)
    }

    /// 托盘和页面按钮统一在下一帧切换页面。
    pub fn route(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Add | Action::Settings
                if !self.overlay_open() && !self.saving && !self.pages.busy(cx) =>
            {
                self.pages.pending = Some(if matches!(action, Action::Add) {
                    Route::Add
                } else {
                    Route::Settings(0)
                });
                cx.notify();
            }
            // 若协调者统一经 route 转发菜单状态，也同步失焦保护标记。
            Action::Menu(open) => self.menu(open),
            _ => {}
        }
    }

    /// 还焦搜索框，用于清除搜索、空状态操作与模态层关闭。
    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus_handle = self.search.read(cx).focus_handle(cx);
        window.focus(&focus_handle, cx);
        cx.notify();
    }

    /// 弹层是否打开；打开期间禁止列表 Enter 复制与拖动。
    fn overlay_open(&self) -> bool {
        self.context_menu.is_some()
            || self.group_menu_anchor.is_some()
            || self.delete_confirm.is_some()
            || self.editor.is_some()
    }

    /// 打开新建或编辑弹层；保存中或已有编辑器时忽略，目标按 ID 与当前修订号记录。
    pub fn open_editor(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.editor.is_some() {
            return;
        }
        let source = match &id {
            Some(target) => match self.accounts.token(target) {
                Some(token) => Some(token),
                None => return,
            },
            None => None,
        };
        let revision = self.accounts.revision();
        self.context_menu = None;
        self.group_menu_anchor = None;
        self.delete_confirm = None;
        self.focus_search_pending = false;
        let theme = self.theme;
        let dark = self.dark;
        let high_contrast = self.high_contrast;
        self.stop_row_feedback();
        let return_focus = window.focused(cx);
        let editor = cx.new(|cx| {
            Editor::new(
                source.as_ref(),
                theme,
                dark,
                high_contrast,
                self.zh,
                self.font_size(),
                window,
                cx,
            )
        });
        let subscription = cx.subscribe_in(
            &editor,
            window,
            |this, _editor, event: &EditorEvent, window, cx| {
                this.on_editor_event(event, window, cx);
            },
        );
        let observation = cx.observe(&editor, |this, _editor, cx| {
            this.mark_window_protection_dirty(cx);
        });
        self.editor = Some(EditorSession {
            editor,
            return_focus,
            target: id,
            revision,
            _subscriptions: [subscription, observation],
        });
        cx.notify();
    }

    /// 编辑器事件：空闲取消关闭并还焦；保存校验修订后提交 Add 或 Update。
    fn on_editor_event(
        &mut self,
        event: &EditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::Cancel => {
                if self.saving {
                    return;
                }
                if let Some(session) = self.editor.take() {
                    if let Some(page) = &self.pages.add {
                        page.update(cx, |add, cx| add.focus_paste(window, cx));
                        if let Some(focus) = session.return_focus {
                            window.focus(&focus, cx);
                        }
                    } else {
                        self.focus_search(window, cx);
                    }
                    cx.notify();
                }
            }
            EditorEvent::Save(token) => {
                if self.saving {
                    return;
                }
                let Some((target, opened_revision)) = self
                    .editor
                    .as_ref()
                    .map(|session| (session.target.clone(), session.revision))
                else {
                    return;
                };
                match editor_change(
                    target.as_deref(),
                    opened_revision,
                    self.accounts.revision(),
                    token,
                ) {
                    Ok(change) => {
                        if self.submit_change(change, cx) {
                            cx.notify();
                        } else {
                            self.fail_editor(MSG_SAVE_FAILED, cx);
                        }
                    }
                    Err(message) => self.fail_editor(message, cx),
                }
            }
        }
    }

    /// 保存失败回交编辑器：恢复可操作并保留草稿，显示固定错误。
    fn fail_editor(&mut self, message: &'static str, cx: &mut Context<Self>) {
        let editor = match self.editor.as_ref() {
            Some(session) => session.editor.clone(),
            None => return,
        };
        let message = self.localize(message);
        editor.update(cx, |editor, cx| editor.set_save_error(message, cx));
    }

    /// 菜单动作：先收起菜单再按枚举执行；目标过期时显示固定修订错误。
    fn on_menu_action(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        let AccountMenu {
            id,
            revision,
            anchor: _,
        } = menu;
        if action == MenuAction::Dismiss {
            self.focus_search(window, cx);
            cx.notify();
            return;
        }
        let token = match target_token(&self.accounts, &id, revision) {
            Some(token) => token,
            None => {
                self.focus_search(window, cx);
                self.show_feedback(MSG_STALE, ToastKind::Error, cx);
                return;
            }
        };
        match action {
            MenuAction::Edit => {
                self.open_editor(Some(id), window, cx);
                cx.notify();
                return;
            }
            MenuAction::TogglePin => {
                if self.submit_change(Change::TogglePin(id), cx) {
                    cx.notify();
                }
            }
            MenuAction::CopyCode => {
                self.copy_account_by_id(&id, revision, cx);
            }
            MenuAction::Wait => self.start_wait(&id, cx),
            MenuAction::CopyLink => {
                let text = token.otpauth_url();
                self.copy_text(&text, cx);
            }
            MenuAction::CopyCommand => {
                let text = token.cli_command();
                self.copy_text(&text, cx);
            }
            MenuAction::DownloadQr => {
                self.start_qr_download(token, cx);
            }
            MenuAction::Delete => {
                self.stop_row_feedback();
                let display_name = layout::secondary_text(
                    Some(&RowIdentity::from_token(&token)),
                    &token.display_name(),
                    None,
                );
                self.delete_confirm = Some(DeleteConfirm {
                    id,
                    revision,
                    display_name,
                });
                window.focus(&self.confirm_focus[0], cx);
                cx.notify();
                return;
            }
            MenuAction::Dismiss => return,
        }
        self.focus_search(window, cx);
        cx.notify();
    }

    /// 确认框回调：取消只关闭不写；确认后按目标修订发 Delete，保存期间保持忙碌。
    fn on_confirm_delete(&mut self, ok: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if !ok {
            if self.delete_confirm.take().is_some() {
                self.focus_search(window, cx);
                cx.notify();
            }
            return;
        }
        let Some(confirm) = self.delete_confirm.as_ref() else {
            return;
        };
        let id = confirm.id.clone();
        let revision = confirm.revision;
        if target_token(&self.accounts, &id, revision).is_none() {
            self.delete_confirm = None;
            self.focus_search(window, cx);
            self.show_feedback(MSG_STALE, ToastKind::Error, cx);
            return;
        }
        if self.submit_change(Change::Delete(id), cx) {
            cx.notify();
        }
    }

    /// 写入纯文本剪贴板；仅在 arboard 成功后显示成功提示，失败显示固定错误。
    fn copy_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.stop_row_feedback();
        let result = copy::write_clipboard(text);
        match result {
            Ok(()) => self.show_feedback(MSG_COPIED, ToastKind::Success, cx),
            Err(_) => self.show_feedback(MSG_COPY_FAILED, ToastKind::Error, cx),
        }
    }

    /// 后台下载二维码：同一时刻仅允许一个任务，完成后回到前台显示固定成功或失败提示。
    fn start_qr_download(&mut self, token: Token, cx: &mut Context<Self>) {
        if self.qr_downloading {
            return;
        }
        self.qr_downloading = true;
        let background = cx
            .background_executor()
            .spawn(async move { crate::platform::windows::qr_export::save_and_reveal(&token) });
        let foreground = cx.spawn(async move |this, cx| {
            let result = background.await;
            let _ = this.update(cx, |panel, cx| panel.finish_qr_download(result, cx));
        });
        foreground.detach();
    }

    /// 二维码任务结束：恢复可点击状态并显示固定成功或失败提示。
    fn finish_qr_download(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        self.qr_downloading = false;
        let (message, kind) = qr_feedback(&result);
        self.show_feedback(message, kind, cx);
    }

    /// 构建账户右键菜单层；目标修订失效时丢弃菜单状态。
    fn render_context_menu(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (anchor, id, revision) = match self.context_menu.as_ref() {
            Some(menu) => (menu.anchor, menu.id.clone(), menu.revision),
            None => return None,
        };
        if revision != self.accounts.revision() {
            self.context_menu = None;
            return None;
        }
        let token = match self.accounts.token(&id) {
            Some(token) => token,
            None => {
                self.context_menu = None;
                return None;
            }
        };
        let weak = cx.weak_entity();
        Some(overlays::menu(
            anchor,
            window.viewport_size(),
            token.is_pinned,
            self.zh,
            self.theme,
            self.font_size() as f32 / 13.,
            &self.menu_focus,
            move |action, window, cx| {
                let _ = weak.update(cx, |panel, cx| panel.on_menu_action(action, window, cx));
            },
        ))
    }

    /// 构建删除确认层；保存中禁用取消与重复确认。
    fn render_delete_confirm(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let confirm = self.delete_confirm.as_ref()?;
        let body = confirm.display_name.clone();
        let weak = cx.weak_entity();
        Some(overlays::confirm(
            self.localize(CONFIRM_DELETE_TITLE).to_owned(),
            body,
            self.localize(CONFIRM_DELETE_OK).to_owned(),
            self.localize(CONFIRM_DELETE_CANCEL).to_owned(),
            self.theme,
            self.saving,
            self.font_size() as f32 / 13.,
            &self.confirm_focus,
            move |ok, window, cx| {
                let _ = weak.update(cx, |panel, cx| panel.on_confirm_delete(ok, window, cx));
            },
        ))
    }

    /// 窗口激活状态变化：失活时先复查图钉、停靠与交互保护；停靠移离由运行时接管，
    /// 仍失活且显示代号未变且允许普通失焦收起时才发送隐藏。
    fn on_activation_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_window_activation_changed(window, cx);
    }

    /// 汇总失焦复查使用的状态；不读取搜索正文，普通模式允许带搜索词切回目标应用后收起。
    fn blur_guard(&self, cx: &mut Context<Self>) -> AutoHideInput {
        let composing = self.search.read(cx).composing();
        AutoHideInput {
            pinned: self.window_pinned,
            docked: self.docked,
            menu_open: self.menu_open,
            dialog: self.pages.dialog,
            submitting: self.pages.submitting,
            saving: self.saving,
            overlay: self.context_menu.is_some()
                || self.group_menu_anchor.is_some()
                || self.delete_confirm.is_some()
                || self.editor.is_some(),
            composing,
            search_text: !self.query.is_empty(),
            dragging: cx.has_active_drag(),
        }
    }

    /// 创建单一整秒对齐任务：仅显示时运行，隐藏时由外部丢弃任务取消。
    fn spawn_tick(window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        let first_wait = millis_until_next_second();
        cx.spawn_in(window, async move |this, cx| {
            let mut wait = first_wait;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(wait))
                    .await;
                let updated = this.update(cx, |panel, cx| {
                    if !panel.visible {
                        return false;
                    }
                    panel.now = keyden_core::unix_now();
                    panel.copy.tick(panel.now);
                    cx.notify();
                    true
                });
                match updated {
                    Ok(true) => wait = millis_until_next_second(),
                    _ => return,
                }
            }
        })
    }

    /// 撤销底栏所有已显示与待出现的工具提示；短暂抑制后恢复，避免点击后旧提示残留。
    fn dismiss_footer_tooltips(&mut self, cx: &mut Context<Self>) {
        self.footer_tooltip_hidden = true;
        self.footer_tooltip_task = None;
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(FOOTER_TOOLTIP_DISMISS_MS))
                .await;
            let _ = this.update(cx, |panel, cx| {
                if panel.footer_tooltip_hidden {
                    panel.footer_tooltip_hidden = false;
                    cx.notify();
                }
            });
        });
        self.footer_tooltip_task = Some(task);
        cx.notify();
    }

    /// 启动分组展开/收起过渡；关闭动效或非变化期间保持直接切换。
    fn start_group_transition(&mut self, kind: GroupTransitionKind, cx: &mut Context<Self>) {
        self.group_transition = transition_start(self.animate, kind, Instant::now());
        self.transition_frame = None;
        cx.notify();
    }

    /// 每帧仅在有过渡时计算一次透明度进度并请求下一帧；无过渡时立即清空。
    fn update_transition_frame(&mut self, window: &mut Window) {
        let Some(active) = self.group_transition.as_ref() else {
            self.transition_frame = None;
            return;
        };
        let elapsed = active
            .started_at
            .elapsed()
            .as_millis()
            .min(u128::from(u64::MAX)) as u64;
        let kind = active.kind.clone();
        if !self.animate {
            self.group_transition = None;
            self.transition_frame = None;
            return;
        }
        match transition_progress(elapsed) {
            Some(progress) => {
                self.transition_frame = Some(TransitionFrame { kind, progress });
                window.request_animation_frame();
            }
            None => {
                self.group_transition = None;
                self.transition_frame = None;
            }
        }
    }

    /// 清空搜索框并确保焦点仍留在搜索框，便于继续输入。
    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let search = self.search.clone();
        search.update(cx, |input, cx| input.clear(cx));
        self.focus_search(window, cx);
    }

    /// 切换分组菜单；点击分组按钮打开或收起，打开时关闭账户右键菜单。
    fn toggle_group_menu(
        &mut self,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.group_menu_anchor.take().is_some() {
            cx.notify();
            return;
        }
        self.context_menu = None;
        self.nav.detail = None;
        window.focus(&self.menu_focus[0], cx);
        self.group_menu_anchor = Some(anchor);
        cx.notify();
    }

    /// 设置分组/平铺模式并在实际变化时重建投影；切换模式时丢弃搜索临时折叠。
    fn set_grouped(&mut self, grouped: bool, cx: &mut Context<Self>) {
        if self.grouped == grouped {
            return;
        }
        self.grouped = grouped;
        self.search_collapsed.clear();
        self.rebuild_projection(cx);
    }

    fn on_group_menu_action(
        &mut self,
        action: GroupMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.group_menu_anchor = None;
        match action {
            GroupMenuAction::Dismiss => {}
            GroupMenuAction::Grouped => self.set_grouped(true, cx),
            GroupMenuAction::Flat => self.set_grouped(false, cx),
            GroupMenuAction::ExpandAll => self.expand_all(cx),
            GroupMenuAction::CollapseAll => self.collapse_all(cx),
        }
        window.focus(&self.footer_focus[2], cx);
        cx.notify();
    }

    /// 打开当前分组菜单；锚点为点击位置，窗口边缘自动反向展开。
    fn render_group_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let anchor = self.group_menu_anchor?;
        let weak = cx.weak_entity();
        Some(overlays::group_menu(
            anchor,
            window.viewport_size(),
            self.grouped,
            has_group_headers(&self.items),
            self.zh,
            self.theme,
            self.font_size() as f32 / 13.,
            &self.menu_focus,
            move |action, window, cx| {
                let _ = weak.update(cx, |panel, cx| {
                    panel.on_group_menu_action(action, window, cx)
                });
            },
        ))
    }

    /// 折叠全部当前可见分组标题；搜索中只改临时折叠，不覆盖持久折叠。
    fn collapse_all(&mut self, cx: &mut Context<Self>) {
        let keys = visible_group_keys(&self.items);
        if search_active(&self.query) {
            if keys != self.search_collapsed {
                self.search_collapsed = keys;
                self.rebuild_projection(cx);
                self.start_group_transition(GroupTransitionKind::CollapseAll, cx);
            }
            return;
        }
        if collapse_visible_groups(&mut self.collapsed, &keys) {
            self.save_collapse(cx);
            self.start_group_transition(GroupTransitionKind::CollapseAll, cx);
        }
    }

    /// 展开全部分组；搜索中仅清空临时折叠，持久折叠保留。
    fn expand_all(&mut self, cx: &mut Context<Self>) {
        if search_active(&self.query) {
            if !self.search_collapsed.is_empty() {
                self.search_collapsed.clear();
                self.rebuild_projection(cx);
                self.start_group_transition(GroupTransitionKind::ExpandAll, cx);
            }
            return;
        }
        let keys = visible_group_keys(&self.items);
        if expand_visible_groups(&mut self.collapsed, &keys) {
            self.save_collapse(cx);
            self.start_group_transition(GroupTransitionKind::ExpandAll, cx);
        }
    }

    /// 切换单个分组的折叠状态；搜索中仅改临时折叠。
    fn toggle_group(&mut self, key: &str, cx: &mut Context<Self>) {
        if search_active(&self.query) {
            if !self.search_collapsed.remove(key) {
                self.search_collapsed.insert(key.to_owned());
            }
            self.rebuild_projection(cx);
        } else {
            if !self.collapsed.remove(key) {
                self.collapsed.insert(key.to_owned());
            }
            self.save_collapse(cx);
        }
        // 连点时每次重建都会清理旧过渡；按最新状态重新开始，旧动画不再残留。
        let collapsed_now =
            effective_collapsed(&self.query, &self.collapsed, &self.search_collapsed).contains(key);
        let kind = if collapsed_now {
            GroupTransitionKind::CollapseGroup(key.to_owned())
        } else {
            GroupTransitionKind::ExpandGroup(key.to_owned())
        };
        self.start_group_transition(kind, cx);
    }

    fn save_collapse(&mut self, cx: &mut Context<Self>) {
        if self
            .prefs
            .apply(Edit::Collapsed(self.collapsed.clone()))
            .is_err()
        {
            self.collapsed = self.prefs.collapsed().clone();
            self.show_feedback(MSG_SAVE_FAILED, ToastKind::Error, cx);
        }
        self.rebuild_projection(cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible
            || !window.is_window_active()
            || !self.pages.on_list()
            || self.menu_open
            || self.editor.is_some()
            || self.pages.busy(cx)
            || cx.has_active_drag()
            || self.search.read(cx).composing()
            || self.search.read(cx).interaction_guard(window).dragging
        {
            return;
        }
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        if event.is_held && !matches!(key, "up" | "down") {
            return;
        }
        if self.saving {
            return;
        }
        if self.overlay_open() {
            let handles: &[gpui::FocusHandle] = if self.delete_confirm.is_some() {
                &self.confirm_focus
            } else if self.context_menu.is_some() {
                &self.menu_focus
            } else if has_group_headers(&self.items) {
                &self.menu_focus[..4]
            } else {
                &self.menu_focus[..2]
            };
            match key {
                "escape" => {
                    self.context_menu = None;
                    self.delete_confirm = None;
                    if self.group_menu_anchor.take().is_some() {
                        window.focus(&self.footer_focus[2], cx);
                        cx.notify();
                    } else {
                        self.focus_search(window, cx);
                    }
                }
                "tab" | "down" | "up" => {
                    let i = handles
                        .iter()
                        .position(|f| f.is_focused(window))
                        .unwrap_or(0);
                    let backward = key == "up" || key == "tab" && mods.shift;
                    let next = if backward {
                        i + handles.len() - 1
                    } else {
                        i + 1
                    };
                    window.focus(&handles[next % handles.len()], cx);
                    cx.notify();
                }
                _ => return, // Enter/Space 由 GPUI 在聚焦控件上派发一次 click。
            }
            cx.stop_propagation();
            return;
        }

        if key == "tab" {
            if mods.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
            return;
        }
        if mods.control && !mods.shift && !mods.alt && !mods.platform {
            match key {
                "c" => {
                    self.on_search_copy_shortcut(window, cx);
                    return;
                }
                "f" => {
                    self.focus_search(window, cx);
                    self.search
                        .update(cx, |input, cx| input.select_content(window, cx));
                    self.show_detail(cx);
                }
                "n" => self.navigate(Route::Add, window, cx),
                "," | "comma" => self.navigate(Route::Settings(0), window, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if mods.modified() {
            return;
        }
        match key {
            "escape" => {
                if self.copy.waiting() {
                    self.cancel_wait();
                    cx.notify();
                } else {
                    let _ = self.tx.try_send(Action::Hide);
                }
            }
            "up" | "down" | "enter"
                if key != "enter" || self.search.read(cx).focus_handle(cx).is_focused(window) =>
            {
                if !enter_to_copy(self.overlay_open(), self.search.read(cx).composing()) {
                    return;
                }
                let search = self.search.read(cx);
                if search.text() != self.query {
                    self.sync_query(&search.text().to_owned(), cx);
                }
                self.ensure_projection();
                self.sync_scroll(window);
                if key == "enter" {
                    if let Some(id) = self.nav.id().map(str::to_owned) {
                        self.copy_account_by_id(&id, self.accounts.revision(), cx);
                    }
                } else {
                    self.focus_search(window, cx);
                    self.move_selection(key == "up", cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// 展示底部短提示，并安排两秒后清理；旧提示任务在新提示出现时取消。
    fn show_feedback(&mut self, text: &'static str, kind: ToastKind, cx: &mut Context<Self>) {
        self.feedback_generation = self.feedback_generation.wrapping_add(1);
        let generation = self.feedback_generation;
        self.toast = Some(Toast {
            text: self.localize(text),
            kind,
        });
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(FEEDBACK_MS))
                .await;
            let _ = this.update(cx, |panel, cx| {
                if panel.feedback_generation == generation {
                    panel.toast = None;
                    cx.notify();
                }
            });
        });
        self.feedback_task = Some(task);
        cx.notify();
    }

    /// 绘制单个虚拟列表项：分组标题或账户行。
    fn render_list_item(
        &mut self,
        index: usize,
        now: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(item) = self.items.get(index).cloned() else {
            return div().into_any();
        };
        match item {
            Item::Header { key, title, count } => {
                let collapsed =
                    effective_collapsed(&self.query, &self.collapsed, &self.search_collapsed)
                        .contains(&key);
                self.render_group_header(index, key, title, count, collapsed, cx)
            }
            Item::Account(account_index) => {
                self.render_account(index, account_index, now, window, cx)
            }
        }
    }

    /// 分组标题：高 32、整行可点击切换折叠；右侧显示当前匹配账户数，长名称单行省略。
    fn render_group_header(
        &mut self,
        list_index: usize,
        key: String,
        title: String,
        count: usize,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hover_bg = rgba(self.hover_color());
        let active_bg = rgba(self.active_color());
        let muted = rgba(self.muted_color());
        let chevron = if collapsed {
            ICON_CHEVRON_RIGHT
        } else {
            ICON_CHEVRON_DOWN
        };
        let pinned = key == layout::PINNED_KEY;
        let title = if !self.zh && pinned {
            "Pinned".to_owned()
        } else {
            title
        };
        let base = layout::group_font_size(self.font_size() as f32, self.compact);
        let summary = layout::group_count_text(count);
        let gap = bottom_gap_px(
            item_bottom_gap(&self.items, &self.placements, list_index),
            self.compact,
        );
        let opacity = transition_opacity_for_header(self.transition_frame.as_ref(), &key);
        let mut inner = div()
            .id(ElementId::NamedInteger(
                "group-header".into(),
                list_index as u64,
            ))
            .tab_index(0)
            .focus_visible(|s| s.border_2().border_color(rgba(self.theme.accent)))
            .h(px(layout::GROUP_HEADER_HEIGHT))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .pl(px(8.))
            .pr(px(8.))
            .rounded(px(8.))
            .opacity(opacity)
            .cursor(CursorStyle::PointingHand)
            .hover(move |style| style.bg(hover_bg))
            .active(move |style| style.bg(active_bg))
            .on_click(cx.listener(move |this, event, window, cx| {
                this.toggle_group(&key, cx);
                if !matches!(event, gpui::ClickEvent::Keyboard(_)) {
                    this.focus_search(window, cx);
                }
            }))
            .child(
                div()
                    .flex_none()
                    .font_family(ICON_FONT)
                    .text_size(px(9.))
                    .text_color(muted)
                    .child(chevron),
            );
        if pinned {
            inner = inner.child(
                div()
                    .flex_none()
                    .font_family(ICON_FONT)
                    .text_size(px(10.))
                    .text_color(rgba(self.theme.accent))
                    .child(ICON_PIN),
            );
        }
        inner = inner
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(FONT_FAMILY)
                    .text_size(px(base))
                    .line_height(px((base * 1.3).round()))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgba(group_title_color(self.theme, self.high_contrast)))
                    .child(title),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(FONT_FAMILY)
                    .text_size(px((base - 1.).max(10.)))
                    .text_color(muted)
                    .child(summary),
            );
        div().w_full().pb(px(gap)).child(inner).into_any()
    }

    /// 只在虚拟列表要求绘制时取码，按账户索引保留短时交互状态。
    fn render_account(
        &mut self,
        list_index: usize,
        account_index: usize,
        now: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(display) = self.accounts.live_code(account_index, now) else {
            return div().into_any();
        };
        // 记录本帧实际绘制的账户索引，供下一帧裁剪缓存。
        self.rendered.insert(account_index);
        let placement = self
            .placements
            .get(list_index)
            .copied()
            .flatten()
            .unwrap_or(RowPlacement {
                kind: RowKind::CrossSource,
                first: true,
                last: true,
                pinned: display.pinned,
            });
        let provider_title = match placement.kind {
            RowKind::ProviderHeader { header_index } => match self.items.get(header_index) {
                Some(Item::Header { title, .. }) => Some(title.as_str()),
                _ => None,
            },
            RowKind::CrossSource => None,
        };
        let revision = self.accounts.revision();
        let account_id = self.accounts.id(account_index);
        let copied = account_id.is_some_and(|id| self.copy.matches(id, revision));
        let selected = self.nav.row() == Some(list_index);
        let data = Row {
            identity: self.identities[account_index].presentation(provider_title),
            compact: self.compact,
            selected,
            highlighted: selected
                && (self.nav.highlight.is_some()
                    || self
                        .copy
                        .current()
                        .is_some_and(|v| v.response == Response::Ready)),
            show_identity: selected && self.nav.detail.is_some() && !self.overlay_open(),
            detail_above: selected && self.nav.detail.is_some() && self.detail_above(list_index),
            width: (window.viewport_size().width.as_f32() - 2. - 2. * HEADER_PADDING_X).max(0.),
            code: display.code,
            remaining: display.remaining,
            period: display.period,
            copied,
            pinned: display.pinned,
            high_contrast: self.high_contrast,
            base_size: theme::font_px(self.prefs.settings().font_scale) as f32,
            edges: RowEdges {
                first: placement.first,
                last: placement.last,
            },
            zh: self.zh,
        };
        let row = token_row::enhanced_row(
            data,
            self.theme,
            self.dark,
            self.animate,
            window,
            cx,
            account_index,
        );
        let gap = bottom_gap_px(
            item_bottom_gap(&self.items, &self.placements, list_index),
            self.compact,
        );
        let opacity =
            transition_opacity_for_row(self.transition_frame.as_ref(), &placement, &self.items);

        let mut container = div()
            .id(ElementId::NamedInteger(
                "account-row".into(),
                account_index as u64,
            ))
            .w_full()
            .opacity(opacity)
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.pressed = Some((revision, account_index, list_index));
                    if this.nav.detail.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                let pressed = this.pressed.take();
                if pressed.is_some_and(|(rev, _, _)| rev != this.accounts.revision())
                    || revision != this.accounts.revision()
                {
                    this.stop_row_feedback();
                    this.show_feedback(MSG_ACCOUNT_CHANGED, ToastKind::Error, cx);
                    return;
                }
                let hit = Some((revision, account_index, list_index));
                if pressed != hit
                    || this.items.get(list_index) != Some(&Item::Account(account_index))
                {
                    return;
                }
                if let Some(id) = this.accounts.id(account_index).map(str::to_owned) {
                    this.select_row(Some(list_index));
                    this.focus_search(window, cx);
                    this.copy_account_by_id(&id, revision, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if !can_open_context_menu(this.editor.is_some(), this.saving)
                        || this.accounts.revision() != revision
                        || this.search.read(cx).composing()
                    {
                        return;
                    }
                    let Some(id) = this.accounts.id(account_index).map(str::to_owned) else {
                        return;
                    };
                    this.pressed = None;
                    this.select_row(Some(list_index));
                    this.nav.detail = None;
                    this.group_menu_anchor = None;
                    window.focus(&this.menu_focus[0], cx);
                    this.context_menu = Some(AccountMenu {
                        id,
                        revision,
                        anchor: event.position,
                    });
                    cx.notify();
                }),
            );
        // 仅手动排序且无弹层时启用原生拖拽；负载只携带投影行号、源 ID 与修订号。
        if !self.by_name && !self.overlay_open() {
            if let Some(id) = account_id.map(str::to_owned) {
                let payload = DragPayload {
                    row: list_index,
                    id,
                    revision: self.accounts.revision(),
                };
                let theme = self.theme;
                let zh = self.zh;
                container = container
                    .on_drag(
                        payload,
                        move |_payload: &DragPayload, _offset, _window, cx| {
                            cx.new(|_| DragPreview { theme, zh })
                        },
                    )
                    .on_drop(
                        cx.listener(move |this, payload: &DragPayload, _window, cx| {
                            this.handle_drop(payload, list_index, cx);
                        }),
                    );
            }
        }
        div()
            .w_full()
            .pb(px(gap))
            .child(container.child(row))
            .into_any()
    }

    /// 固定头部：顶部独占搜索框；清空图标输入后出现，仅搜索框周围空白可移动窗口。
    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let muted = self.muted_color();
        let composing = self.search.read(cx).composing();
        let focused = self.search.read(cx).focus_handle(cx).is_focused(window);
        let active_input = !self.query.is_empty() || composing;
        let hover_bg = rgba(self.hover_color());
        let active_bg = rgba(self.active_color());
        let mut search_box = div()
            .id("search-box")
            .occlude()
            .flex_1()
            .min_w_0()
            .h(px(SEARCH_HEIGHT))
            .px(px(10.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .rounded(px(SEARCH_RADIUS))
            .bg(rgba(self.search_background_color()))
            .border_1()
            .border_color(rgba(search_focus_border_color(
                self.theme,
                self.dark,
                self.high_contrast,
                focused,
                active_input,
            )))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    // 点击搜索框空白或图标区域也聚焦输入框，保证可继续键入。
                    this.focus_search(window, cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(ICON_FONT)
                    .text_size(px(15.))
                    .text_color(rgba(muted))
                    .child(ICON_SEARCH),
            )
            .child(div().flex_1().min_w_0().child(self.search.clone()));
        // 清空图标仅在搜索词非空时出现。
        if !self.query.is_empty() {
            let theme = self.theme;
            let dark = self.dark;
            let high_contrast = self.high_contrast;
            let hint = self.localize("清除搜索").to_owned();
            let base_size = self.font_size() as f32;
            search_box = search_box.child(
                div()
                    .id("search-clear")
                    .tab_index(0)
                    .focus_visible(|s| s.border_2().border_color(rgba(theme.accent)))
                    .occlude()
                    .flex_none()
                    .size(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |style| style.bg(hover_bg))
                    .active(move |style| style.bg(active_bg))
                    .tooltip_show_delay(Duration::from_millis(500))
                    .tooltip(move |_window, cx| {
                        overlays::tooltip_view(
                            hint.clone(),
                            theme,
                            dark,
                            high_contrast,
                            base_size,
                            cx,
                        )
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.clear_search(window, cx);
                    }))
                    .child(
                        div()
                            .font_family(ICON_FONT)
                            .text_size(px(10.))
                            .text_color(rgba(self.theme.text))
                            .child(ICON_CLEAR),
                    ),
            );
        }
        // Windows 通过命中测试返回 HTCAPTION；搜索框的 occlude 保留客户区输入。
        let mut drag_region = div().id("panel-drag-region").absolute().inset_0();
        if !self.overlay_open() {
            drag_region = drag_region.window_control_area(gpui::WindowControlArea::Drag);
        }
        let content = div()
            .relative()
            .size_full()
            .px(px(HEADER_PADDING_X))
            .flex()
            .flex_row()
            .items_center()
            .child(search_box);
        div()
            .relative()
            .flex_none()
            .h(px(HEADER_HEIGHT))
            .w_full()
            .child(drag_region)
            .child(content)
    }

    /// 无结果与空库共用的居中提示布局，可选主/次操作按钮。
    fn render_empty_state(
        &self,
        title: &'static str,
        hint: &'static str,
        action: Option<(&'static str, EmptyAction)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.font_size() as f32 / 13.;
        let accent = if self.high_contrast {
            self.theme.text
        } else {
            self.theme.accent
        };
        let glyph = if self.empty_library {
            "\u{e72e}"
        } else {
            ICON_SEARCH
        };
        let mut container = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8. * scale))
            .px(px(24.))
            .child(
                div()
                    .flex_none()
                    .size(px(54. * scale))
                    .rounded(px(16. * scale))
                    .mb(px(5. * scale))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgba(if self.high_contrast {
                        self.theme.card
                    } else {
                        theme::mix(self.theme.panel, accent, 0.10)
                    }))
                    .when(self.high_contrast, |tile| {
                        tile.border_1().border_color(rgba(accent))
                    })
                    .child(
                        div()
                            .font_family(ICON_FONT)
                            .text_color(rgba(accent))
                            .text_size(px(25. * scale))
                            .line_height(px(28. * scale))
                            .child(glyph),
                    ),
            )
            .child(
                div()
                    .text_size(px(16. * scale))
                    .line_height(px(23. * scale))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgba(self.theme.text))
                    .text_center()
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(12. * scale))
                    .text_color(rgba(self.muted_color()))
                    .text_center()
                    .child(hint),
            );
        if let Some((label, action)) = action {
            let button: Stateful<Div> = match action {
                EmptyAction::Add => {
                    let background = self.accent_background();
                    let foreground = self.accent_foreground();
                    let button = div()
                        .id("empty-add-button")
                        .occlude()
                        .h(px(EMPTY_ACTION_HEIGHT * scale.max(1.)))
                        .px(px(18. * scale))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .rounded(px(8.))
                        .bg(background)
                        .font_family(FONT_FAMILY)
                        .text_size(px(12. * scale))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgba(foreground))
                        .cursor(CursorStyle::PointingHand)
                        .on_click(cx.listener(|this, _, _window, _cx| {
                            let _ = this.tx.try_send(Action::Add);
                        }))
                        .child(
                            div()
                                .flex_none()
                                .font_family(ICON_FONT)
                                .text_size(px(12. * scale))
                                .child(ICON_ADD),
                        )
                        .child(label);
                    if self.high_contrast {
                        button
                    } else {
                        button
                            .hover(|style| style.opacity(0.9))
                            .active(|style| style.opacity(0.82))
                    }
                }
                EmptyAction::ClearSearch => {
                    let border = if self.high_contrast {
                        self.theme.text
                    } else if self.dark {
                        0xffffff29
                    } else {
                        0x0000001f
                    };
                    let hover_bg = rgba(self.hover_color());
                    let active_bg = rgba(self.active_color());
                    let button = div()
                        .id("empty-clear-button")
                        .occlude()
                        .h(px(EMPTY_ACTION_HEIGHT * scale.max(1.)))
                        .px(px(12.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgba(border))
                        .font_family(FONT_FAMILY)
                        .text_size(px(12. * scale))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgba(self.theme.text))
                        .cursor(CursorStyle::PointingHand)
                        .hover(move |style| style.bg(hover_bg))
                        .active(move |style| style.bg(active_bg))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_search(window, cx);
                        }))
                        .child(
                            div()
                                .flex_none()
                                .font_family(ICON_FONT)
                                .text_size(px(11.))
                                .text_color(rgba(self.muted_color()))
                                .child(ICON_CLEAR),
                        )
                        .child(label);
                    button
                }
            };
            container = container.child(
                div().mt(px(6.)).child(
                    button
                        .tab_index(0)
                        .focus_visible(|s| s.border_2().border_color(rgba(self.theme.text))),
                ),
            );
        }
        container
    }

    fn accent_background(&self) -> Background {
        Background::from(rgba(theme::filled_accent(self.theme, self.dark)))
    }

    /// 添加按钮前景色；高对比度沿用系统配色的对比关系。
    fn accent_foreground(&self) -> u32 {
        if self.high_contrast {
            self.theme.card
        } else {
            0xffffffff
        }
    }

    fn muted_color(&self) -> u32 {
        if self.high_contrast {
            self.theme.text
        } else if self.dark {
            0xc2c4d8ff
        } else {
            0x484a59ff
        }
    }

    fn hover_color(&self) -> u32 {
        if self.high_contrast {
            self.theme.card
        } else if self.dark {
            0xffffff14
        } else {
            0x0000000d
        }
    }

    fn active_color(&self) -> u32 {
        if self.high_contrast {
            self.theme.card
        } else if self.dark {
            0xffffff26
        } else {
            0x0000001a
        }
    }

    fn search_background_color(&self) -> u32 {
        search_surface_color(self.theme, self.dark, self.high_contrast)
    }

    fn separator_color(&self) -> u32 {
        if self.high_contrast {
            self.theme.text
        } else if self.dark {
            0xffffff1a
        } else {
            0x00000014
        }
    }

    fn toast_color(&self, kind: ToastKind) -> u32 {
        if self.high_contrast {
            return self.theme.text;
        }
        match kind {
            ToastKind::Info => self.theme.text,
            ToastKind::Success => theme::success_color(self.dark),
            ToastKind::Error => theme::danger_color(self.dark),
            ToastKind::Warning => theme::warning_color(self.dark),
        }
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 界面状态变化后统一在此比较并同步原生交互保护，不产生额外通知循环。
        self.sync_window_protection(window, cx);
        // 隐藏时只绘制空面板底色，避免 hide 后的通知触发验证码重算与缓存回填。
        if !self.visible {
            return div().size_full().bg(rgba(self.theme.panel));
        }
        if let Some(dest) = self.pages.pending.take() {
            self.group_menu_anchor = None;
            self.navigate(dest, window, cx);
        }
        if !self.pages.on_list() {
            // 切页/进入子页时撤销分组菜单与过渡，返回列表时不恢复旧弹层/动画。
            self.group_menu_anchor = None;
            self.group_transition = None;
            self.transition_frame = None;
        }
        if let Some(view) = self.secondary_view() {
            return view;
        }
        self.ensure_projection();
        self.sync_scroll(window);
        self.locate_saved(cx);
        self.update_transition_frame(window);
        if !self.copy.waiting() && self.wait_focus.is_focused(window) && !self.overlay_open() {
            self.focus_search_pending = true;
        }
        // 提交成功关闭弹层后无窗口引用，延后一帧将焦点还回搜索框。
        if self.focus_search_pending {
            self.focus_search_pending = false;
            cx.defer_in(window, |panel, window, cx| {
                panel.focus_search(window, cx);
            });
        }
        // 每帧先按上一帧实际绘制集合裁剪验证码缓存，只保留可见与小范围预取。
        self.accounts.retain_codes(&self.rendered);
        self.rendered.clear();

        let now = self.now;
        let theme = self.theme;
        let high_contrast = self.high_contrast;
        let border = if high_contrast {
            theme.text
        } else if self.dark {
            0xffffff1f
        } else {
            0x0000001a
        };

        let header = self.render_header(window, cx);
        let body: AnyElement = if self.empty_library {
            self.render_empty_state(
                self.localize("还没有账户"),
                self.localize("添加账户后将显示在这里"),
                Some((self.localize("添加账户"), EmptyAction::Add)),
                cx,
            )
            .into_any()
        } else if self.no_results {
            self.render_empty_state(
                self.localize("没有匹配的账户"),
                self.localize("请尝试其他关键词"),
                Some((self.localize("清除搜索"), EmptyAction::ClearSearch)),
                cx,
            )
            .into_any()
        } else {
            // GPUI 0.3 首次布局及宽度变化会清空所有高度提示。
            // 下一帧仅补齐缺少的提示，保留已测高度和滚动锚点。
            let width = window.viewport_size().width;
            if self.measured_width != Some(width) {
                self.measured_width = Some(width);
                cx.on_next_frame(window, move |panel, window, cx| {
                    if panel.visible && window.viewport_size().width == width {
                        panel.list_state = panel
                            .list_state
                            .clone()
                            .with_uniform_item_height(px(panel.account_height()));
                        cx.notify();
                    } else if panel.measured_width == Some(width) {
                        panel.measured_width = None;
                    }
                });
                window.request_animation_frame();
            }
            let entity = cx.entity();
            let list_state = self.list_state.clone();
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_row()
                .child(
                    list(list_state, move |index, window, cx| {
                        entity.update(cx, |panel, cx| {
                            panel.render_list_item(index, now, window, cx)
                        })
                    })
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl(px(layout::LIST_PADDING_X))
                    .pr(px(layout::LIST_PADDING_X - 6.)),
                )
                .child(
                    super::scrollbar::scrollbar(
                        &self.list_state,
                        self.theme,
                        self.dark,
                        self.high_contrast,
                        window,
                        cx,
                    )
                    .flex_none()
                    .w(px(6.))
                    .h_full(),
                )
                .into_any()
        };
        let footer = self.render_footer(cx);
        let editor_layer = self.editor.as_ref().map(|session| session.editor.clone());
        let group_menu_layer = self.render_group_menu(window, cx);
        let menu_layer = self.render_context_menu(window, cx);
        let confirm_layer = self.render_delete_confirm(cx);

        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .font_family(FONT_FAMILY)
            .text_size(px(theme::font_px(self.prefs.settings().font_scale) as f32))
            .line_height(px(20.))
            .text_color(rgba(theme.text))
            .bg(rgba(theme.panel))
            .rounded(px(PANEL_RADIUS))
            .border_1()
            .border_color(rgba(border))
            .overflow_hidden()
            .on_key_down(cx.listener(Self::on_key_down))
            .when(self.nav.detail.is_some(), |root| {
                root.on_mouse_move(cx.listener(|this, _, _, cx| {
                    if this.nav.detail.take().is_some() {
                        cx.notify();
                    }
                }))
            })
            .child(header);
        root = root.child(body).child(footer);
        if let Some(group_menu_layer) = group_menu_layer {
            root = root.child(group_menu_layer);
        }
        if let Some(menu_layer) = menu_layer {
            root = root.child(menu_layer);
        }
        if let Some(confirm_layer) = confirm_layer {
            root = root.child(confirm_layer);
        }
        if let Some(editor_layer) = editor_layer {
            root = root.child(editor_layer);
        }
        root
    }
}

/// 解析当前应使用的深浅色：隔离夹具的显式深色覆盖优先于系统主题。
///
/// 正式构建 `dark_override` 恒为 false，因此完全跟随设置与系统外观。
pub(crate) fn resolve_dark(
    theme: ThemeMode,
    appearance: WindowAppearance,
    dark_override: bool,
) -> bool {
    dark_override || system::dark(theme, appearance)
}

/// 过渡进度：仅在 0..120ms 内返回 0..1；到达或超过时长返回 None。
fn transition_progress(elapsed_ms: u64) -> Option<f32> {
    if elapsed_ms >= GROUP_TRANSITION_MS {
        None
    } else {
        Some((elapsed_ms as f32 / GROUP_TRANSITION_MS as f32).clamp(0., 1.))
    }
}

/// 过渡缓出函数，仅用于绘制透明度，不参与布局计算。
fn transition_ease_out(progress: f32) -> f32 {
    let progress = if progress.is_finite() {
        progress.clamp(0., 1.)
    } else {
        1.
    };
    1. - (1. - progress).powi(3)
}

/// 展开时可见账户行起始/结束透明度：轻微淡入，不改变行高或命中区。
fn row_transition_opacity(progress: f32) -> f32 {
    0.65 + 0.35 * transition_ease_out(progress)
}

/// 收起时组标题起始/结束透明度：轻微回落，避免高度动画影响虚拟列表定位。
fn header_transition_opacity(progress: f32) -> f32 {
    0.62 + 0.38 * transition_ease_out(progress)
}

/// 关闭动效时直接切换；开启动效时建立一次性过渡状态。
fn transition_start(
    animate: bool,
    kind: GroupTransitionKind,
    started_at: Instant,
) -> Option<ActiveGroupTransition> {
    animate.then_some(ActiveGroupTransition { kind, started_at })
}

/// 判断某个可见账户行是否属于当前展开过渡的受影响范围。
fn transition_row_affected(
    kind: &GroupTransitionKind,
    placement: &RowPlacement,
    items: &[Item],
) -> bool {
    match kind {
        GroupTransitionKind::ExpandAll => true,
        GroupTransitionKind::ExpandGroup(key) => match placement.kind {
            RowKind::ProviderHeader { header_index } => matches!(
                items.get(header_index),
                Some(Item::Header { key: header_key, .. }) if header_key == key
            ),
            RowKind::CrossSource => key == layout::PINNED_KEY && placement.pinned,
        },
        GroupTransitionKind::CollapseGroup(_) | GroupTransitionKind::CollapseAll => false,
    }
}

/// 当前帧账户行的透明度；仅展开过渡影响对应行，其余保持 1。
fn transition_opacity_for_row(
    frame: Option<&TransitionFrame>,
    placement: &RowPlacement,
    items: &[Item],
) -> f32 {
    match frame {
        Some(frame) if transition_row_affected(&frame.kind, placement, items) => {
            row_transition_opacity(frame.progress)
        }
        _ => 1.,
    }
}

/// 当前帧分组标题的透明度；收起单组或全部时对应标题轻微回落。
fn transition_opacity_for_header(frame: Option<&TransitionFrame>, key: &str) -> f32 {
    match frame {
        Some(frame) => match &frame.kind {
            GroupTransitionKind::CollapseAll => header_transition_opacity(frame.progress),
            GroupTransitionKind::CollapseGroup(target) if target == key => {
                header_transition_opacity(frame.progress)
            }
            _ => 1.,
        },
        None => 1.,
    }
}

/// 搜索是否激活：纯空白与空串按空搜索处理，与服务层过滤语义一致。
fn search_active(query: &str) -> bool {
    !query.trim().is_empty()
}

/// 非置顶实际收起后清空列表搜索与临时折叠；置顶期间保留本次搜索。
fn should_clear_search_on_hide(window_pinned: bool) -> bool {
    !window_pinned
}

/// 搜索框焦点细描边：未输入时弱焦点色（空搜索框自动聚焦不抢视觉），
/// 用户实际输入或组合输入时加强为强调色；高对比度始终使用系统文字色。
fn search_focus_border_color(
    theme: theme::Theme,
    dark: bool,
    high_contrast: bool,
    focused: bool,
    active_input: bool,
) -> u32 {
    if high_contrast {
        return theme.text;
    }
    if !focused {
        return if dark { 0xffffff14 } else { 0x0000000f };
    }
    if active_input {
        return if dark { 0xa4a2ffff } else { theme.accent };
    }
    let strong = if dark { 0xa4a2ffff } else { theme.accent };
    theme::mix(theme.panel | 0xff, strong, if dark { 0.80 } else { 0.90 })
}

/// 分组标题字色：比正文稍柔和，保持可读对比；高对比度使用系统文字色。
fn group_title_color(theme: theme::Theme, high_contrast: bool) -> u32 {
    if high_contrast {
        theme.text
    } else {
        theme::mix(theme.text, theme.panel, 0.16)
    }
}

/// 独占搜索框弱底色：浅色略深、深色略亮，保留主题透明度；高对比度用系统卡片色。
fn search_surface_color(theme: theme::Theme, dark: bool, high_contrast: bool) -> u32 {
    if high_contrast {
        theme.card
    } else {
        theme::mix(theme.panel, theme.text, if dark { 0.05 } else { 0.04 })
    }
}

/// 当前生效的折叠集合：搜索时使用临时折叠，否则使用持久折叠。
fn effective_collapsed<'a>(
    query: &str,
    persisted: &'a HashSet<String>,
    temporary: &'a HashSet<String>,
) -> &'a HashSet<String> {
    if search_active(query) {
        temporary
    } else {
        persisted
    }
}

/// 投影版本与当前账户修订号不一致时才需要重新排序。
fn projection_stamp_stale(stamp: Option<u64>, revision: u64) -> bool {
    stamp != Some(revision)
}

/// 只把当前可见组头并入持久折叠集合，保留不可见分组的原有折叠状态。
fn collapse_visible_groups(collapsed: &mut HashSet<String>, visible: &HashSet<String>) -> bool {
    let mut changed = false;
    for key in visible {
        changed |= collapsed.insert(key.clone());
    }
    changed
}

/// 当前投影中所有可见分组标题的键，供折叠全部与工具显隐判断。
fn visible_group_keys(items: &[Item]) -> HashSet<String> {
    items
        .iter()
        .filter_map(|item| match item {
            Item::Header { key, .. } => Some(key.clone()),
            Item::Account(_) => None,
        })
        .collect()
}

/// 仅从持久折叠集合中移除当前可见组头，避免平铺模式误改隐藏分组。
fn expand_visible_groups(collapsed: &mut HashSet<String>, visible: &HashSet<String>) -> bool {
    let mut changed = false;
    for key in visible {
        changed |= collapsed.remove(key);
    }
    changed
}

/// 当前投影是否存在有效分组标题；按投影契约只需检查首项：
/// 分组或存在置顶账户时，非空列表以 Header 开头；其他平铺列表以 Account 开头。
fn has_group_headers(items: &[Item]) -> bool {
    matches!(items.first(), Some(Item::Header { .. }))
}

/// 投影的默认选择，供投影回归断言使用。
#[cfg(test)]
fn first_account_index(items: &[Item]) -> Option<usize> {
    items.iter().find_map(|item| match item {
        Item::Account(index) => Some(*index),
        Item::Header { .. } => None,
    })
}

/// 底栏左侧内容来源；优先级固定为临时消息、同步状态，空闲时保持空白。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FooterStatusSource {
    Toast,
    Sync,
    Idle,
}

/// 按消息优先规则决定底栏中间内容；空闲时不再展示常驻复制提示。
fn footer_status_source(
    has_toast: bool,
    sync_busy: bool,
    sync_message: &str,
) -> FooterStatusSource {
    if has_toast {
        FooterStatusSource::Toast
    } else if sync_busy || !sync_message.is_empty() {
        FooterStatusSource::Sync
    } else {
        FooterStatusSource::Idle
    }
}

/// 自动隐藏保护输入；由纯函数分别判断普通失焦与停靠移离。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AutoHideInput {
    pinned: bool,
    docked: bool,
    menu_open: bool,
    dialog: bool,
    submitting: bool,
    saving: bool,
    overlay: bool,
    composing: bool,
    search_text: bool,
    dragging: bool,
}

/// 普通失焦是否允许收起：置顶与停靠优先，停靠移离由运行时接管。
fn blur_should_hide(input: AutoHideInput) -> bool {
    !input.pinned
        && !input.docked
        && !input.menu_open
        && !input.dialog
        && !input.submitting
        && !input.saving
        && !input.overlay
        && !input.composing
        && !input.dragging
}

/// 交互保护条件：菜单、弹层、文件对话框、输入法组合、搜索正文、
/// 保存/提交与账户拖动均暂停贴边收起；空搜索框自动聚焦不构成保护。
fn auto_hide_protection_active(input: &AutoHideInput) -> bool {
    input.menu_open
        || input.dialog
        || input.submitting
        || input.saving
        || input.overlay
        || input.composing
        || input.search_text
        || input.dragging
}

/// 弹层打开或输入法组合态期间禁止 Enter 复制首个账户。
fn enter_to_copy(overlay_open: bool, composing: bool) -> bool {
    !overlay_open && !composing
}

/// 将写线程错误映射为固定本地化文案。
fn commit_error_message(error: &str) -> &'static str {
    match error {
        "duplicate" => MSG_DUPLICATE,
        "stale" => MSG_STALE,
        _ => MSG_SAVE_FAILED,
    }
}

/// 右键菜单是否允许打开：编辑弹层打开或保存中均禁止。
fn can_open_context_menu(editor_open: bool, saving: bool) -> bool {
    !editor_open && !saving
}

/// 按稳定账户 ID 与本地修订号取单条目标草稿拷贝；修订不一致或账户不存在返回 None。
fn target_token(accounts: &Accounts, id: &str, revision: u64) -> Option<Token> {
    if revision != accounts.revision() {
        return None;
    }
    accounts.token(id)
}

/// 按稳定账户 ID 查找当前原数组索引，供复制验证码复用现有索引接口。
fn account_index_by_id(accounts: &Accounts, id: &str) -> Option<usize> {
    accounts.index_by_id(id)
}

/// 编辑器保存：修订变化拒绝旧草稿；新建提交 Add，编辑按目标 ID 提交 Update。
fn editor_change(
    target: Option<&str>,
    opened_revision: u64,
    current_revision: u64,
    token: &Token,
) -> Result<Change, &'static str> {
    if opened_revision != current_revision {
        return Err(MSG_STALE);
    }
    match target {
        Some(id) if token.id == id => Ok(Change::Update(token.clone())),
        Some(_) => Err(MSG_SAVE_FAILED),
        None => Ok(Change::Add(token.clone())),
    }
}

/// 二维码任务结果映射为固定提示文案与类型，不展示原始错误细节。
fn qr_feedback(result: &Result<(), String>) -> (&'static str, ToastKind) {
    match result {
        Ok(()) => (MSG_QR_SAVED, ToastKind::Success),
        Err(error) if error == "reveal failed" => (MSG_QR_REVEAL_FAILED, ToastKind::Error),
        Err(_) => (MSG_QR_FAILED, ToastKind::Error),
    }
}

/// 校验拖动负载并映射为移动变更；保存中、过时修订、源 ID 不符或非法行列均返回 None。
fn move_change(
    accounts: &Accounts,
    items: &[Item],
    by_name: bool,
    saving: bool,
    payload: &DragPayload,
    target_row: usize,
) -> Option<Change> {
    if saving || payload.revision != accounts.revision() {
        return None;
    }
    let (source, target, after) = accounts.drag_ids(items, payload.row, target_row, by_name)?;
    if source != payload.id {
        return None;
    }
    Some(Change::Move {
        source,
        target,
        after,
    })
}

/// 计算失焦复查等待时间：从显示起保留 600ms 宽限，且至少延迟 120ms。
fn blur_wait_ms(shown_at: Option<Instant>) -> u64 {
    let elapsed = shown_at.map(|at| at.elapsed()).unwrap_or(Duration::ZERO);
    let grace_left = Duration::from_millis(BLUR_GRACE_MS).saturating_sub(elapsed);
    let grace_ms = grace_left.as_millis().min(BLUR_GRACE_MS as u128) as u64;
    grace_ms.max(BLUR_RECHECK_MS)
}

/// 距离下一个整秒边界的毫秒数；系统时间异常早于纪元时按 1 秒调度。
fn millis_until_next_second() -> u64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => 1000 - u64::from(elapsed.subsec_millis()),
        Err(_) => 1000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyden_core::base32;
    use keyden_core::models::{TOTPAlgorithm, Token, Vault};
    use std::collections::HashSet;
    use std::sync::Arc;

    const SYNTHETIC_SECRET: &[u8] = b"0123456789abcdef";

    fn token(id: &str, issuer: &str, account: &str, sort_order: i32, is_pinned: bool) -> Token {
        Token {
            id: id.to_owned(),
            issuer: issuer.to_owned(),
            account: account.to_owned(),
            label: String::new(),
            secret: base32::encode(SYNTHETIC_SECRET),
            digits: 6,
            period: 30,
            algorithm: TOTPAlgorithm::Sha1,
            sort_order,
            is_pinned,
            updated_at: 0.0,
        }
    }

    fn accounts_with(tokens: Vec<Token>, revision: u64) -> Accounts {
        let vault = Vault {
            tokens,
            vault_version: 1,
            schema_version: Vault::CURRENT_SCHEMA_VERSION,
            updated_at: 0.0,
        };
        Accounts::from_snapshot(Arc::new(vault), revision)
    }

    #[test]
    fn error_messages_map_to_localized_fixed_text() {
        assert_eq!(commit_error_message("duplicate"), "密钥重复");
        assert_eq!(commit_error_message("stale"), "数据已变化，请重新操作");
        assert_eq!(commit_error_message("save failed"), "保存失败，请重试");
        assert_eq!(commit_error_message("writer closed"), "保存失败，请重试");
        assert_eq!(commit_error_message(""), "保存失败，请重试");
    }

    #[test]
    fn move_change_validates_revision_saving_source_and_rows() {
        let accounts = accounts_with(
            vec![
                token("id-a", "Alpha", "a@example.com", 0, false),
                token("id-b", "Beta", "b@example.com", 1, false),
                token("id-c", "Gamma", "c@example.com", 2, false),
            ],
            7,
        );
        let items = accounts.project_sorted("", false, &HashSet::new(), false);
        // 平铺投影为 [A|0, A|1, A|2]
        let payload = DragPayload {
            row: 0,
            id: "id-a".to_owned(),
            revision: 7,
        };
        match move_change(&accounts, &items, false, false, &payload, 2) {
            Some(Change::Move {
                source,
                target,
                after,
            }) => {
                assert_eq!(source, "id-a");
                assert_eq!(target, "id-c");
                assert!(after);
            }
            _ => panic!("合法拖动应生成移动变更"),
        }
        // 保存中、修订不匹配、源 ID 不匹配、目标越界与名称模式均拒绝
        assert!(move_change(&accounts, &items, false, true, &payload, 2).is_none());
        let stale = DragPayload {
            revision: 6,
            ..payload.clone()
        };
        assert!(move_change(&accounts, &items, false, false, &stale, 2).is_none());
        let wrong_id = DragPayload {
            id: "id-x".to_owned(),
            ..payload.clone()
        };
        assert!(move_change(&accounts, &items, false, false, &wrong_id, 2).is_none());
        assert!(move_change(&accounts, &items, false, false, &payload, 99).is_none());
        assert!(move_change(&accounts, &items, true, false, &payload, 2).is_none());

        // 分组投影为 [H|alpha, A|0, H|beta, A|1, H|gamma, A|2]，源行号按投影行号映射
        let grouped = accounts.project_sorted("", true, &HashSet::new(), false);
        let moved = DragPayload {
            row: 1,
            id: "id-a".to_owned(),
            revision: 7,
        };
        match move_change(&accounts, &grouped, false, false, &moved, 5) {
            Some(Change::Move {
                source,
                target,
                after,
            }) => {
                assert_eq!(source, "id-a");
                assert_eq!(target, "id-c");
                assert!(after);
            }
            _ => panic!("分组投影行号应映射到账户"),
        }
        // 标题行作为源或目标均拒绝
        let header_row = DragPayload {
            row: 2,
            id: "id-b".to_owned(),
            revision: 7,
        };
        assert!(move_change(&accounts, &grouped, false, false, &header_row, 5).is_none());
        assert!(move_change(&accounts, &grouped, false, false, &moved, 4).is_none());
    }

    #[test]
    fn context_menu_requires_idle_editor_and_not_saving() {
        assert!(can_open_context_menu(false, false));
        assert!(!can_open_context_menu(true, false));
        assert!(!can_open_context_menu(false, true));
        assert!(!can_open_context_menu(true, true));
    }

    #[test]
    fn target_token_tracks_id_and_local_revision() {
        let accounts = accounts_with(
            vec![
                token("id-a", "Alpha", "a@example.com", 0, false),
                token("id-b", "Beta", "b@example.com", 1, true),
            ],
            7,
        );
        let found = target_token(&accounts, "id-b", 7).expect("当前修订应取到目标");
        assert_eq!(found.id, "id-b");
        assert!(found.is_pinned);
        // 返回单条草稿拷贝，不持有或修改整库快照。
        let mut copy = found;
        copy.issuer = "Changed".to_owned();
        assert_eq!(accounts.token("id-b").expect("原快照应存在").issuer, "Beta");
        // 旧修订与不存在的 ID 一律拒绝。
        assert!(target_token(&accounts, "id-b", 6).is_none());
        assert!(target_token(&accounts, "id-b", 8).is_none());
        assert!(target_token(&accounts, "missing", 7).is_none());
    }

    #[test]
    fn account_index_by_id_resolves_current_position() {
        let accounts = accounts_with(
            vec![
                token("id-a", "Alpha", "a@example.com", 0, false),
                token("id-b", "Beta", "b@example.com", 1, false),
                token("id-c", "Gamma", "c@example.com", 2, false),
            ],
            3,
        );
        assert_eq!(account_index_by_id(&accounts, "id-a"), Some(0));
        assert_eq!(account_index_by_id(&accounts, "id-b"), Some(1));
        assert_eq!(account_index_by_id(&accounts, "id-c"), Some(2));
        assert_eq!(account_index_by_id(&accounts, "missing"), None);
        assert_eq!(
            account_index_by_id(&accounts_with(Vec::new(), 0), "id-a"),
            None
        );
    }

    #[test]
    fn editor_change_submits_add_or_update_and_rejects_stale_draft() {
        let existing = token("id-a", "Alpha", "a@example.com", 0, false);
        // 新建：修订一致时提交 Add。
        match editor_change(None, 5, 5, &existing) {
            Ok(Change::Add(submitted)) => {
                assert_eq!(submitted.id, "id-a");
                assert!(submitted.secret == existing.secret, "新建草稿应保留密钥");
            }
            _ => panic!("新建草稿应提交 Add"),
        }
        // 编辑：目标 ID 一致时提交 Update。
        match editor_change(Some("id-a"), 5, 5, &existing) {
            Ok(Change::Update(submitted)) => {
                assert_eq!(submitted.id, "id-a");
                assert_eq!(submitted.issuer, "Alpha");
            }
            _ => panic!("编辑草稿应提交 Update"),
        }
        // 修订变化：新旧草稿都拒绝，错误为固定修订文案。
        assert_eq!(editor_change(None, 4, 5, &existing).err(), Some(MSG_STALE));
        assert_eq!(
            editor_change(Some("id-a"), 9, 5, &existing).err(),
            Some(MSG_STALE)
        );
        // 编辑目标与草稿 ID 不一致时拒绝，避免更新错误账户。
        assert_eq!(
            editor_change(Some("id-b"), 5, 5, &existing).err(),
            Some(MSG_SAVE_FAILED)
        );
    }

    #[test]
    fn qr_feedback_uses_fixed_success_and_failure_text() {
        let (ok_text, ok_kind) = qr_feedback(&Ok(()));
        assert_eq!(ok_text, "二维码已保存");
        assert!(ok_kind == ToastKind::Success);
        let (err_text, err_kind) = qr_feedback(&Err("secret detail".to_owned()));
        assert_eq!(err_text, "二维码保存失败");
        assert!(err_kind == ToastKind::Error);
        assert!(!err_text.contains("secret"));
        // 仅精确认出 reveal failed 时使用已保存但定位失败提示。
        let (reveal_text, reveal_kind) = qr_feedback(&Err("reveal failed".to_owned()));
        assert_eq!(reveal_text, "二维码已保存，定位失败");
        assert!(reveal_kind == ToastKind::Error);
        let (other_text, _) = qr_feedback(&Err("reveal failed ".to_owned()));
        assert_eq!(other_text, "二维码保存失败");
    }

    #[test]
    fn delete_confirm_labels_match_contract() {
        assert_eq!(CONFIRM_DELETE_TITLE, "删除账户");
        assert_eq!(CONFIRM_DELETE_OK, "删除");
        assert_eq!(CONFIRM_DELETE_CANCEL, "取消");
    }

    /// 按面板当前规则计算投影，供折叠、搜索与 Enter 目标回归测试复用。
    fn projected(
        accounts: &Accounts,
        query: &str,
        grouped: bool,
        by_name: bool,
        persisted: &HashSet<String>,
        temporary: &HashSet<String>,
    ) -> Vec<Item> {
        let collapsed = effective_collapsed(query, persisted, temporary);
        accounts.project_sorted(query, grouped, collapsed, by_name)
    }

    #[test]
    fn search_expands_persisted_collapsed_groups_temporarily() {
        let accounts = accounts_with(
            vec![
                token("id-0", "Provider-0", "测试账户-0000", 0, false),
                token("id-1", "Provider-0", "测试账户-0001", 1, false),
                token("id-2", "Provider-0", "测试账户-0002", 2, false),
                token("id-3", "Provider-0", "测试账户-0003", 3, false),
            ],
            5,
        );
        let persisted: HashSet<String> = ["provider-0".to_owned()].into_iter().collect();
        let mut temporary = HashSet::new();

        // 全部折叠且未搜索：只见折叠标题，Enter 无目标。
        assert!(!search_active(""));
        assert!(!search_active("   "));
        let collapsed = projected(&accounts, "", true, false, &persisted, &temporary);
        assert_eq!(
            collapsed,
            vec![collapsed_header("provider-0", "Provider-0", 4)]
        );
        assert_eq!(first_account_index(&collapsed), None);
        assert!(has_group_headers(&collapsed));

        // 搜索激活：默认临时展开，即使持久集合折叠了该组也能看到并 Enter 到匹配账户。
        assert!(search_active("0003"));
        let found = projected(&accounts, "0003", true, false, &persisted, &temporary);
        assert_eq!(
            found,
            vec![
                collapsed_header("provider-0", "Provider-0", 1),
                Item::Account(3)
            ]
        );
        assert_eq!(first_account_index(&found), Some(3));
        let effective = effective_collapsed("0003", &persisted, &temporary);
        assert!(!effective.contains("provider-0"));
        assert_eq!(layout::group_count_text(1), "1");

        // 搜索期间手动折叠只写临时集合：箭头/计数/Enter 随投影一致，持久集合不变。
        temporary.insert("provider-0".to_owned());
        let folded = projected(&accounts, "0003", true, false, &persisted, &temporary);
        assert_eq!(
            folded,
            vec![collapsed_header("provider-0", "Provider-0", 1)]
        );
        assert_eq!(first_account_index(&folded), None);
        assert!(effective_collapsed("0003", &persisted, &temporary).contains("provider-0"));
        assert!(persisted.contains("provider-0"));
        assert_eq!(layout::group_count_text(1), "1");

        // 改关键词会重置临时折叠；纯空格退出搜索并恢复持久折叠。
        temporary.clear();
        let next_keyword = projected(&accounts, "0002", true, false, &persisted, &temporary);
        assert_eq!(
            next_keyword,
            vec![
                collapsed_header("provider-0", "Provider-0", 1),
                Item::Account(2)
            ]
        );
        temporary.insert("provider-0".to_owned());
        assert!(!search_active("   "));
        let spaces = projected(&accounts, "   ", true, false, &persisted, &temporary);
        assert_eq!(spaces, collapsed);
        assert_eq!(first_account_index(&spaces), None);
        assert!(persisted.contains("provider-0"));
    }

    #[test]
    fn search_handles_pinned_flat_and_no_result_projection() {
        let accounts = accounts_with(
            vec![
                token("id-p", "Provider-P", "测试账户-0003", 0, true),
                token("id-b", "Beta", "测试账户-0003", 1, false),
                token("id-c", "Beta", "其他账户", 2, false),
            ],
            9,
        );
        let persisted: HashSet<String> = ["__pinned__".to_owned(), "beta".to_owned()]
            .into_iter()
            .collect();
        let mut temporary = HashSet::new();

        // 分组搜索：置顶头与普通组头都默认临时展开，计数为匹配数。
        let grouped = projected(&accounts, "0003", true, false, &persisted, &temporary);
        assert_eq!(
            grouped,
            vec![
                collapsed_header("__pinned__", "置顶", 1),
                Item::Account(0),
                collapsed_header("beta", "Beta", 1),
                Item::Account(1),
            ]
        );
        assert_eq!(first_account_index(&grouped), Some(0));
        temporary.insert("__pinned__".to_owned());
        let pinned_folded = projected(&accounts, "0003", true, false, &persisted, &temporary);
        assert_eq!(
            pinned_folded,
            vec![
                collapsed_header("__pinned__", "置顶", 1),
                collapsed_header("beta", "Beta", 1),
                Item::Account(1),
            ]
        );
        assert_eq!(first_account_index(&pinned_folded), Some(1));
        temporary.clear();

        // 平铺 + 置顶：保留置顶头与折叠工具，折叠全部只作用于当前可见组头。
        let flat_match = projected(&accounts, "0003", false, false, &persisted, &temporary);
        assert_eq!(
            flat_match,
            vec![
                collapsed_header("__pinned__", "置顶", 1),
                Item::Account(0),
                Item::Account(1),
            ]
        );
        assert!(has_group_headers(&flat_match));
        assert_eq!(
            visible_group_keys(&flat_match),
            ["__pinned__".to_owned()].into_iter().collect()
        );
        temporary.extend(visible_group_keys(&flat_match));
        let flat_pinned_folded = projected(&accounts, "0003", false, false, &persisted, &temporary);
        assert_eq!(
            flat_pinned_folded,
            vec![collapsed_header("__pinned__", "置顶", 1), Item::Account(1)]
        );
        temporary.clear();

        // 平铺置顶的“全部展开”只展开可见置顶组，不覆盖隐藏分组的持久折叠。
        let mut persisted_flat = persisted.clone();
        let flat_visible = visible_group_keys(&flat_match);
        assert!(expand_visible_groups(&mut persisted_flat, &flat_visible));
        assert!(!persisted_flat.contains("__pinned__"));
        assert!(persisted_flat.contains("beta"));
        let grouped_visible = visible_group_keys(&grouped);
        assert!(expand_visible_groups(&mut persisted_flat, &grouped_visible));
        assert!(persisted_flat.is_empty());

        // 平铺无置顶匹配：无有效组头，应隐藏折叠工具。
        let flat_no_pin = projected(&accounts, "其他", false, false, &persisted, &temporary);
        assert_eq!(flat_no_pin, vec![Item::Account(2)]);
        assert!(!has_group_headers(&flat_no_pin));

        // 无结果与空库均无有效组头。
        let none = projected(&accounts, "不存在", true, false, &persisted, &temporary);
        assert!(none.is_empty());
        assert!(!has_group_headers(&none));
        assert_eq!(first_account_index(&none), None);
        let empty = accounts_with(Vec::new(), 0);
        let empty_items = projected(&empty, "", true, false, &HashSet::new(), &HashSet::new());
        assert!(empty_items.is_empty());
        assert!(!has_group_headers(&empty_items));
    }

    #[test]
    fn projection_stamp_skips_unchanged_reopen_and_invalidates_publish() {
        // 首次尚未记录版本时需要排序；重开/返回时修订号相同则跳过。
        assert!(projection_stamp_stale(None, 7));
        assert!(!projection_stamp_stale(Some(7), 7));
        // 发布后账户修订号单调递增，必须重新投影。
        assert!(projection_stamp_stale(Some(7), 8));
        assert_eq!(theme::with_alpha(0x5856d6ff, 0x1a), 0x5856d61a);
    }

    #[test]
    fn flat_collapse_and_expand_preserve_hidden_group_state() {
        let accounts = accounts_with(
            vec![
                token("id-p", "Provider-P", "测试账户-0001", 0, true),
                token("id-b", "Beta", "测试账户-0002", 1, false),
                token("id-a", "Alpha", "测试账户-0003", 2, false),
            ],
            4,
        );
        let mut persisted: HashSet<String> = ["beta".to_owned()].into_iter().collect();
        let temporary = HashSet::new();

        // 初始分组：普通组 Beta 已持久折叠，置顶组展开。
        let grouped = projected(&accounts, "", true, false, &persisted, &temporary);
        assert!(has_group_headers(&grouped));
        assert!(effective_collapsed("", &persisted, &temporary).contains("beta"));
        assert!(!effective_collapsed("", &persisted, &temporary).contains("__pinned__"));
        assert_eq!(first_account_index(&grouped), Some(0));

        // 切到平铺置顶：可见组头只有置顶组。
        let flat = projected(&accounts, "", false, false, &persisted, &temporary);
        assert!(has_group_headers(&flat));
        let flat_visible = visible_group_keys(&flat);
        assert_eq!(
            flat_visible,
            ["__pinned__".to_owned()].into_iter().collect()
        );

        // 平铺全部折叠：只并入置顶键，隐藏的普通组 beta 折叠保留。
        assert!(collapse_visible_groups(&mut persisted, &flat_visible));
        assert!(persisted.contains("__pinned__"));
        assert!(persisted.contains("beta"));
        let folded_snapshot = persisted.clone();
        // 重复全部折叠不再产生更改。
        assert!(!collapse_visible_groups(&mut persisted, &flat_visible));
        assert_eq!(persisted, folded_snapshot);
        let flat_folded = projected(&accounts, "", false, false, &persisted, &temporary);
        assert_eq!(first_account_index(&flat_folded), Some(1));

        // 平铺全部展开：只移除置顶键，隐藏的 beta 折叠仍保持。
        assert!(expand_visible_groups(&mut persisted, &flat_visible));
        assert!(!persisted.contains("__pinned__"));
        assert!(persisted.contains("beta"));
        let expanded_snapshot = persisted.clone();
        // 重复全部展开不再产生更改。
        assert!(!expand_visible_groups(&mut persisted, &flat_visible));
        assert_eq!(persisted, expanded_snapshot);

        // 恢复分组后与初始投影一致：Beta 仍折叠、置顶恢复展开。
        let regrouped = projected(&accounts, "", true, false, &persisted, &temporary);
        assert_eq!(regrouped, grouped);
        assert!(effective_collapsed("", &persisted, &temporary).contains("beta"));
        assert!(!effective_collapsed("", &persisted, &temporary).contains("__pinned__"));
    }

    #[test]
    fn footer_status_prioritizes_toast_and_sync_then_stays_blank() {
        use FooterStatusSource::*;

        // toast 最高优先，即使同步忙碌/有消息。
        assert_eq!(footer_status_source(true, false, ""), Toast);
        assert_eq!(footer_status_source(true, true, "pushed"), Toast);
        // 同步忙碌或同步消息优先于空闲空白。
        assert_eq!(footer_status_source(false, true, ""), Sync);
        assert_eq!(footer_status_source(false, false, "pushed"), Sync);
        assert_eq!(footer_status_source(false, true, "pushed"), Sync);
        // 空闲时底栏保持空白，不再出现常驻复制提示。
        assert_eq!(footer_status_source(false, false, ""), Idle);
    }

    #[test]
    fn footer_idle_has_no_persistent_copy_hint_across_list_states() {
        let accounts = accounts_with(
            vec![token("id-0", "Provider-0", "测试账户-0000", 0, false)],
            3,
        );
        let persisted_all: HashSet<String> = ["provider-0".to_owned()].into_iter().collect();
        let temp = HashSet::new();
        for (query, grouped, persisted) in [
            ("", true, &persisted_all),
            ("无匹配账户", true, &persisted_all),
            ("", true, &persisted_all),
            ("0000", true, &persisted_all),
        ] {
            let items = projected(&accounts, query, grouped, false, persisted, &temp);
            let _ = first_account_index(&items);
            assert_eq!(
                footer_status_source(false, false, ""),
                FooterStatusSource::Idle
            );
        }
        let empty = accounts_with(Vec::new(), 0);
        let empty_items = projected(&empty, "", true, false, &HashSet::new(), &temp);
        assert!(empty_items.is_empty());
        assert_eq!(
            footer_status_source(false, false, ""),
            FooterStatusSource::Idle
        );
        let visible = projected(&accounts, "", true, false, &HashSet::new(), &temp);
        assert_eq!(first_account_index(&visible), Some(0));
        assert_eq!(
            footer_status_source(false, false, ""),
            FooterStatusSource::Idle
        );
    }

    #[test]
    fn blur_recheck_respects_pin_dock_and_interaction_protection() {
        let base = AutoHideInput::default();
        assert!(blur_should_hide(base));
        assert!(!auto_hide_protection_active(&base));
        // 自动聚焦空搜索框本身不构成持续保护。
        assert!(!auto_hide_protection_active(&AutoHideInput {
            search_text: false,
            composing: false,
            ..base
        }));

        // 图钉与停靠优先阻止普通失焦收起，但单独不构成交互保护（停靠移离仍可计时）。
        for guard in [
            AutoHideInput {
                pinned: true,
                ..base
            },
            AutoHideInput {
                docked: true,
                ..base
            },
        ] {
            assert!(!blur_should_hide(guard));
            assert!(!auto_hide_protection_active(&guard));
        }

        // 菜单、弹层、文件对话框、输入法、保存/提交与拖动均阻止失焦收起。
        for guard in [
            AutoHideInput {
                menu_open: true,
                ..base
            },
            AutoHideInput {
                dialog: true,
                ..base
            },
            AutoHideInput {
                submitting: true,
                ..base
            },
            AutoHideInput {
                saving: true,
                ..base
            },
            AutoHideInput {
                overlay: true,
                ..base
            },
            AutoHideInput {
                composing: true,
                ..base
            },
            AutoHideInput {
                dragging: true,
                ..base
            },
        ] {
            assert!(!blur_should_hide(guard), "blur must wait for {guard:?}");
            assert!(auto_hide_protection_active(&guard));
        }

        // 搜索正文编辑暂停停靠边缘收起，但普通模式仍允许切回目标应用后收起。
        let editing = AutoHideInput {
            search_text: true,
            ..base
        };
        assert!(blur_should_hide(editing));
        assert!(auto_hide_protection_active(&editing));
    }

    #[test]
    fn non_pinned_hide_clears_search_and_pinned_hide_keeps_it() {
        assert!(should_clear_search_on_hide(false));
        assert!(!should_clear_search_on_hide(true));
    }

    #[test]
    fn window_pin_event_can_be_emitted_by_panel() {
        fn assert_emitter<T: EventEmitter<ToggleWindowPin>>() {}
        assert_emitter::<Panel>();
        assert_eq!(ToggleWindowPin, ToggleWindowPin);
    }

    #[test]
    fn search_surface_keeps_placeholder_and_text_contrast() {
        for (dark, placeholder) in [(false, 0x646579ffu32), (true, 0xa8aabdffu32)] {
            let theme = theme::palette(dark, false);
            let surface = search_surface_color(theme, dark, false);
            assert_ne!(surface, theme.panel);
            assert_eq!(surface & 0xff, theme.panel & 0xff);
            assert!(theme::contrast_ratio(placeholder, surface) >= 4.5);
            assert!(theme::contrast_ratio(theme.text, surface) >= 4.5);
        }
        let glass = theme::palette(false, true);
        let surface = search_surface_color(glass, false, false);
        assert_eq!(surface & 0xff, glass.panel & 0xff);
        let hc = theme::palette(true, false);
        assert_eq!(search_surface_color(hc, true, true), hc.card);
    }

    #[test]
    fn search_focus_border_is_weak_when_empty_and_strong_when_typing() {
        for (theme, dark) in [
            (theme::palette(false, false), false),
            (theme::palette(true, false), true),
        ] {
            let unfocused = search_focus_border_color(theme, dark, false, false, false);
            let focused_empty = search_focus_border_color(theme, dark, false, true, false);
            let focused_typing = search_focus_border_color(theme, dark, false, true, true);
            assert_ne!(unfocused, focused_empty);
            assert_ne!(focused_empty, focused_typing);
            assert_ne!(focused_typing, unfocused);
            assert_eq!(focused_typing, if dark { 0xa4a2ffff } else { theme.accent });
            let surface = search_surface_color(theme, dark, false);
            assert!(theme::contrast_ratio(focused_typing, surface) >= 3.0);
            assert!(theme::contrast_ratio(focused_empty, surface) >= 3.);
            // 空搜索框聚焦使用弱焦点色，不与输入时的强强调色相同。
            assert!(
                theme::contrast_ratio(focused_empty, surface)
                    < theme::contrast_ratio(focused_typing, surface)
            );
        }
        let hc = theme::palette(false, false);
        assert_eq!(
            search_focus_border_color(hc, false, true, false, false),
            hc.text
        );
        assert_eq!(
            search_focus_border_color(hc, false, true, true, false),
            hc.text
        );
        assert_eq!(
            search_focus_border_color(hc, false, true, true, true),
            hc.text
        );
    }

    #[test]
    fn group_title_color_is_softened_but_readable() {
        for dark in [false, true] {
            let theme = theme::palette(dark, false);
            let color = group_title_color(theme, false);
            assert_ne!(color, theme.text);
            assert!(theme::contrast_ratio(color, theme.panel | 0xff) >= 4.5);
            assert!(
                theme::contrast_ratio(color, theme.panel | 0xff)
                    < theme::contrast_ratio(theme.text, theme.panel | 0xff)
            );
            assert_eq!(group_title_color(theme, true), theme.text);
        }
    }

    #[test]
    fn group_transition_progress_and_opacity_thresholds() {
        assert_eq!(GROUP_TRANSITION_MS, 120);
        assert_eq!(transition_progress(0), Some(0.0));
        let half = transition_progress(60).unwrap();
        assert!((half - 0.5).abs() < 1e-4);
        assert!(transition_progress(119).unwrap() < 1.0);
        assert_eq!(transition_progress(120), None);
        assert_eq!(transition_progress(500), None);
        assert!((transition_ease_out(0.) - 0.).abs() < 1e-4);
        assert!((transition_ease_out(1.) - 1.).abs() < 1e-4);
        assert!((transition_ease_out(f32::NAN) - 1.).abs() < 1e-4);
        assert!((row_transition_opacity(0.) - 0.65).abs() < 1e-4);
        assert!((row_transition_opacity(1.) - 1.0).abs() < 1e-4);
        assert!((header_transition_opacity(0.) - 0.62).abs() < 1e-4);
        assert!((header_transition_opacity(1.) - 1.0).abs() < 1e-4);
        assert!(row_transition_opacity(0.5) > row_transition_opacity(0.0));
        assert!(row_transition_opacity(0.5) < row_transition_opacity(1.0));
        assert!(header_transition_opacity(0.5) > header_transition_opacity(0.0));
        assert!(header_transition_opacity(0.5) < header_transition_opacity(1.0));

        // 关闭动效时直接切换，不建立过渡状态。
        let now = Instant::now();
        assert!(transition_start(false, GroupTransitionKind::ExpandAll, now).is_none());
        assert!(transition_start(true, GroupTransitionKind::ExpandAll, now).is_some());
    }

    #[test]
    fn group_transition_fades_only_matching_rows_or_collapsed_headers() {
        let items = vec![
            collapsed_header("__pinned__", "置顶", 1),
            Item::Account(0),
            collapsed_header("github", "GitHub", 2),
            Item::Account(1),
            Item::Account(2),
            collapsed_header("google", "Google", 1),
            Item::Account(3),
        ];
        let pinned = [true, false, false, false];
        let placements = layout::row_placements(&items, |index| pinned[index]);
        let row = |index: usize| placements[index].unwrap();
        let items_ref = &items;

        let expanded = TransitionFrame {
            kind: GroupTransitionKind::ExpandGroup("github".to_owned()),
            progress: 0.,
        };
        let github_opacity = transition_opacity_for_row(Some(&expanded), &row(3), items_ref);
        assert!((github_opacity - row_transition_opacity(0.)).abs() < 1e-4);
        assert!(
            (transition_opacity_for_row(Some(&expanded), &row(4), items_ref) - github_opacity)
                .abs()
                < 1e-4
        );
        assert_eq!(
            transition_opacity_for_row(Some(&expanded), &row(1), items_ref),
            1.0
        );
        assert_eq!(
            transition_opacity_for_row(Some(&expanded), &row(6), items_ref),
            1.0
        );
        // 组标题在展开时不改变透明度。
        assert_eq!(
            transition_opacity_for_header(Some(&expanded), "github"),
            1.0
        );

        let pinned_expand = TransitionFrame {
            kind: GroupTransitionKind::ExpandGroup(layout::PINNED_KEY.to_owned()),
            progress: 0.,
        };
        assert!(
            (transition_opacity_for_row(Some(&pinned_expand), &row(1), items_ref)
                - row_transition_opacity(0.))
            .abs()
                < 1e-4
        );
        assert_eq!(
            transition_opacity_for_row(Some(&pinned_expand), &row(3), items_ref),
            1.0
        );

        let all_expand = TransitionFrame {
            kind: GroupTransitionKind::ExpandAll,
            progress: 0.,
        };
        for index in [1, 3, 4, 6] {
            assert!(
                (transition_opacity_for_row(Some(&all_expand), &row(index), items_ref)
                    - row_transition_opacity(0.))
                .abs()
                    < 1e-4
            );
        }

        let collapsed = TransitionFrame {
            kind: GroupTransitionKind::CollapseGroup("github".to_owned()),
            progress: 0.,
        };
        // 收起时可见行立即落位，仅原组标题做轻微透明度回落。
        for index in [1, 3, 4, 6] {
            assert_eq!(
                transition_opacity_for_row(Some(&collapsed), &row(index), items_ref),
                1.0
            );
        }
        assert!(
            (transition_opacity_for_header(Some(&collapsed), "github")
                - header_transition_opacity(0.))
            .abs()
                < 1e-4
        );
        assert_eq!(
            transition_opacity_for_header(Some(&collapsed), "google"),
            1.0
        );
        assert_eq!(
            transition_opacity_for_header(Some(&collapsed), layout::PINNED_KEY),
            1.0
        );

        let collapse_all = TransitionFrame {
            kind: GroupTransitionKind::CollapseAll,
            progress: 0.,
        };
        for key in ["__pinned__", "github", "google"] {
            assert!(
                (transition_opacity_for_header(Some(&collapse_all), key)
                    - header_transition_opacity(0.))
                .abs()
                    < 1e-4
            );
        }
        assert_eq!(
            transition_opacity_for_row(Some(&collapse_all), &row(3), items_ref),
            1.0
        );
        // 无过渡或进度到终点时全部恢复不透明。
        assert_eq!(transition_opacity_for_row(None, &row(3), items_ref), 1.0);
        assert_eq!(transition_opacity_for_header(None, "github"), 1.0);
        let finished = TransitionFrame {
            kind: GroupTransitionKind::ExpandGroup("github".to_owned()),
            progress: 1.,
        };
        assert_eq!(
            transition_opacity_for_row(Some(&finished), &row(3), items_ref),
            1.0
        );
    }

    #[test]
    fn enter_guard_blocks_overlay_and_ime_composition() {
        assert!(enter_to_copy(false, false));
        assert!(!enter_to_copy(true, false));
        assert!(!enter_to_copy(false, true));
        assert!(!enter_to_copy(true, true));
    }

    #[test]
    fn fixture_dark_override_does_not_fall_back_to_light_appearance() {
        use gpui::WindowAppearance;
        use keyden_core::settings::ThemeMode;

        // 隔离夹具 --dark：即使系统外观为浅色也必须保持深色。
        assert!(resolve_dark(
            ThemeMode::System,
            WindowAppearance::Light,
            true
        ));
        assert!(resolve_dark(
            ThemeMode::System,
            WindowAppearance::Dark,
            true
        ));
        // 正式版 dark_override=false：严格跟随设置与系统外观。
        assert!(!resolve_dark(
            ThemeMode::System,
            WindowAppearance::Light,
            false
        ));
        assert!(resolve_dark(
            ThemeMode::System,
            WindowAppearance::Dark,
            false
        ));
        assert!(resolve_dark(
            ThemeMode::System,
            WindowAppearance::VibrantDark,
            false
        ));
        assert!(!resolve_dark(
            ThemeMode::System,
            WindowAppearance::VibrantLight,
            false
        ));
        assert!(resolve_dark(
            ThemeMode::Dark,
            WindowAppearance::Light,
            false
        ));
        assert!(!resolve_dark(
            ThemeMode::Light,
            WindowAppearance::Dark,
            false
        ));
    }

    fn collapsed_header(key: &str, title: &str, count: usize) -> Item {
        Item::Header {
            key: key.to_owned(),
            title: title.to_owned(),
            count,
        }
    }
}
