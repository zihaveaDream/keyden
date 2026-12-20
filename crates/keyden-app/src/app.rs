#![cfg(windows)]
//! keyden GPUI 候选程序生命周期入口：单实例、托盘、热键、按需窗口与退出清理。

mod window;

/// 运行程序。
///
/// 普通与 `migration-fixture` 隔离构建共用同一原生事件循环入口；
/// 命令行夹具开关仅在隔离特性下可用。
pub fn run() {
    desktop::run();
}

mod desktop {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::window as window_support;
    use crate::platform::windows::accelerator;
    use crate::platform::windows::hotkey::Hotkey;
    use crate::platform::windows::instance::Instance;
    use crate::platform::windows::material::{self, Material};
    use crate::platform::windows::message::{error_style, show_message_box, warning_style};
    use crate::platform::windows::panel::{
        self as native_panel, PanelInput, PanelOutput, PanelWindow, ShowActivation, Visibility,
    };
    use crate::platform::windows::placement::{self as placement_algo, Point, Rect};
    use crate::platform::windows::system;
    use crate::platform::windows::tray::{Action, Tray};
    use crate::services::accounts::Accounts;
    use crate::services::preferences::Preferences;
    use crate::services::vault::Writer;
    use crate::ui::controls::{input, paste};
    use crate::ui::panel::{
        minimum_logical_size, preferred_logical_size, resolve_dark, Panel, WindowNotice,
    };
    use async_channel::{Receiver, Sender, TryRecvError};
    use gpui::prelude::*;
    use gpui::{
        px, size, App, AsyncApp, Bounds, WindowBackgroundAppearance, WindowBounds, WindowHandle,
        WindowKind, WindowOptions,
    };
    use keyden_core::store::VaultStore;

    /// 默认热键组合。
    const DEFAULT_HOTKEY: &str = "Ctrl+Shift+K";
    /// 托盘、热键与初始显示使用同一逻辑面板尺寸。
    const PANEL_LOGICAL_SIZE: (u32, u32) = (340, 560);
    /// 初始窗口逻辑尺寸（基线常量，运行时统一由逻辑尺寸计算函数派生）。
    #[allow(dead_code)]
    const PANEL_INITIAL_SIZE: (f32, f32) =
        (PANEL_LOGICAL_SIZE.0 as f32, PANEL_LOGICAL_SIZE.1 as f32);
    /// 最小窗口逻辑尺寸。
    #[allow(dead_code)]
    const PANEL_MIN_SIZE: (f32, f32) = (340., 400.);
    /// 动作通道容量。
    const ACTION_QUEUE_CAPACITY: usize = 64;
    /// 面板原生事件通道容量与单次有界消费上限。
    const PANEL_EVENT_QUEUE_CAPACITY: usize = 64;
    const PANEL_EVENT_DRAIN_LIMIT: usize = 64;

    // 固定中文提示，不携带路径、账户或原始输入。
    const STARTUP_ERROR: &str = "keyden 候选程序启动失败，请检查隔离环境后重新运行。";
    const VAULT_OPEN_ERROR: &str = "保管库打开失败，请检查文件权限和凭据。原数据已保留。";
    const WINDOW_ERROR: &str = "面板窗口操作失败，候选程序已退出。";
    const EVENT_LOOP_ERROR: &str = "候选程序事件循环异常，已退出。";
    const HOTKEY_WARNING: &str = "全局热键注册冲突，已保留托盘入口。";
    const TRAY_ERROR: &str = "托盘图标恢复失败，请重新启动候选程序。";
    const WRITER_SHUTDOWN_ERROR: &str =
        "退出时未能确认保管库或设置已保存，请检查磁盘空间和目录权限。";
    const CLOSE_POST_ERROR: &str = "窗口关闭请求投递失败";

    /// 解析后的启动参数。
    struct Args {
        hidden: bool,
        opaque: bool,
        dark: bool,
        hotkey: Option<String>,
    }

    impl Args {
        /// 解析命令行；只接受已声明的开关，非法输入返回错误。
        fn parse() -> Result<Self, ()> {
            Self::parse_from(std::env::args_os().skip(1))
        }

        /// 从给定参数序列解析；普通模式只接受 `--hidden`，夹具开关仅在隔离特性下可用。
        fn parse_from<I>(args: I) -> Result<Self, ()>
        where
            I: IntoIterator<Item = std::ffi::OsString>,
        {
            let mut parsed = Self {
                hidden: false,
                opaque: false,
                dark: false,
                hotkey: None,
            };
            for raw in args {
                let text = raw.to_str().ok_or(())?;
                match text {
                    "--hidden" => parsed.hidden = true,
                    #[cfg(feature = "migration-fixture")]
                    "--opaque" => parsed.opaque = true,
                    #[cfg(feature = "migration-fixture")]
                    "--dark" => parsed.dark = true,
                    #[cfg(feature = "migration-fixture")]
                    _ => match text.strip_prefix("--hotkey=") {
                        Some(value) => {
                            if parsed.hotkey.is_some() {
                                return Err(());
                            }
                            parsed.hotkey = Some(value.to_owned());
                        }
                        None => return Err(()),
                    },
                    #[cfg(not(feature = "migration-fixture"))]
                    _ => return Err(()),
                }
            }
            Ok(parsed)
        }
    }

    /// 已创建窗口的 GPUI 根句柄与原生面板适配。
    struct PanelState {
        handle: WindowHandle<Panel>,
        panel_window: PanelWindow,
    }

    /// 主任务持有的系统资源与面板状态。
    struct Runtime {
        preferences: Option<Preferences>,
        instance: Option<Instance>,
        tray: Option<Tray>,
        hotkey: Option<Hotkey>,
        window: Option<PanelState>,
        panel_events: Option<Receiver<PanelOutput>>,
        show_generation: Option<u64>,
        last_show_activation: ShowActivation,
        pending_notice: Option<WindowNotice>,
        pending_focus_lost: bool,
        material: Material,
        dark: bool,
        action_tx: Sender<Action>,
        action_rx: Receiver<Action>,
    }

    impl Runtime {
        /// 按退出约定顺序释放系统资源：热键、托盘、单实例。
        fn release_system(&mut self) {
            if let Some(hotkey) = self.hotkey.take() {
                drop(hotkey);
            }
            if let Some(tray) = self.tray.take() {
                drop(tray);
            }
            if let Some(instance) = self.instance.take() {
                drop(instance);
            }
        }

        /// 首次显示时在后台打开保管库并启动单写服务，再创建并挂接面板窗口。
        async fn create_window(&mut self, cx: &mut AsyncApp) -> Result<(), &'static str> {
            let load_task = cx.background_executor().spawn(async {
                // 路径或密钥解析异常统一转为固定错误，避免输出路径与原始数据。
                let loaded = std::panic::catch_unwind(|| -> Result<(Accounts, Writer), String> {
                    let store = VaultStore::new();
                    // 隔离构建必须已有合成库；普通构建允许全新空库。
                    #[cfg(feature = "migration-fixture")]
                    if !store.path().is_file() {
                        return Err(VAULT_OPEN_ERROR.to_owned());
                    }
                    let (vault, key) = store
                        .open_protected()
                        .map_err(|_| VAULT_OPEN_ERROR.to_owned())?;
                    let (writer, snapshot) = Writer::start(store, key, vault)
                        .map_err(|_| VAULT_OPEN_ERROR.to_owned())?;
                    let accounts = Accounts::from_snapshot(snapshot.vault, snapshot.revision);
                    Ok((accounts, writer))
                });
                loaded.unwrap_or_else(|_| Err(VAULT_OPEN_ERROR.to_owned()))
            });
            let (accounts, writer) = match load_task.await {
                Ok(loaded) => loaded,
                Err(_) => return Err(VAULT_OPEN_ERROR),
            };

