//! 路由只保留当前页及其订阅。数据写入与扫码的结果均交回发起任务的页面。
use super::*;
use crate::platform::windows::files::{self, DialogKind};
use crate::services::vault::BatchStats;
use crate::ui::add::{AddEvent, AddView};
use crate::ui::settings::data::DataEvent;
use crate::ui::settings::general::ResetWindowPosition;
use crate::ui::settings::page::{PageEvent, SettingsPage};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    List,
    Add,
    Settings(usize),
}

#[derive(Default)]
pub(super) struct Pages {
    pub add: Option<Entity<AddView>>,
    pub settings: Option<Entity<SettingsPage>>,
    pub pending: Option<Route>,
    pub dialog: bool,
    pub submitting: bool,
    submission: Option<(Entity<AddView>, u64)>,
    subscriptions: Vec<Subscription>,
}

impl Pages {
    pub fn on_list(&self) -> bool {
        self.add.is_none() && self.settings.is_none()
    }

    pub fn busy(&self, cx: &gpui::App) -> bool {
        self.dialog
            || self.submitting
            || self.settings.as_ref().is_some_and(|s| s.read(cx).busy(cx))
    }
}

impl Panel {
    pub(super) fn navigate(&mut self, dest: Route, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.editor.is_some() || self.pages.busy(cx) {
            return;
        }
        if self.pages.on_list() && dest != Route::List {
            self.remember_position();
            // 只有固定控件在切页后仍复用原焦点句柄，临时列表项返回搜索框。
            self.nav.return_focus = self
                .footer_focus
                .iter()
                .find(|f| f.is_focused(window))
                .cloned();
        }
        self.stop_row_feedback();
        self.context_menu = None;
        self.delete_confirm = None;
        self.tick_task = None;
        self.accounts.clear_codes();
        self.focus_search_pending = false;
        if let Some(add) = self.pages.add.take() {
            add.update(cx, |view, _| view.cancel_scan());
        }
        self.pages = Pages::default();
        let vault = self.accounts.snapshot();
        match dest {
            Route::List => {
                self.now = keyden_core::unix_now();
                self.refresh_for_display(cx);
                if self.visible {
                    self.tick_task = Some(Self::spawn_tick(window, cx));
                    let resume = self
                        .nav
                        .return_focus
                        .take()
                        .filter(|_| self.nav.added.is_empty() && self.nav.edited.is_none());
                    if let Some(focus) = resume {
                        window.focus(&focus, cx);
                    } else {
                        self.focus_search(window, cx);
                    }
                }
            }
            Route::Add => {
                let page = cx.new(|cx| {
                    AddView::new(
                        vault,
                        self.theme,
                        self.dark,
                        self.zh,
                        self.font_size(),
                        window,
                        cx,
                    )
                });
                let subscription =
                    cx.subscribe_in(&page, window, |this, sender, event, window, cx| {
                        if this.pages.add.as_ref() != Some(sender) {
                            return;
                        }
                        match event {
                            AddEvent::Back => this.navigate(Route::List, window, cx),
                            AddEvent::Hide => this.hide_action(),
                            AddEvent::Manual => this.open_editor(None, window, cx),
                            AddEvent::ChooseImage(generation) => this.choose_file(
                                DialogKind::Image,
                                Some((sender.clone(), *generation)),
                                window,
                                cx,
                            ),
                            AddEvent::Submit(generation, tokens) => {
                                if this.pages.submitting || this.saving {
                                    if !this.pages.submission.as_ref().is_some_and(
                                        |(page, active)| page == sender && active == generation,
                                    ) {
                                        sender.update(cx, |page, cx| {
                                            page.batch_result(
                                                *generation,
                                                Err("busy".into()),
                                                this.accounts.snapshot(),
                                                cx,
                                            )
                                        });
                                    }
                                    return;
                                }
                                this.pages.submission = Some((sender.clone(), *generation));
                                this.submit_page(
                                    Change::Batch {
                                        tokens: tokens.clone(),
                                        per_token_version: true,
                                    },
                                    cx,
                                )
                            }
                        }
                    });
                let observation = cx.observe(&page, |this, _page, cx| {
                    this.mark_window_protection_dirty(cx);
                });
                self.pages.add = Some(page);
                self.pages.subscriptions.push(subscription);
                self.pages.subscriptions.push(observation);
            }
            Route::Settings(index) => {
                let settings = self.prefs.settings().clone();
                let config = self.cloud.read(cx).config();
                let page = cx.new(|cx| {
                    SettingsPage::new(
                        vault,
                        settings,
                        config,
                        self.autostart,
                        self.compact,
                        self.theme,
                        self.dark,
                        self.zh,
                        cx,
                    )
                });
                page.update(cx, |p, cx| p.show_tab(index, cx));
                let data = page.read(cx).data.clone();
                let sync = page.read(cx).sync.clone();
                let general = page.read(cx).general.clone();
                self.pages.subscriptions.push(cx.subscribe_in(
                    &page,
                    window,
                    |this, _, event, window, cx| match event {
                        PageEvent::Back => this.navigate(Route::List, window, cx),
                        PageEvent::Hide => this.hide_action(),
                    },
                ));
                self.pages.subscriptions.push(cx.subscribe_in(
                    &data,
                    window,
                    |this, _, event, window, cx| match event {
                        DataEvent::Choose(kind) => this.choose_file(*kind, None, window, cx),
                        DataEvent::Import(tokens) => this.submit_page(
                            Change::Batch {
                                tokens: tokens.clone(),
                                per_token_version: false,
                            },
                            cx,
                        ),
                        DataEvent::Clear => this.submit_page(Change::Clear, cx),
                    },
                ));
                self.pages.subscriptions.push(cx.subscribe_in(
                    &general,
                    window,
                    |this, _, event, window, cx| this.on_general(event, window, cx),
                ));
                // 通用页恢复默认窗口位置：保留订阅并转发运行时内部动作。
                self.pages.subscriptions.push(cx.subscribe_in(
                    &general,
                    window,
                    |this, _, _: &ResetWindowPosition, _window, cx| {
                        this.send_reset_window_position(cx);
                    },
                ));
                self.pages
                    .subscriptions
                    .push(cx.subscribe(&sync, |this, _, event, cx| this.on_sync(event, cx)));
                // 子页保护条件变化时驱动主面板重算并同步原生交互保护。
                self.pages
                    .subscriptions
                    .push(cx.observe(&page, |this, _page, cx| {
                        this.mark_window_protection_dirty(cx);
                    }));
                self.pages
                    .subscriptions
                    .push(cx.observe(&general, |this, _view, cx| {
                        this.mark_window_protection_dirty(cx);
                    }));
                self.pages
                    .subscriptions
                    .push(cx.observe(&sync, |this, _view, cx| {
                        this.mark_window_protection_dirty(cx);
                    }));
                self.pages
                    .subscriptions
                    .push(cx.observe(&data, |this, _view, cx| {
                        this.mark_window_protection_dirty(cx);
                    }));
                self.pages.settings = Some(page);
                self.refresh_sync(cx);
                self.read_autostart(cx);
            }
        }
        cx.notify();
    }

