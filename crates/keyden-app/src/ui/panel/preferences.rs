//! 设置更改、系统副作用和同步结果在主面板汇合。
use super::*;
use crate::platform::windows::{autostart, system};
use crate::services::cloud::CloudEvent;
use crate::services::preferences::Edit;
use crate::services::update;
use crate::ui::settings::general::GeneralEvent;
use crate::ui::settings::sync::SyncEvent;
use keyden_core::settings::Settings;

/// 按字号和基准逻辑尺寸计算整数逻辑像素，与原生最小跟踪尺寸的取整规则一致。
fn scaled_logical(font: u32, base: u32) -> u32 {
    let scaled = (u64::from(base) * u64::from(font) + 6) / 13;
    u32::try_from(scaled.max(1)).unwrap_or(u32::MAX)
}

/// 窗口最小合法逻辑尺寸：随字号等比放大，避免手动缩放保存小于原生下限。
pub(crate) fn minimum_logical_size(settings: &Settings) -> (u32, u32) {
    let font = theme::font_px(settings.font_scale);
    (scaled_logical(font, 340), scaled_logical(font, 400))
}

/// 统一的首选窗口逻辑尺寸：初始创建、preferred_size、托盘显示与程序校正共用。
pub(crate) fn preferred_logical_size(settings: &Settings) -> (u32, u32) {
    let font = theme::font_px(settings.font_scale);
    let min_w = scaled_logical(font, 340);
    let min_h = scaled_logical(font, 400);
    let default_w = min_w;
    let default_h = scaled_logical(font, 560).max(min_h);
    let normalize = |value: f64, fallback: u32, minimum: u32| -> u32 {
        if value.is_finite() && value > 0. {
            let rounded = value.max(f64::from(minimum)).round();
            if rounded.is_finite() && rounded >= 1. {
                return rounded.min(f64::from(u32::MAX)) as u32;
            }
        }
        fallback
    };
    (
        normalize(settings.window_width, default_w, min_w),
        normalize(settings.window_height, default_h, min_h),
    )
}

/// 是否需要把本次真实手动缩放写入设置。
/// 未自定义时缩放回默认逻辑尺寸不固化；已保存值或结果与当前无差异时避免重复写入。
pub(crate) fn should_persist_manual_size(settings: &Settings, logical: (u32, u32)) -> bool {
    if logical.0 == 0 || logical.1 == 0 {
        return false;
    }
    if settings.window_width > 0. && settings.window_height > 0. {
        let current_w = settings.window_width.max(1.).round() as u32;
        let current_h = settings.window_height.max(1.).round() as u32;
        return (current_w, current_h) != logical;
    }
    preferred_logical_size(settings) != (logical.0.max(1), logical.1.max(1))
}

impl Panel {
    pub fn font_size(&self) -> u32 {
        theme::font_px(self.prefs.settings().font_scale)
    }

    pub fn preferred_size(&self) -> (u32, u32) {
        preferred_logical_size(self.prefs.settings())
    }

    pub(super) fn refresh_appearance(&self, cx: &mut Context<Self>) {
        if let Some(page) = &self.pages.settings {
            page.update(cx, |page, cx| {
                page.appearance(self.theme, self.dark, self.zh, cx)
            });
        }
    }

    pub(super) fn refresh_general(&self, cx: &mut Context<Self>) {
        if let Some(page) = &self.pages.settings {
            let general = page.read(cx).general.clone();
            general.update(cx, |view, cx| {
                view.refresh(
                    self.prefs.settings().clone(),
                    self.autostart,
                    self.theme,
                    self.dark,
                    self.zh,
                    cx,
                )
            });
        }
    }

    fn status(&mut self, zh: &str, en: &str, cx: &mut Context<Self>) {
        if let Some(page) = &self.pages.settings {
            let general = page.read(cx).general.clone();
            let message = if self.zh { zh } else { en };
            general.update(cx, |view, cx| {
                view.status(message.to_owned(), self.release.is_some(), cx)
            });
        }
    }