            let material = self.material;
            let dark = self.dark;
            let preferences = self.preferences.take().ok_or(STARTUP_ERROR)?;
            let cfg = preferences.settings();
            let (logical_width, logical_height) = preferred_logical_size(cfg);
            let (min_width, min_height) = minimum_logical_size(cfg);
            let initial = (logical_width as f32, logical_height as f32);
            let action_tx = self.action_tx.clone();
            let (panel_event_tx, panel_event_rx) =
                async_channel::bounded::<PanelOutput>(PANEL_EVENT_QUEUE_CAPACITY);
            let open_task = cx.update(move |cx| {
                let bounds = Bounds::centered(None, size(px(initial.0), px(initial.1)), cx);
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: None,
                    focus: false,
                    show: false,
                    kind: WindowKind::Normal,
                    is_resizable: true,
                    window_min_size: Some(size(px(min_width as f32), px(min_height as f32))),
                    window_background: if material.glass {
                        WindowBackgroundAppearance::Blurred
                    } else {
                        WindowBackgroundAppearance::Opaque
                    },
                    ..Default::default()
                };
                let close_tx = action_tx.clone();
                let panel_tx = action_tx;
                cx.open_window(options, move |window, cx| {
                    window.on_window_should_close(&*cx, move |_window, _cx| {
                        if close_tx.try_send(Action::Hide).is_err() {
                            eprintln!("keyden: {CLOSE_POST_ERROR}");
                        }
                        false
                    });
                    let dark_override = dark;
                    let dark = resolve_dark(
                        preferences.settings().theme,
                        window.appearance(),
                        dark_override,
                    );
                    cx.new(|cx| {
                        Panel::new(
                            accounts,
                            writer,
                            panel_tx,
                            material,
                            dark,
                            dark_override,
                            preferences,
                            window,
                            cx,
                        )
                    })
                })
            });
            let handle = match open_task.await {
                Ok(handle) => handle,
                Err(_) => return Err(WINDOW_ERROR),
            };

            let attached = handle.update(&mut *cx, move |_panel, window, _cx| {
                PanelWindow::attach_with_events(&*window, panel_event_tx)
            });
            let panel_window = match attached {
                Ok(Ok(panel_window)) => panel_window,
                Ok(Err(_)) => return Err(WINDOW_ERROR),
                Err(_) => return Err(WINDOW_ERROR),
            };

            let (font, protection, position_error) =
                match handle.update(&mut *cx, |panel, window, cx| {
                    (
                        panel.font_size(),
                        panel.current_interaction_protection(window, cx),
                        panel.has_window_position_error(),
                    )
                }) {
                    Ok(values) => values,
                    Err(_) => return Err(WINDOW_ERROR),
                };
            let mut setup_failed = false;
            if let Some(theme) = self.material.high_contrast {
                let style = native_panel::IndicatorStyle {
                    contrast: Some((theme.panel >> 8, theme.text >> 8)),
                    alpha: 255,
                    ..Default::default()
                };
                if panel_window.set_indicator_style(style).is_err() {
                    setup_failed = true;
                }
            }
            if panel_window.set_min_font(font).is_err() {
                setup_failed = true;
            }
            if panel_window
                .set_reduced_motion(!self.material.animate)
                .is_err()
            {
                setup_failed = true;
            }
            if panel_window.set_interaction_protection(protection).is_err() {
                setup_failed = true;
            }