    fn hide_action(&self) {
        if self.tx.try_send(Action::Hide).is_err() {
            eprintln!("keyden: hide channel unavailable");
        }
    }

    fn choose_file(
        &mut self,
        kind: DialogKind,
        origin: Option<(Entity<AddView>, u64)>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.pages.dialog {
            return;
        }
        self.pages.dialog = true;
        self.blur_task = None;
        cx.notify();
        let owner = files::owner(window);
        let settings_origin = self.pages.settings.clone();
        let zh = self.zh;
        let task = cx
            .background_executor()
            .spawn(async move { owner.and_then(|hwnd| files::choose(hwnd, kind, zh)) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |panel, cx| {
                if origin.as_ref().map(|(page, _)| page) != panel.pages.add.as_ref()
                    || panel.pages.settings != settings_origin
                {
                    return;
                }
                panel.pages.dialog = false;
                panel.shown_at = Some(Instant::now());
                if let Some((add, generation)) = origin {
                    add.update(cx, |page, cx| page.image_selected(generation, result, cx));
                } else if let Some(settings) = panel.pages.settings.as_ref() {
                    let data = settings.read(cx).data.clone();
                    data.update(cx, |page, cx| page.file_selected(kind, result, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn submit_page(&mut self, change: Change, cx: &mut Context<Self>) {
        self.pages.submitting = true;
        if !self.submit_change(change, cx) {
            self.finish_page(Err("save failed".into()), cx);
        }
    }

    pub(super) fn finish_page(
        &mut self,
        result: Result<Option<BatchStats>, String>,
        cx: &mut Context<Self>,
    ) {
        if !std::mem::take(&mut self.pages.submitting) {
            return;
        }
        let vault = self.accounts.snapshot();
        if let Some((add, generation)) = self.pages.submission.take() {
            if self.pages.add.as_ref() != Some(&add) {
                return;
            }
            let stats = result.and_then(|v| v.ok_or_else(|| "missing batch".to_owned()));
            add.update(cx, |page, cx| {
                page.batch_result(generation, stats, vault, cx)
            });
        } else if let Some(settings) = &self.pages.settings {
            let data = settings.read(cx).data.clone();
            data.update(cx, |page, cx| page.committed(result, vault, cx));
        }
        cx.notify();
    }

    pub(super) fn secondary_view(&self) -> Option<Div> {
        let page = if let Some(add) = &self.pages.add {
            div().size_full().relative().child(add.clone())
        } else if let Some(settings) = &self.pages.settings {
            div().size_full().relative().child(settings.clone())
        } else {
            return None;
        };
        Some(if let Some(session) = &self.editor {
            page.child(session.editor.clone())
        } else {
            page
        })
    }
}