    pub(super) fn read_autostart(&mut self, cx: &mut Context<Self>) {
        self.autostart_action(None, cx);
    }

    fn autostart_action(&mut self, next: Option<bool>, cx: &mut Context<Self>) {
        if self.startup_pending {
            self.refresh_general(cx);
            return;
        }
        self.startup_pending = true;
        let task = cx.background_executor().spawn(async move {
            if let Some(enabled) = next {
                autostart::set_enabled(enabled)?;
            }
            autostart::enabled()
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |panel, cx| {
                panel.startup_pending = false;
                match result {
                    Ok(value) => panel.autostart = value,
                    Err(_) => panel.status("无法确认自启状态", "Startup setting unavailable", cx),
                }
                panel.refresh_general(cx);
            });
        })
        .detach();
    }

    pub fn save_hotkey(&mut self, enabled: bool, accel: &str) -> Result<(), String> {
        let old = self.prefs.settings();
        let rollback = Edit::Hotkey {
            enabled: old.hotkey_enabled,
            accel: old.hotkey_accel.clone(),
        };
        self.prefs.apply(Edit::Hotkey {
            enabled,
            accel: accel.into(),
        })?;
        if let Err(error) = self.prefs.flush() {
            self.prefs.apply(rollback)?;
            self.prefs.flush()?;
            return Err(error);
        }
        Ok(())
    }

    pub fn hotkey_done(&mut self, success: bool, cx: &mut Context<Self>) {
        self.refresh_general(cx);
        if success {
            self.status("快捷键已保存", "Shortcut saved", cx);
        } else {
            self.status(
                "快捷键冲突或保存失败",
                "Shortcut unavailable or not saved",
                cx,
            );
        }
    }

    pub(super) fn on_general(
        &mut self,
        event: &GeneralEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let edit = match event {
            GeneralEvent::Theme(v) => Edit::Theme(*v),
            GeneralEvent::Language(v) => Edit::Language(*v),
            GeneralEvent::Font(v) => Edit::Font(*v),
            GeneralEvent::Sort(v) => Edit::Sort(v.clone()),
            GeneralEvent::Autostart(v) => {
                self.autostart_action(Some(*v), cx);
                return;
            }
            GeneralEvent::Hotkey { enabled, accel } => {
                if self
                    .tx
                    .try_send(Action::SetHotkey {
                        enabled: *enabled,
                        accel: accel.clone(),
                    })
                    .is_err()
                {
                    self.hotkey_done(false, cx);
                }
                return;
            }
            GeneralEvent::Home | GeneralEvent::Release => {
                let url = if matches!(event, GeneralEvent::Home) {
                    update::HOME
                } else {
                    let Some(url) = &self.release else {
                        return;
                    };
                    url.as_str()
                };
                if system::open_project(url).is_err() {
                    self.status("链接打开失败", "Could not open link", cx);
                }
                return;
            }
            GeneralEvent::Update => {
                self.check_update(cx);
                return;
            }
        };
        if self.prefs.apply(edit).is_err() {
            self.refresh_general(cx);
            self.status("设置保存失败", "Settings not saved", cx);
            return;
        }
        let settings = self.prefs.settings().clone();
        match event {
            GeneralEvent::Theme(_) | GeneralEvent::Language(_) => {
                self.zh = system::chinese(settings.language);
                self.dark = resolve_dark(settings.theme, window.appearance(), self.dark_override);
                self.theme = self
                    .material
                    .high_contrast
                    .unwrap_or_else(|| theme::palette(self.dark, self.material.glass));
                if self.tx.try_send(Action::LanguageChanged(self.zh)).is_err() {
                    self.status("托盘更新失败", "Tray unavailable", cx);
                }
                let placeholder = if self.zh {
                    PLACEHOLDER_SEARCH
                } else {
                    "Search accounts"
                };
                self.search.update(cx, |input, cx| {
                    input.set_colors(
                        self.dark,
                        self.material.high_contrast.map(|t| (t.text, t.accent)),
                    );
                    input.set_placeholder(placeholder, cx);
                });
                self.refresh_appearance(cx);
            }
            GeneralEvent::Sort(mode) => self.set_sort_by_name(mode == "name", cx),
            GeneralEvent::Font(_) => {
                // 字号变动后旧的行高不可复用，回到列表时重新测量。
                self.projection_revision = None;
                if self.tx.try_send(Action::Resize).is_err() {
                    self.status("调整窗口失败", "Could not resize window", cx);
                }
            }
            _ => {}
        }
        self.refresh_general(cx);
        cx.notify();
    }

    fn check_update(&mut self, cx: &mut Context<Self>) {
        if self.updating {
            return;
        }
        self.updating = true;
        self.release = None;
        self.status("正在检查更新", "Checking for updates", cx);
        let proxy = self.prefs.settings().proxy.clone();
        let task = cx
            .background_executor()
            .spawn(async move { update::check(&proxy) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |panel, cx| {
                panel.updating = false;
                match result {
                    Ok(release) if release.newer => {
                        panel.release = Some(release.url);
                        panel.status(
                            &format!("发现新版本 {}", release.version),
                            &format!("New release: {}", release.version),
                            cx,
                        );
                    }
                    Ok(_) => panel.status("已是最新版本", "Up to date", cx),
                    Err(_) => panel.status("检查更新失败", "Update check failed", cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn on_sync(&mut self, event: &SyncEvent, cx: &mut Context<Self>) {
        match event {
            SyncEvent::SetToken(token) => self
                .cloud
                .update(cx, |cloud, cx| cloud.credentials(true, token.clone(), cx)),
            SyncEvent::Bind(id) => self
                .cloud
                .update(cx, |cloud, cx| cloud.credentials(false, id.clone(), cx)),
            SyncEvent::Run(op, token) => self
                .cloud
                .update(cx, |cloud, cx| cloud.run(*op, token.clone(), cx)),
            SyncEvent::Auto(_) | SyncEvent::Proxy(_) => {
                let edit = match event {
                    SyncEvent::Auto(enable) => Edit::AutoSync(*enable),
                    SyncEvent::Proxy(proxy) => Edit::Proxy(proxy.trim().to_owned()),
                    _ => return,
                };
                if self.prefs.apply(edit).is_err() {
                    self.sync_status("save_failed", cx);
                    return;
                }
                let s = self.prefs.settings();
                self.cloud.update(cx, |cloud, cx| {
                    cloud.settings(s.auto_sync, s.proxy.clone(), cx)
                });
                self.sync_status("saved", cx);
            }
        }
    }

    pub(super) fn on_cloud(&mut self, event: &CloudEvent, cx: &mut Context<Self>) {
        match event {
            CloudEvent::Status => self.refresh_sync(cx),
            CloudEvent::Pull { vault, revision } => {
                if *revision != self.accounts.revision()
                    || self.saving
                    || self.overlay_open()
                    || !self.submit_change(Change::ReplaceRemote(vault.as_ref().clone()), cx)
                {
                    self.cloud.update(cx, |cloud, cx| cloud.pull_failed(cx));
                } else {
                    self.remote_write = true;
                }
            }
        }
        cx.notify();
    }

    pub(super) fn refresh_sync(&self, cx: &mut Context<Self>) {
        let status = self.cloud.read(cx).message().to_owned();
        self.sync_status(&status, cx);
    }

    fn sync_status(&self, code: &str, cx: &mut Context<Self>) {
        let Some(page) = &self.pages.settings else {
            return;
        };
        let view = page.read(cx).sync.clone();
        let cloud = self.cloud.read(cx);
        let config = cloud.config();
        let busy = cloud.busy();
        let cfg = self.prefs.settings();
        view.update(cx, |view, cx| {
            view.refresh(
                config,
                cfg.auto_sync,
                cfg.proxy.clone(),
                busy,
                sync_message(code, self.zh).to_owned(),
                cx,
            )
        });
    }
}

pub(super) fn sync_message(code: &str, zh: bool) -> &'static str {
    let (cn, en) = match code {
        "" => ("", ""),
        "saved" => ("已保存", "Saved"),
        "token_saved" => ("令牌已保存", "Token saved"),
        "token_cleared" => ("令牌已清除", "Token cleared"),
        "gist_bound" => ("已绑定 Gist", "Gist linked"),
        "gist_unbound" => ("已解除绑定", "Gist unlinked"),
        "validated" => ("验证通过", "Token verified"),
        "pushed" => ("推送成功", "Pushed"),
        "pulled" => ("拉取成功", "Pulled"),
        "up_to_date" => ("远端没有更新", "Remote is up to date"),
        "remote_newer" => ("远端有更新，请先拉取", "Remote is newer. Pull first."),
        "conflict" => (
            "版本冲突，请检查远端内容",
            "Version conflict. Check the remote vault.",
        ),
        "reconfirm" => (
            "本地数据已变化，请重新确认",
            "Local vault changed. Confirm again.",
        ),
        "empty_local" => ("已阻止空库覆盖远端", "Empty vault overwrite blocked"),
        "no_token" => ("请先保存令牌", "Save a token first"),
        "unauthorized" => ("验证失败，请检查令牌权限", "Check token permissions"),
        "unbound" => ("请先绑定 Gist", "Link a Gist first"),
        "invalid_gist_id" => ("Gist ID 格式错误", "Invalid Gist ID"),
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
        "not_found" => ("未找到 Gist", "Gist not found"),
        "pull_failed" | "save_failed" => ("本地保存失败", "Local save failed"),
        "secret_failed" | "secret_mismatch" => ("凭据存储失败", "Credential storage failed"),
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

    #[test]
    fn 统一逻辑尺寸随字号取整并处理自定义与最小下限() {
        let mut settings = Settings::default();
        assert_eq!(minimum_logical_size(&settings), (340, 400));
        assert_eq!(preferred_logical_size(&settings), (340, 560));

        // 字号 130% 与原生最小跟踪尺寸取整一致。
        settings.font_scale = 1.3;
        assert_eq!(minimum_logical_size(&settings), (445, 523));
        assert_eq!(preferred_logical_size(&settings), (445, 732));

        // 已保存的旧分数尺寸按统一规则四舍五入，不把分数带入新路径。
        settings.font_scale = 1.0;
        settings.window_width = 341.33334;
        settings.window_height = 561.33331;
        assert_eq!(preferred_logical_size(&settings), (341, 561));

        // 自定义尺寸低于当前字号下限时按最小尺寸取整。
        settings.window_width = 200.0;
        settings.window_height = 300.0;
        assert_eq!(preferred_logical_size(&settings), (340, 400));
    }

    #[test]
    fn 手动缩放仅在真实变化时持久化且不固化默认尺寸() {
        let mut settings = Settings::default();
        // 未自定义时缩放回默认 340x560 不写入，保留随字号等比。
        assert!(!should_persist_manual_size(&settings, (340, 560)));
        // 与默认不同的手动缩放需要写入。
        assert!(should_persist_manual_size(&settings, (341, 560)));
        assert!(should_persist_manual_size(&settings, (340, 561)));

        // 已保存尺寸：相同结果不重复写入，变化后写入。
        settings.window_width = 360.0;
        settings.window_height = 600.0;
        assert!(!should_persist_manual_size(&settings, (360, 600)));
        assert!(should_persist_manual_size(&settings, (361, 600)));
        // 旧分数尺寸 round 后与当前一致时同样避免重复持久化。
        settings.window_width = 360.4;
        settings.window_height = 600.4;
        assert!(!should_persist_manual_size(&settings, (360, 600)));
        assert!(!should_persist_manual_size(&settings, (0, 0)));
    }
}