            self.window = Some(PanelState {
                handle,
                panel_window,
            });
            self.panel_events = Some(panel_event_rx);
            self.show_generation = None;
            self.last_show_activation = ShowActivation::Activate;
            if position_error {
                self.pending_notice = Some(WindowNotice::PositionLoadFailed);
            } else if setup_failed {
                self.pending_notice = Some(WindowNotice::WindowOperationFailed);
            }
            Ok(())
        }

        /// 退出前撤销原生计时、指示线与子类化；可重复调用。
        fn shutdown_window(&mut self) {
            if let Some(state) = self.window.take() {
                let _ = state.panel_window.input(PanelInput::Shutdown);
                drop(state);
            }
            self.panel_events = None;
        }

        /// 展示固定本地化可恢复提示。
        fn notify_notice(&mut self, notice: WindowNotice, cx: &mut AsyncApp) {
            if let Some(state) = self.window.as_ref() {
                let _ = state.handle.update(&mut *cx, |panel, _window, cx| {
                    panel.show_window_notice(notice, cx)
                });
            }
        }

        /// 首次成功展示后补发创建阶段暂存的可恢复提示。
        fn flush_pending_notice(&mut self, cx: &mut AsyncApp) {
            if let Some(notice) = self.pending_notice.take() {
                self.notify_notice(notice, cx);
            }
        }

        /// 回填经原生层核验的用户图钉和停靠状态，悬停展示不点亮图钉。
        fn sync_panel_window_state(&mut self, cx: &mut AsyncApp) {
            let Some(state) = self.window.as_ref() else {
                return;
            };
            let snapshot = state.panel_window.snapshot();
            let pinned = snapshot.pinned;
            let docked = snapshot.dock.is_some();
            if state
                .handle
                .update(&mut *cx, |panel, _window, cx| {
                    panel.set_window_pinned(pinned, cx);
                    panel.set_docked(docked, cx);
                })
                .is_err()
            {
                eprintln!("keyden: panel window state unavailable");
            }
        }

        /// 只在原生窗口实际显隐/目标状态变化时同步面板内容、验证码缓存与焦点；
        /// 平台已执行的 Show/Hide 不在此重复执行，迟到事件以当前原生快照为准。
        fn sync_panel_presentation(
            &mut self,
            cx: &mut AsyncApp,
            activation: Option<ShowActivation>,
        ) {
            let Some(state) = self.window.as_ref() else {
                return;
            };
            let snapshot = state.panel_window.snapshot();
            let presented = state.panel_window.presented();
            let settled = snapshot.settled_visibility;
            let pinned = snapshot.pinned;
            let docked = snapshot.dock.is_some();
            let activation = activation.unwrap_or(self.last_show_activation);
            let focus = window_support::show_requests_focus(activation);
            if state
                .handle
                .update(&mut *cx, |panel, window, cx| {
                    panel.set_window_pinned(pinned, cx);
                    panel.set_docked(docked, cx);
                    let current = panel.is_content_visible();
                    match window_support::presentation_step(presented, settled, current) {
                        window_support::PresentationStep::Show => {
                            panel.set_visible_with_focus(true, focus, window, cx)
                        }
                        window_support::PresentationStep::Hide => {
                            panel.set_visible_with_focus(false, false, window, cx)
                        }
                        window_support::PresentationStep::Keep => {}
                    }
                })
                .is_err()
            {
                eprintln!("keyden: panel presentation unavailable");
            }
        }

        /// 激活已存在的展开面板；不使用 GPUI activate_window，避免其应用创建时的
        /// 旧初始 placement 触发非客户区尺寸变化，只由平台层在原外框上请求前台。
        fn activate_existing_panel(
            &mut self,
            outer: Option<Rect>,
            activation: ShowActivation,
            cx: &mut AsyncApp,
        ) {
            let (Some(outer), Some(state)) = (outer, self.window.as_ref()) else {
                return;
            };
            if let Err(error) = state.panel_window.show_at_outer(outer, activation) {
                eprintln!("keyden: activate existing panel failed: {error}");
                self.notify_notice(WindowNotice::WindowOperationFailed, cx);
            }
        }

        /// 首次显示前按私有记录或托盘/触发点/主屏定位，配置停靠目标并显示。
        fn apply_initial_placement_and_show(
            &self,
            cx: &AsyncApp,
            icon: Option<Rect>,
            trigger: Option<Point>,
            logical: (u32, u32),
            activation: ShowActivation,
        ) -> Result<(), String> {
            let state = self
                .window
                .as_ref()
                .ok_or_else(|| "面板窗口未创建".to_owned())?;
            let record = state
                .handle
                .read_with(cx, |panel, _| panel.window_position_record())
                .map_err(|_| "面板窗口不可用".to_owned())?;
            let panel_window = &state.panel_window;
            let monitors = match native_panel::enumerate_monitors() {
                Ok(list) if !list.is_empty() => list,
                _ => match native_panel::capture_primary_monitor() {
                    Ok(monitor) => vec![monitor],
                    Err(error) => return Err(error),
                },
            };
            if let Some(record) = record {
                let (monitor_index, _) =
                    window_support::saved_monitor_index(&monitors, &record, icon, trigger)
                        .ok_or_else(|| "位置记录无法恢复".to_owned())?;
                let monitor = monitors
                    .get(monitor_index)
                    .cloned()
                    .ok_or_else(|| "目标显示器不存在".to_owned())?;
                let outer_size = measure_outer_size(panel_window, &monitor, logical)?;
                let saved =
                    window_support::saved_target(&monitors, &record, icon, trigger, outer_size)
                        .ok_or_else(|| "位置恢复失败".to_owned())?;
                if let Some(edge) = saved.dock {
                    let target = window_support::dock_target(edge, saved.outer, &saved.monitor);
                    panel_window.set_dock_target(Some(target))?;
                } else {
                    panel_window.set_dock_target(None)?;
                }
                let _ = panel_window.show_at_outer(saved.outer, activation)?;
            } else {
                let valid_icon =
                    icon.filter(|rect| rect.right > rect.left && rect.bottom > rect.top);
                let target =
                    window_support::default_target(&monitors, valid_icon, trigger, logical)
                        .ok_or_else(|| "默认定位失败".to_owned())?;
                if valid_icon.is_some() || target.monitor.primary {
                    panel_window.set_dock_target(None)?;
                    let _ = panel_window.show_activated(valid_icon, logical)?.foreground;
                } else {
                    // 图标缺失且触发点在非主屏时保留目标屏选择；用目标屏真实外框尺寸
                    // 与客户区算法结果校正外框，再夹紧到工作区，避免跳到主屏。
                    let outer_size = measure_outer_size(panel_window, &target.monitor, logical)?;
                    let scaled_w = placement_algo::scale_length(logical.0, target.monitor.dpi)
                        .unwrap_or(logical.0)
                        .max(1);
                    let scaled_h = placement_algo::scale_length(logical.1, target.monitor.dpi)
                        .unwrap_or(logical.1)
                        .max(1);
                    let delta_w = i32::try_from(outer_size.0.saturating_sub(scaled_w)).unwrap_or(0);
                    let delta_h = i32::try_from(outer_size.1.saturating_sub(scaled_h)).unwrap_or(0);
                    let left_border = delta_w / 2;
                    let right_border = delta_w - left_border;
                    let top_border = delta_h / 2;
                    let bottom_border = delta_h - top_border;
                    let outer = Rect {
                        left: target.rect.left.saturating_sub(left_border),
                        top: target.rect.top.saturating_sub(top_border),
                        right: target.rect.right.saturating_add(right_border),
                        bottom: target.rect.bottom.saturating_add(bottom_border),
                    };
                    let outer =
                        window_support::clamp_for_monitor(&target.monitor, outer).unwrap_or(outer);
                    panel_window.set_dock_target(None)?;
                    let _ = panel_window.show_at_outer(outer, activation)?;
                }
            }
            Ok(())
        }

        /// 显式显示面板：已展开时只激活现有实例；完全隐藏/仅指示线时按当前偏好
        /// （有位置记录按记录恢复，无记录每次按当前托盘/触发点重新定位）展开。
        async fn show_panel_explicit(
            &mut self,
            cx: &mut AsyncApp,
            activation: ShowActivation,
        ) -> Result<(), &'static str> {
            if self.window.is_none() {
                self.create_window(cx).await?;
            }
            let (snapshot, presented, logical, font, active) = {
                let state = self.window.as_ref().ok_or(WINDOW_ERROR)?;
                let snapshot = state.panel_window.snapshot();
                let presented = state.panel_window.presented();
                let (logical, font, active) = state
                    .handle
                    .update(&mut *cx, |panel, window, _cx| {
                        (
                            panel.preferred_size(),
                            panel.font_size(),
                            window.is_window_active(),
                        )
                    })
                    .map_err(|_| WINDOW_ERROR)?;
                (snapshot, presented, logical, font, active)
            };
            if presented && snapshot.settled_visibility == Visibility::Expanded {
                if !active {
                    let outer = snapshot
                        .dock
                        .as_ref()
                        .map(|dock| dock.outer)
                        .or(snapshot.current_outer);
                    self.activate_existing_panel(outer, activation, cx);
                    self.last_show_activation = activation;
                }
                self.sync_panel_window_state(cx);
                self.sync_panel_presentation(cx, Some(activation));
                return Ok(());
            }
            let icon = self.tray.as_mut().and_then(|tray| tray.icon_rect());
            let trigger = native_panel::cursor_position()
                .ok()
                .map(|(x, y)| Point { x, y });
            let font_failed = self
                .window
                .as_ref()
                .is_some_and(|state| state.panel_window.set_min_font(font).is_err());
            let result: Result<(), String> = if presented {
                // 收起动画进行中反向唤出：沿用当前目标外框，不重新测量可见窗口。
                let outer = snapshot
                    .dock
                    .as_ref()
                    .map(|dock| dock.outer)
                    .or(snapshot.current_outer);
                match (outer, self.window.as_ref()) {
                    (Some(outer), Some(state)) => state
                        .panel_window
                        .show_at_outer(outer, activation)
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                    _ => self
                        .apply_initial_placement_and_show(cx, icon, trigger, logical, activation),
                }
            } else {
                // 完全隐藏或只剩指示线：每次唤出按当前托盘位置/已保存记录重新定位。
                self.apply_initial_placement_and_show(cx, icon, trigger, logical, activation)
            };
            if let Err(error) = result {
                eprintln!("keyden: show panel failed: {error}");
                self.notify_notice(WindowNotice::WindowOperationFailed, cx);
                return Ok(());
            }
            if font_failed {
                self.notify_notice(WindowNotice::WindowOperationFailed, cx);
            }
            self.last_show_activation = activation;
            self.sync_panel_window_state(cx);
            self.sync_panel_presentation(cx, Some(activation));
            self.flush_pending_notice(cx);
            Ok(())
        }

        /// 主动收起：停靠时保留边缘指示线并交由状态机动画/指示线处理，不重复隐藏。
        fn collapse_panel_explicit(&mut self, cx: &mut AsyncApp) {
            let Some(state) = self.window.as_ref() else {
                return;
            };
            if let Err(error) = state.panel_window.collapse() {
                eprintln!("keyden: collapse panel failed: {error}");
                self.notify_notice(WindowNotice::WindowOperationFailed, cx);
            }
            self.sync_panel_window_state(cx);
            self.sync_panel_presentation(cx, None);
        }

        /// 切换面板显隐：按状态机当前目标（而非仅窗口瞬间可见性）决定收起或展开。
        async fn toggle_panel(&mut self, cx: &mut AsyncApp) -> Result<(), &'static str> {
            if self.window.is_none() {
                return self.show_panel_explicit(cx, ShowActivation::Activate).await;
            }
            let settled = self
                .window
                .as_ref()
                .map(|state| state.panel_window.snapshot().settled_visibility);
            if settled == Some(Visibility::Expanded) {
                self.collapse_panel_explicit(cx);
                Ok(())
            } else {
                self.show_panel_explicit(cx, ShowActivation::Activate).await
            }
        }

        /// 将原生菜单开闭状态转交面板并立即重算失焦保护。
        fn set_menu(&mut self, open: bool, cx: &mut AsyncApp) {
            let Some(state) = self.window.as_ref() else {
                return;
            };
            if state
                .handle
                .update(&mut *cx, |panel, window, cx| {
                    panel.apply_menu_state(open, window, cx);
                })
                .is_err()
            {
                eprintln!("keyden: panel menu state unavailable");
            }
        }

        /// 将添加或设置动作转交面板路由。
        fn route(&mut self, action: Action, cx: &mut AsyncApp) {
            let Some(state) = self.window.as_ref() else {
                return;
            };
            if state
                .handle
                .update(&mut *cx, |panel, _window, cx| {
                    panel.route(action, cx);
                })
                .is_err()
            {
                eprintln!("keyden: panel route unavailable");
            }
        }

        /// 图钉切换：原生宿主区分悬停临时层与用户置顶，按核验结果更新界面。
        fn handle_toggle_pin(&mut self, cx: &mut AsyncApp) {
            let result = match self.window.as_ref() {
                Some(state) => state.panel_window.toggle_pinned(),
                None => return,
            };
            match result {
                Ok(report) => {
                    if !report.verified {
                        self.notify_notice(WindowNotice::PinFailed, cx);
                    }
                }
                Err(error) => {
                    eprintln!("keyden: toggle panel pin failed: {error}");
                    self.notify_notice(WindowNotice::PinFailed, cx);
                }
            }
            self.sync_panel_window_state(cx);
        }

        /// 界面变化驱动的交互保护同步到原生状态机。
        fn handle_panel_protection(
            &mut self,
            protection: crate::platform::windows::panel::InteractionProtection,
            cx: &mut AsyncApp,
        ) {
            let result = match self.window.as_ref() {
                Some(state) => state.panel_window.set_interaction_protection(protection),
                None => return,
            };
            if let Err(error) = result {
                eprintln!("keyden: panel protection failed: {error}");
                self.notify_notice(WindowNotice::WindowOperationFailed, cx);
            }
            self.sync_panel_window_state(cx);
        }

        /// 是否位于托盘图标区域：点击托盘引起的失焦需与 Toggle 合并为一次切换。
        fn cursor_over_tray(&mut self) -> bool {
            let icon = self.tray.as_mut().and_then(|tray| tray.icon_rect());
            let cursor = native_panel::cursor_position().ok();
            match (icon, cursor) {
                (Some(icon), Some((x, y))) => window_support::rect_contains(icon, Point { x, y }),
                _ => false,
            }
        }

        /// 直接转发焦点输入到原生状态机。
        fn forward_panel_focus(&mut self, active: bool, cx: &mut AsyncApp) {
            let input = if active {
                PanelInput::PanelFocusGained
            } else {
                PanelInput::FocusLost
            };
            let result = match self.window.as_ref() {
                Some(state) => state.panel_window.input(input),
                None => return,
            };
            if let Err(error) = result {
                eprintln!("keyden: panel focus input failed: {error}");
                self.notify_notice(WindowNotice::WindowOperationFailed, cx);
            }
        }

        /// 窗口激活变化转交状态机记录失焦/恢复焦点；托盘点击导致的失焦暂存，
        /// 等待随后的 Toggle/显式动作处理，避免一次点击切换两次。
        fn handle_panel_focus(&mut self, active: bool, cx: &mut AsyncApp) {
            if !active && self.cursor_over_tray() {
                self.pending_focus_lost = true;
                return;
            }
            if active {
                self.pending_focus_lost = false;
            }
            self.forward_panel_focus(active, cx);
        }

        /// 后续输入到来时补发暂存的失焦，保证状态机最终记录焦点事实。
        fn flush_deferred_focus_lost(&mut self, cx: &mut AsyncApp) {
            if self.pending_focus_lost {
                self.pending_focus_lost = false;
                self.forward_panel_focus(false, cx);
            }
        }

        /// 普通失焦复查后的自动收起；若指针仍位于托盘图标则等待 Toggle 合并。
        fn handle_auto_hide(&mut self, generation: u64, cx: &mut AsyncApp) {
            let Some(state) = self.window.as_ref() else {
                return;
            };
            let snapshot = state.panel_window.snapshot();
            if snapshot.pinned || snapshot.pin_requested || snapshot.dock.is_some() {
                return;
            }
            let accepted = state.handle.update(&mut *cx, |panel, window, cx| {
                panel.accepts_auto_hide(generation, window, cx)
            });
            // 延迟失焦不能当作主动隐藏；由状态机再次检查原生拖动等保护条件。
            if matches!(accepted, Ok(true)) && !self.cursor_over_tray() {
                self.forward_panel_focus(false, cx);
            }
        }

        /// 仅用户实际移动结束才按指针目标屏判定停靠、移动窗口并写入私有位置记录。
        fn handle_user_move_finished(
            &mut self,
            outer: Rect,
            monitor: Option<native_panel::MonitorInfo>,
            cx: &mut AsyncApp,
        ) {
            let Some(handle) = self.window.as_ref().map(|state| state.handle) else {
                return;
            };
            let current_dock = self.window.as_ref().and_then(|state| {
                state
                    .panel_window
                    .snapshot()
                    .dock
                    .map(|dock| window_support::dock_edge_to_preferences(dock.edge))
            });
            let pointer = native_panel::cursor_position().ok();
            let monitors = match native_panel::enumerate_monitors() {
                Ok(list) if !list.is_empty() => list,
                _ => match monitor.clone() {
                    Some(monitor) => vec![monitor],
                    None => {
                        self.notify_notice(WindowNotice::WindowOperationFailed, cx);
                        return;
                    }
                },
            };
            let fallback_id = monitor.as_ref().map(|item| item.id.as_str());
            let resolution = match window_support::resolve_release(
                &monitors,
                pointer,
                outer,
                current_dock,
                fallback_id,
            ) {
                Some(resolution) => resolution,
                None => {
                    self.notify_notice(WindowNotice::WindowOperationFailed, cx);
                    return;
                }
            };
            let apply_result: Result<Rect, String> = (|| {
                let state = self
                    .window
                    .as_ref()
                    .ok_or_else(|| "面板窗口不存在".to_owned())?;
                let panel_window = &state.panel_window;
                if let Some(edge) = resolution.dock {
                    let target =
                        window_support::dock_target(edge, resolution.outer, &resolution.monitor);
                    panel_window.set_dock_target(Some(target))?;
                } else {
                    panel_window.set_dock_target(None)?;
                }
                let current = panel_window.window_outer().unwrap_or(outer);
                if current != resolution.outer {
                    let report = panel_window.set_outer_frame(resolution.outer)?;
                    Ok(report.outer)
                } else {
                    Ok(current)
                }
            })();
            let final_outer = match apply_result {
                Ok(outer) => outer,
                Err(error) => {
                    eprintln!("keyden: apply drop position failed: {error}");
                    self.notify_notice(WindowNotice::WindowOperationFailed, cx);
                    self.sync_panel_window_state(cx);
                    return;
                }
            };
            self.sync_panel_window_state(cx);
            let record =
                window_support::capture_record(&resolution.monitor, final_outer, resolution.dock);
            match record {
                Some(record) => {
                    let _ = handle.update(&mut *cx, |panel, _window, cx| {
                        panel.apply_window_position(record, cx);
                    });
                }
                None => self.notify_notice(WindowNotice::PositionSaveFailed, cx),
            }
            self.sync_panel_presentation(cx, None);
        }

        /// 用户手动缩放结束：保持在屏可用区，以真实客户区物理尺寸与目标 DPI 保存
        /// 合法整数逻辑尺寸；绝不写成手动位置记录，也不由程序校正/显隐/漂移触发写入。
        fn handle_user_resize_finished(
            &mut self,
            outer: Rect,
            monitor: Option<native_panel::MonitorInfo>,
            cx: &mut AsyncApp,
        ) {
            let Some(handle) = self.window.as_ref().map(|state| state.handle) else {
                return;
            };
            let actual = self
                .window
                .as_ref()
                .and_then(|state| state.panel_window.window_outer().ok())
                .unwrap_or(outer);
            let mut target_monitor =
                monitor.or_else(|| native_panel::capture_monitor_for_rect(actual).ok());
            let mut final_outer = actual;
            if let (Some(state), Some(monitor)) = (self.window.as_ref(), target_monitor.as_ref()) {
                if let Some(clamped) = window_support::clamp_for_monitor(monitor, actual) {
                    if clamped != actual {
                        match state.panel_window.set_outer_frame(clamped) {
                            Ok(report) => final_outer = report.outer,
                            Err(error) => {
                                eprintln!("keyden: clamp resized panel failed: {error}");
                                self.notify_notice(WindowNotice::WindowOperationFailed, cx);
                            }
                        }
                    }
                }
            }
            if target_monitor.is_none() {
                target_monitor = self
                    .window
                    .as_ref()
                    .and_then(|state| state.panel_window.current_monitor().ok());
            }
            // 停靠状态下缩放同步目标外框与当前显示器，避免指示线/恢复仍引用旧显示器。
            let dock = self
                .window
                .as_ref()
                .and_then(|state| state.panel_window.snapshot().dock);
            if let (Some(dock), Some(monitor), Some(state)) =
                (dock, target_monitor.as_ref(), self.window.as_ref())
            {
                if dock.outer != final_outer || dock.monitor.id != monitor.id {
                    let target = native_panel::DockTarget {
                        edge: dock.edge,
                        outer: final_outer,
                        monitor: monitor.clone(),
                    };
                    if let Err(error) = state.panel_window.set_dock_target(Some(target)) {
                        eprintln!("keyden: sync resized dock target failed: {error}");
                        self.notify_notice(WindowNotice::WindowOperationFailed, cx);
                    }
                }
            }
            let metrics = handle
                .update(&mut *cx, |panel, window, _cx| {
                    let viewport = window.viewport_size();
                    let scale = window.scale_factor();
                    let physical_w = (viewport.width.as_f32() * scale).round();
                    let physical_h = (viewport.height.as_f32() * scale).round();
                    if !physical_w.is_finite()
                        || !physical_h.is_finite()
                        || physical_w < 1.
                        || physical_h < 1.
                    {
                        return None;
                    }
                    let physical = (physical_w as u32, physical_h as u32);
                    Some((physical, panel.minimum_window_logical_size()))
                })
                .ok()
                .flatten();
            if let (Some(monitor), Some((client_physical, minimum))) = (target_monitor, metrics) {
                if let Some(logical) =
                    window_support::manual_logical_size(client_physical, monitor.dpi, minimum)
                {
                    let _ = handle.update(&mut *cx, |panel, _window, cx| {
                        panel.apply_manual_window_size(logical, cx)
                    });
                }
            }
            self.sync_panel_window_state(cx);
            self.sync_panel_presentation(cx, None);
        }

        /// 显示器/DPI/任务栏变化后恢复私有位置或重新夹紧；自动校正不回写记录。
        fn handle_environment_changed(
            &mut self,
            outer: Rect,
            monitor: Option<native_panel::MonitorInfo>,
            cx: &mut AsyncApp,
        ) {
            let Some(handle) = self.window.as_ref().map(|state| state.handle) else {
                return;
            };
            let record = handle
                .read_with(cx, |panel, _| panel.window_position_record())
                .ok()
                .flatten();
            let logical = handle
                .update(&mut *cx, |panel, _window, _cx| panel.preferred_size())
                .ok();
            let Some(logical) = logical else {
                return;
            };
            let icon = self.tray.as_mut().and_then(|tray| tray.icon_rect());
            let trigger = native_panel::cursor_position()
                .ok()
                .map(|(x, y)| Point { x, y });
            let monitors = match native_panel::enumerate_monitors() {
                Ok(list) if !list.is_empty() => list,
                _ => match monitor.clone() {
                    Some(item) => vec![item],
                    None => Vec::new(),
                },
            };
            let result: Result<(), String> = (|| {
                let state = self
                    .window
                    .as_ref()
                    .ok_or_else(|| "面板窗口不存在".to_owned())?;
                let panel_window = &state.panel_window;
                let resized_outer = match panel_window.resize_client(logical) {
                    Ok(report) => report.outer,
                    Err(_) => panel_window.window_outer().unwrap_or(outer),
                };
                let outer_size = (
                    u32::try_from((resized_outer.right - resized_outer.left).max(1)).unwrap_or(1),
                    u32::try_from((resized_outer.bottom - resized_outer.top).max(1)).unwrap_or(1),
                );
                if let Some(record) = &record {
                    if monitors.is_empty() {
                        return Err("显示器列表不可用".to_owned());
                    }
                    let saved =
                        window_support::saved_target(&monitors, record, icon, trigger, outer_size)
                            .ok_or_else(|| "环境变化后位置恢复失败".to_owned())?;
                    if let Some(edge) = saved.dock {
                        let target = window_support::dock_target(edge, saved.outer, &saved.monitor);
                        panel_window.set_dock_target(Some(target))?;
                    } else {
                        panel_window.set_dock_target(None)?;
                    }
                    let current = panel_window.window_outer().unwrap_or(resized_outer);
                    if current != saved.outer {
                        panel_window.set_outer_frame(saved.outer)?;
                    }
                    // 保留原记录：原屏断开回退或分辨率变化不改写用户位置。
                } else {
                    let target_monitor = monitor
                        .clone()
                        .or_else(|| native_panel::capture_monitor_for_rect(resized_outer).ok());
                    if let Some(monitor) = target_monitor {
                        if let Some(clamped) =
                            window_support::clamp_for_monitor(&monitor, resized_outer)
                        {
                            if clamped != resized_outer {
                                panel_window.set_outer_frame(clamped)?;
                            }
                        }
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                eprintln!("keyden: environment placement failed: {error}");
                self.notify_notice(WindowNotice::WindowOperationFailed, cx);
            }
            self.sync_panel_window_state(cx);
            self.sync_panel_presentation(cx, None);
        }

        /// 恢复默认窗口位置：清记录、解除停靠/指示线，保留页面、图钉、尺寸与其余偏好。
        fn handle_reset_window_position(&mut self, cx: &mut AsyncApp) {
            let Some(handle) = self.window.as_ref().map(|state| state.handle) else {
                return;
            };
            let applied = handle
                .update(&mut *cx, |panel, _window, cx| {
                    panel.reset_window_position_prefs(cx)
                })
                .unwrap_or(false);
            if !applied {
                return;
            }
            let logical = handle
                .update(&mut *cx, |panel, _window, _cx| {
                    (panel.preferred_size(), panel.font_size())
                })
                .ok();
            let Some((logical, font)) = logical else {
                return;
            };
            let icon = self.tray.as_mut().and_then(|tray| tray.icon_rect());
            let trigger = native_panel::cursor_position()
                .ok()
                .map(|(x, y)| Point { x, y });
            let result: Result<(), String> = (|| {
                let state = self
                    .window
                    .as_ref()
                    .ok_or_else(|| "面板窗口不存在".to_owned())?;
                let panel_window = &state.panel_window;
                panel_window.set_dock_target(None)?;
                if !panel_window.presented() {
                    panel_window.hide()?;
                    return Ok(());
                }
                panel_window.set_min_font(font)?;
                let monitors = native_panel::enumerate_monitors()?;
                let valid_icon =
                    icon.filter(|rect| rect.right > rect.left && rect.bottom > rect.top);
                let target =
                    window_support::default_target(&monitors, valid_icon, trigger, logical)
                        .ok_or_else(|| "默认定位失败".to_owned())?;
                if valid_icon.is_some() || target.monitor.primary {
                    let _ = panel_window.show_activated(valid_icon, logical)?.foreground;
                } else {
                    // 可见窗口无法无闪烁搬到隐藏目标屏校准；先在目标屏落点调整逻辑尺寸，
                    // 再按可用工作区夹紧，保留当前尺寸、图钉与页面。
                    panel_window.set_outer_frame(target.rect)?;
                    let resized = panel_window.resize_client(logical)?.outer;
                    if let Some(clamped) =
                        window_support::clamp_for_monitor(&target.monitor, resized)
                    {
                        if clamped != resized {
                            panel_window.set_outer_frame(clamped)?;
                        }
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                eprintln!("keyden: reset window position failed: {error}");
                self.notify_notice(WindowNotice::WindowOperationFailed, cx);
            }
            self.sync_panel_window_state(cx);
            self.sync_panel_presentation(cx, None);
        }

        /// 程序调整客户区逻辑尺寸：保持位置/层级/焦点并在可用工作区内，绝不复用 show 或保存位置。
        fn resize_panel(&mut self, cx: &mut AsyncApp) {
            let Some(handle) = self.window.as_ref().map(|state| state.handle) else {
                return;
            };
            let metrics = handle
                .update(&mut *cx, |panel, _window, _cx| {
                    (panel.preferred_size(), panel.font_size())
                })
                .ok();
            let Some((logical, font)) = metrics else {
                return;
            };
            let result: Result<(), String> = (|| {
                let state = self
                    .window
                    .as_ref()
                    .ok_or_else(|| "面板窗口不存在".to_owned())?;
                let panel_window = &state.panel_window;
                panel_window.set_min_font(font)?;
                let report = panel_window.resize_client(logical)?;
                let outer = report.outer;
                let monitor = report
                    .monitor
                    .or_else(|| native_panel::capture_monitor_for_rect(outer).ok());
                if let Some(monitor) = monitor {
                    if let Some(clamped) = window_support::clamp_for_monitor(&monitor, outer) {
                        if clamped != outer {
                            panel_window.set_outer_frame(clamped)?;
                        }
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                eprintln!("keyden: resize panel failed: {error}");
                self.notify_notice(WindowNotice::WindowOperationFailed, cx);
            }
            self.sync_panel_window_state(cx);
            self.sync_panel_presentation(cx, None);
        }

        /// 消费原生面板输出：忽略平台已执行的原生指令，只按真实状态同步界面与数据。
        fn handle_panel_outputs(&mut self, outputs: Vec<PanelOutput>, cx: &mut AsyncApp) {
            for output in outputs {
                match output {
                    PanelOutput::RequestShow {
                        activation,
                        generation,
                        ..
                    } => {
                        if window_support::accept_show_generation(self.show_generation, generation)
                        {
                            self.show_generation = Some(generation);
                            self.last_show_activation = activation;
                            self.sync_panel_window_state(cx);
                            self.sync_panel_presentation(cx, Some(activation));
                            self.flush_pending_notice(cx);
                        }
                    }
                    PanelOutput::RequestHide { .. } => {
                        self.sync_panel_window_state(cx);
                        self.sync_panel_presentation(cx, None);
                    }
                    PanelOutput::VisibilityChanged { .. }
                    | PanelOutput::TransitionFinished { .. } => {
                        self.sync_panel_window_state(cx);
                        self.sync_panel_presentation(cx, None);
                    }
                    PanelOutput::PinChanged { .. } => {
                        self.sync_panel_window_state(cx);
                    }
                    PanelOutput::DockChanged { .. } => {
                        self.sync_panel_window_state(cx);
                        self.sync_panel_presentation(cx, None);
                    }
                    PanelOutput::UserMoveFinished { outer, monitor } => {
                        self.handle_user_move_finished(outer, monitor, cx);
                    }
                    PanelOutput::UserResizeFinished { outer, monitor } => {
                        self.handle_user_resize_finished(outer, monitor, cx);
                    }
                    PanelOutput::UserMoveCanceled { .. } => {
                        self.sync_panel_window_state(cx);
                        self.sync_panel_presentation(cx, None);
                    }
                    PanelOutput::EnvironmentChanged { outer, monitor } => {
                        self.handle_environment_changed(outer, monitor, cx);
                    }
                    PanelOutput::FullscreenSuppressed { .. } => {
                        self.sync_panel_window_state(cx);
                    }
                    PanelOutput::EventQueueOverflow { .. } => {
                        self.notify_notice(WindowNotice::EventQueueOverflow, cx);
                        self.sync_panel_window_state(cx);
                        self.sync_panel_presentation(cx, None);
                    }
                    _ => {}
                }
            }
        }

        /// 有界消费原生事件通道，释放宿主待发送队列。
        fn flush_panel_events(&self) {
            if let Some(state) = self.window.as_ref() {
                state.panel_window.flush_events();
            }
        }

        /// 逐条消费托盘、热键、唤醒与面板事件。
        ///
        /// 返回 `None` 表示正常退出；返回 `Some(固定错误)` 表示仅启动/事件循环类致命错误退出。
        async fn consume(&mut self, cx: &mut AsyncApp) -> Option<&'static str> {
            loop {
                let input = next_input(&self.action_rx, self.panel_events.as_ref()).await;
                match &input {
                    NextInput::Action(Ok(
                        Action::Show
                        | Action::Add
                        | Action::Settings
                        | Action::Toggle
                        | Action::PanelFocus(true),
                    )) => {
                        // 托盘点击/显式显隐已合并处理，不再补发旧失焦。
                        self.pending_focus_lost = false;
                    }
                    _ => self.flush_deferred_focus_lost(cx),
                }
                match input {
                    NextInput::Action(Ok(action)) => {
                        match action {
                            Action::Show | Action::Add | Action::Settings => {
                                if let Err(message) =
                                    self.show_panel_explicit(cx, ShowActivation::Activate).await
                                {
                                    return Some(message);
                                }
                                if matches!(action, Action::Add | Action::Settings) {
                                    self.route(action, cx);
                                }
                            }
                            Action::Toggle => {
                                if let Err(message) = self.toggle_panel(cx).await {
                                    return Some(message);
                                }
                            }
                            Action::Hotkey(id) => {
                                let accepted = self
                                    .hotkey
                                    .as_ref()
                                    .is_some_and(|hotkey| hotkey.accepts(id));
                                if accepted {
                                    if let Err(message) = self.toggle_panel(cx).await {
                                        return Some(message);
                                    }
                                }
                            }
                            Action::Hide => self.collapse_panel_explicit(cx),
                            Action::AutoHide(generation) => self.handle_auto_hide(generation, cx),
                            Action::ToggleWindowPin => self.handle_toggle_pin(cx),
                            Action::ResetWindowPosition => self.handle_reset_window_position(cx),
                            Action::PanelFocus(active) => self.handle_panel_focus(active, cx),
                            Action::PanelProtection(protection) => {
                                self.handle_panel_protection(protection, cx)
                            }
                            Action::Menu(open) => self.set_menu(open, cx),
                            Action::Resize => self.resize_panel(cx),
                            Action::LanguageChanged(zh) => {
                                if let Some(tray) = &self.tray {
                                    tray.set_language(zh);
                                }
                            }
                            Action::SetHotkey { enabled, accel } => {
                                if let (Some(hotkey), Some(state)) =
                                    (&mut self.hotkey, &self.window)
                                {
                                    let handle = state.handle;
                                    let next =
                                        enabled.then(|| accelerator::parse(&accel)).transpose();
                                    let success = match next {
                                        Ok(combo) => hotkey
                                            .replace(combo, || {
                                                handle
                                                    .update(&mut *cx, |panel, _, _| {
                                                        panel.save_hotkey(enabled, &accel)
                                                    })
                                                    .map_err(|_| WINDOW_ERROR.to_owned())?
                                            })
                                            .is_ok(),
                                        Err(_) => false,
                                    };
                                    if handle
                                        .update(&mut *cx, |panel, _, cx| {
                                            panel.hotkey_done(success, cx)
                                        })
                                        .is_err()
                                    {
                                        eprintln!("keyden: panel hotkey feedback unavailable");
                                    }
                                }
                            }
                            Action::Error(_) => {
                                show_message_box(TRAY_ERROR, error_style());
                            }
                            Action::Quit => return None,
                        }
                        self.flush_panel_events();
                    }
                    NextInput::Action(Err(_)) => return Some(EVENT_LOOP_ERROR),
                    NextInput::Panel(Ok(first)) => {
                        let (outputs, closed) =
                            collect_panel_outputs(first, self.panel_events.as_ref());
                        if closed {
                            self.panel_events = None;
                            self.notify_notice(WindowNotice::EventChannelClosed, cx);
                        }
                        self.handle_panel_outputs(outputs, cx);
                        self.flush_panel_events();
                    }
                    NextInput::Panel(Err(_)) => {
                        self.panel_events = None;
                        self.notify_notice(WindowNotice::EventChannelClosed, cx);
                        self.flush_panel_events();
                    }
                }
            }
        }
    }

    /// 有界收集一轮面板输出：跳过平台已执行的原生指令，记录通道是否关闭。
    fn collect_panel_outputs(
        first: PanelOutput,
        receiver: Option<&Receiver<PanelOutput>>,
    ) -> (Vec<PanelOutput>, bool) {
        let mut outputs = Vec::new();
        if first.is_runtime_event() {
            outputs.push(first);
        }
        let mut closed = false;
        if let Some(receiver) = receiver {
            for _ in 1..PANEL_EVENT_DRAIN_LIMIT {
                match receiver.try_recv() {
                    Ok(output) => {
                        if output.is_runtime_event() {
                            outputs.push(output);
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Closed) => {
                        closed = true;
                        break;
                    }
                }
            }
        }
        (outputs, closed)
    }

    /// 单次选择：同时等待动作通道与有界面板事件通道，保持同一事件循环顺序。
    enum NextInput {
        Action(Result<Action, async_channel::RecvError>),
        Panel(Result<PanelOutput, async_channel::RecvError>),
    }

    async fn next_input(
        action_rx: &Receiver<Action>,
        panel_events: Option<&Receiver<PanelOutput>>,
    ) -> NextInput {
        use std::future::Future;
        use std::task::Poll;

        let Some(event_rx) = panel_events else {
            return NextInput::Action(action_rx.recv().await);
        };
        let mut action_future = std::pin::pin!(action_rx.recv());
        let mut event_future = std::pin::pin!(event_rx.recv());
        std::future::poll_fn(|task| {
            if let Poll::Ready(result) = action_future.as_mut().poll(task) {
                return Poll::Ready(NextInput::Action(result));
            }
            if let Poll::Ready(result) = event_future.as_mut().poll(task) {
                return Poll::Ready(NextInput::Panel(result));
            }
            Poll::Pending
        })
        .await
    }

    /// 在目标显示器 DPI 下测量客户区逻辑尺寸对应的真实物理外框尺寸。
    fn measure_outer_size(
        panel_window: &PanelWindow,
        monitor: &native_panel::MonitorInfo,
        logical: (u32, u32),
    ) -> Result<(u32, u32), String> {
        let scaled_w = placement_algo::scale_length(logical.0, monitor.dpi)
            .unwrap_or(logical.0)
            .max(1);
        let scaled_h = placement_algo::scale_length(logical.1, monitor.dpi)
            .unwrap_or(logical.1)
            .max(1);
        let work_w = u32::try_from((monitor.work.right - monitor.work.left).max(1)).unwrap_or(1);
        let work_h = u32::try_from((monitor.work.bottom - monitor.work.top).max(1)).unwrap_or(1);
        let rough_w = scaled_w.saturating_add(80).min(work_w);
        let rough_h = scaled_h.saturating_add(80).min(work_h);
        let rough = Rect {
            left: monitor.work.left,
            top: monitor.work.top,
            right: monitor
                .work
                .left
                .saturating_add(i32::try_from(rough_w).unwrap_or(i32::MAX)),
            bottom: monitor
                .work
                .top
                .saturating_add(i32::try_from(rough_h).unwrap_or(i32::MAX)),
        };
        panel_window.set_outer_frame(rough)?;
        let report = panel_window.resize_client(logical)?;
        let width = report.outer.right - report.outer.left;
        let height = report.outer.bottom - report.outer.top;
        if width <= 0 || height <= 0 {
            return Err("测量窗口外框尺寸失败".to_owned());
        }
        Ok((width as u32, height as u32))
    }

    impl Drop for Runtime {
        fn drop(&mut self) {
            // 任务被取消或事件循环提前结束等异常路径同样按约定顺序释放。
            self.shutdown_window();
            self.release_system();
        }
    }

    /// 程序启动与事件循环入口。
    pub(super) fn run() {
        // 单实例必须早于任何保管库读取；二次启动只唤醒主实例并立即返回。
        let (wake_tx, wake_rx) = async_channel::bounded::<()>(1);
        let instance = match Instance::acquire(wake_tx) {
            Ok(Some(instance)) => instance,
            Ok(None) => return,
            Err(_) => {
                show_message_box(STARTUP_ERROR, error_style());
                return;
            }
        };

        let args = match Args::parse() {
            Ok(args) => args,
            Err(()) => {
                drop(instance);
                show_message_box(STARTUP_ERROR, error_style());
                return;
            }
        };

        let mut material = match material::detect() {
            Ok(material) => material,
            Err(_) => {
                drop(instance);
                show_message_box(STARTUP_ERROR, error_style());
                return;
            }
        };
        if args.opaque {
            material.glass = false;
        }
        let dark = args.dark;

        let preferences = match Preferences::open(keyden_core::paths::app_dir()) {
            Ok(prefs) => prefs,
            Err(_) => {
                show_message_box("读取 keyden 设置失败，原设置已保留。", error_style());
                return;
            }
        };
        let settings = preferences.settings();
        let zh = system::chinese(settings.language);
        let enabled = settings.hotkey_enabled || args.hotkey.is_some();
        let key = args.hotkey.as_deref().unwrap_or_else(|| {
            if settings.hotkey_accel.is_empty() {
                DEFAULT_HOTKEY
            } else {
                &settings.hotkey_accel
            }
        });

        let (action_tx, action_rx) = async_channel::bounded::<Action>(ACTION_QUEUE_CAPACITY);
        let tray = match Tray::new(action_tx.clone(), zh) {
            Ok(tray) => tray,
            Err(_) => {
                drop(instance);
                show_message_box(STARTUP_ERROR, error_style());
                return;
            }
        };

        let mut hotkey = Hotkey::new(tray.hwnd());
        if enabled
            && accelerator::parse(key)
                .map_err(str::to_owned)
                .and_then(|combo| hotkey.replace(Some(combo), || Ok(())))
                .is_err()
        {
            // 注册冲突只提示并继续，保留托盘作为系统入口。
            show_message_box(HOTKEY_WARNING, warning_style());
        }

        let wake_action_tx = action_tx.clone();
        let mut runtime = Runtime {
            preferences: Some(preferences),
            instance: Some(instance),
            tray: Some(tray),
            hotkey: Some(hotkey),
            window: None,
            panel_events: None,
            show_generation: None,
            last_show_activation: ShowActivation::Activate,
            pending_notice: None,
            pending_focus_lost: false,
            material,
            dark,
            action_tx: action_tx.clone(),
            action_rx,
        };
        drop(action_tx);

        // --hidden 只注册系统入口；否则先投递 Show，由主任务首次展示时加载数据。
        if !args.hidden && runtime.action_tx.try_send(Action::Show).is_err() {
            runtime.release_system();
            show_message_box(STARTUP_ERROR, error_style());
            return;
        }

        let quit_requested = Rc::new(Cell::new(false));
        let quit_flag = Rc::clone(&quit_requested);
        let event_loop = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            gpui_platform::application().run(move |cx: &mut App| {
                cx.set_quit_mode(gpui::QuitMode::Explicit);
                input::bind_keys(cx);
                paste::bind_keys(cx);

                // 单实例唤醒信号转为前台 Action::Show 投递。
                cx.spawn(async move |_cx| loop {
                    match wake_rx.recv().await {
                        Ok(()) => {
                            if wake_action_tx.send(Action::Show).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                })
                .detach();

                // 主任务独占实例、托盘、热键与窗口，逐条消费动作。
                cx.spawn(async move |cx| {
                    let mut runtime = runtime;
                    let failure = runtime.consume(cx).await;
                    // 已建窗时先显式关闭写入服务并检查结果，再按约定顺序释放系统对象。
                    let shutdown_failure = match runtime.window.as_ref() {
                        Some(state) => match state
                            .handle
                            .update(&mut *cx, |panel, _, cx| panel.shutdown_writer(cx))
                        {
                            Ok(Ok(())) => None,
                            Ok(Err(_)) | Err(_) => Some(WRITER_SHUTDOWN_ERROR),
                        },
                        None => None,
                    };
                    runtime.shutdown_window();
                    runtime.release_system();
                    if let Some(message) = shutdown_failure.or(failure) {
                        show_message_box(message, error_style());
                    }
                    quit_flag.set(true);
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        }));

        if event_loop.is_err() || !quit_requested.get() {
            show_message_box(EVENT_LOOP_ERROR, error_style());
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::ffi::OsString;

        fn parse(args: &[&str]) -> Result<Args, ()> {
            Args::parse_from(args.iter().map(|arg| OsString::from(*arg)))
        }

        #[test]
        fn 启动参数按构建保留预期开关() {
            let parsed = parse(&["--hidden"]).unwrap();
            assert!(parsed.hidden);
            assert!(!parsed.opaque);
            assert!(!parsed.dark);
            assert!(parsed.hotkey.is_none());
            assert!(parse(&["--unknown"]).is_err());

            #[cfg(feature = "migration-fixture")]
            {
                let parsed =
                    parse(&["--hidden", "--opaque", "--dark", "--hotkey=Ctrl+Alt+F23"]).unwrap();
                assert!(parsed.hidden);
                assert!(parsed.opaque);
                assert!(parsed.dark);
                assert_eq!(parsed.hotkey.as_deref(), Some("Ctrl+Alt+F23"));
                assert!(parse(&["--hotkey=A", "--hotkey=B"]).is_err());
            }
            #[cfg(not(feature = "migration-fixture"))]
            {
                assert!(parse(&["--opaque"]).is_err());
                assert!(parse(&["--dark"]).is_err());
                assert!(parse(&["--hotkey=Ctrl+Alt+F23"]).is_err());
            }
        }

        #[test]
        fn 面板尺寸保持基线() {
            assert_eq!(PANEL_LOGICAL_SIZE, (340, 560));
            assert_eq!(PANEL_INITIAL_SIZE, (340., 560.));
            assert_eq!(PANEL_MIN_SIZE, (340., 400.));
        }

        #[test]
        fn 面板输出有界消费过滤原生指令并识别关闭与溢出() {
            let (tx, rx) = async_channel::bounded::<PanelOutput>(8);
            let clip = PanelOutput::ApplyClip { rect: None };
            let visible = PanelOutput::VisibilityChanged {
                visibility: Visibility::Expanded,
                settled: Visibility::Expanded,
            };
            let overflow = PanelOutput::EventQueueOverflow { limit: 256 };
            tx.try_send(clip.clone()).unwrap();
            tx.try_send(visible.clone()).unwrap();
            tx.try_send(PanelOutput::ApplyClip { rect: None }).unwrap();
            tx.try_send(overflow.clone()).unwrap();
            let first = rx.try_recv().unwrap();
            let (outputs, closed) = collect_panel_outputs(first, Some(&rx));
            assert!(!closed);
            assert_eq!(outputs, vec![visible.clone(), overflow]);

            // 每次最多有界排空固定上限，剩余事件留待下一轮继续消费。
            let (tx, rx) = async_channel::bounded::<PanelOutput>(PANEL_EVENT_DRAIN_LIMIT + 4);
            for index in 0..(PANEL_EVENT_DRAIN_LIMIT + 4) {
                tx.try_send(PanelOutput::VisibilityChanged {
                    visibility: Visibility::Expanded,
                    settled: Visibility::Expanded,
                })
                .unwrap();
                let _ = index;
            }
            let first = rx.try_recv().unwrap();
            let (outputs, closed) = collect_panel_outputs(first, Some(&rx));
            assert!(!closed);
            assert_eq!(outputs.len(), PANEL_EVENT_DRAIN_LIMIT);
            assert_eq!(
                rx.len(),
                (PANEL_EVENT_DRAIN_LIMIT + 4) - PANEL_EVENT_DRAIN_LIMIT
            );

            // 发送端关闭后，本轮事件仍保留并显式标记关闭供运行时恢复。
            drop(tx);
            let (tx2, rx2) = async_channel::bounded::<PanelOutput>(2);
            tx2.try_send(visible.clone()).unwrap();
            let first = rx2.try_recv().unwrap();
            drop(tx2);
            let (outputs, closed) = collect_panel_outputs(first, Some(&rx2));
            assert!(closed);
            assert_eq!(outputs, vec![visible]);
        }
    }
}
