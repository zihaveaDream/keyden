//! 扫描结果核对：原索引与提交顺序分离，多项列表只绘制可见区。
use super::*;
use crate::services::draft::Draft;
use crate::ui::controls::input::Input;
use crate::ui::theme::{source_color, success_color};
use crate::ui::token_row::avatar;

/// 只持有当前行的可编辑元数据。密钥和验证器链接不进入预览控件。
pub(super) struct Metadata {
    pub(super) index: usize,
    pub(super) inputs: [Entity<Input>; 3],
    _subscriptions: Vec<Subscription>,
}

fn source_label(source: &str, zh: bool) -> &'static str {
    match (source, zh) {
        ("migration", true) => "Google 迁移",
        ("migration", false) => "Google migration",
        ("otpauth", true) => "验证器链接",
        ("otpauth", false) => "Authenticator link",
        ("secret", true) => "手动密钥",
        ("secret", false) => "Manual key",
        (_, true) => "其他",
        (_, false) => "Other",
    }
}

fn selected_label(count: usize, zh: bool) -> String {
    if zh {
        format!("添加所选 {count} 个账户")
    } else if count == 1 {
        "Add 1 selected account".to_owned()
    } else {
        format!("Add {count} selected accounts")
    }
}

fn edit_token(
    token: &Token,
    [issuer, account, label]: [&str; 3],
) -> Result<Token, crate::services::draft::DraftError> {
    let mut draft = Draft::new(Some(token));
    draft.issuer = issuer.to_owned();
    draft.account = account.to_owned();
    draft.label = label.to_owned();
    draft.build()
}

impl AddView {
    /// 初次单条识别直接展开；从逐条添加或跳过返回时继续核对下一个待处理项。
    pub(super) fn advance(&mut self, cx: &mut Context<Self>) {
        let sequential = self.detail.take().is_some();
        self.focus_pending = true;
        self.cursor = self.state.current().unwrap_or_default();
        self.body_scroll = ScrollHandle::new();
        if self.state.phase == Phase::Wizard && (sequential || self.state.entries.len() == 1) {
            self.open_detail(self.cursor, cx);
        } else {
            self.list.scroll_to(gpui::ListOffset {
                item_ix: self.cursor,
                offset_in_item: px(0.),
            });
        }
    }

    fn open_detail(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.state.editable(index) {
            return;
        }
        let token = &self.state.entries[index].token;
        let theme = self.theme;
        let contrast = theme.high_contrast().then_some((theme.text, theme.accent));
        let inputs = [&token.issuer, &token.account, &token.label].map(|text| {
            cx.new(|cx| {
                let mut input = Input::with_value("", text, false, cx);
                input.set_colors(self.dark, contrast);
                input.set_font_size((FONT_SIZE * self.scale).round() as u32);
                input
            })
        });
        let subscriptions = inputs
            .iter()
            .map(|input| cx.observe(input, |_, _, cx| cx.notify()))
            .collect();
        self.detail = Some(Metadata {
            index,
            inputs,
            _subscriptions: subscriptions,
        });
        self.cursor = index;
        self.focus_pending = true;
        self.body_scroll = ScrollHandle::new();
        self.error = None;
        cx.notify();
    }

    pub(super) fn save_metadata(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(detail) = &self.detail else {
            return true;
        };
        if !self.state.editable(detail.index)
            || detail.inputs.iter().any(|i| i.read(cx).composing())
        {
            return false;
        }
        let values = detail.inputs.each_ref().map(|input| input.read(cx).text());
        let token = &mut self.state.entries[detail.index].token;
        match edit_token(token, values) {
            Ok(updated) => {
                *token = updated;
                true
            }
            Err(_) => {
                self.error = Some(self.text(
                    "账户参数无效，请返回修正原文",
                    "Invalid parameters. Go back and correct the input",
                ));
                cx.notify();
                false
            }
        }
    }

    pub(super) fn return_to_review(&mut self, cx: &mut Context<Self>) {
        if self.save_metadata(cx) {
            self.detail = None;
            self.focus_pending = true;
            self.list.scroll_to_reveal_item(self.cursor);
            self.error = None;
            cx.notify();
        }
    }

    /// 虚拟列表共用一个焦点，方向键遍历可操作行；禁用项及已处理项不进入键盘顺序。
    pub(super) fn review_key(&mut self, key: &str, held: bool, cx: &mut Context<Self>) {
        if !self.state.editable(self.cursor) {
            return;
        }
        match key {
            "up" | "down" | "home" | "end" => {
                let pending = &self.state.pending;
                let pos = pending.partition_point(|&i| i < self.cursor);
                let next = match key {
                    "up" => pos.saturating_sub(1),
                    "down" => (pos + 1).min(pending.len() - 1),
                    "home" => 0,
                    _ => pending.len() - 1,
                };
                self.cursor = pending[next];
                self.list.scroll_to_reveal_item(self.cursor);
            }
            "space" if !held => self.state.toggle(self.cursor),
            "enter" if !held => self.open_detail(self.cursor, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn badge(&self, source: &str) -> Div {
        let color = if self.theme.high_contrast() {
            self.theme.text
        } else {
            source_color(self.dark)
        };
        div()
            .flex_none()
            .rounded(px(8.))
            .px(px(6.))
            .bg(rgba(self.theme.input))
            .text_color(rgba(color))
            .text_size(px(11. * self.scale))
            .child(source_label(source, self.zh))
    }

    fn row_status(&self, index: usize) -> (String, u32) {
        let entry = &self.state.entries[index];
        let normal = self.hint_color();
        if let Some(first) = entry.duplicate_of {
            let reference = first + 1;
            let suffix = if entry.in_vault {
                self.text(" · 库内", " · Vault")
            } else {
                ""
            };
            let text = if self.zh {
                format!("同批重复 #{reference}{suffix}")
            } else {
                format!("Duplicate #{reference}{suffix}")
            };
            (text, normal)
        } else if entry.in_vault || self.state.duplicates.contains(&index) {
            (self.text("库内已有", "In vault").into(), normal)
        } else if self.state.added.contains(&index) {
            (
                self.text("已添加", "Added").into(),
                success_color(self.dark),
            )
        } else if self.state.skipped.contains(&index) {
            (self.text("已跳过", "Skipped").into(), normal)
        } else if self.state.failed.contains(&index) {
            (
                self.text("添加失败", "Failed").into(),
                danger_color(self.dark),
            )
        } else {
            (self.text("编辑", "Edit").into(), self.theme.accent)
        }
    }

    fn render_row(&self, index: usize, window: &Window, cx: &mut Context<Self>) -> Div {
        let entry = &self.state.entries[index];
        let token = &entry.token;
        let theme = self.theme;
        let contrast = theme.high_contrast();
        let editable = self.state.editable(index);
        let selected = editable && self.cursor == index && self.list_focus.is_focused(window);
        let (status, color) = self.row_status(index);
        let issuer = clean_field(&token.issuer);
        let title = if issuer.is_empty() {
            format!("{} {}", self.text("账户", "Account"), index + 1)
        } else {
            format!("{}. {}", index + 1, issuer)
        };
        let identity = [&token.label, &token.account]
            .into_iter()
            .map(|s| clean_field(s))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let check = div()
            .id(("add-check", index))
            .flex_none()
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .when(editable, |control| {
                control
                    .cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.state.editable(index) {
                            this.state.toggle(index);
                            this.cursor = index;
                            window.focus(&this.list_focus, cx);
                            cx.notify();
                        }
                    }))
            })
            .child(
                div()
                    .size(px(18. * self.scale))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgba(if editable {
                        theme.accent
                    } else {
                        self.hint_color()
                    }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(ICON_FONT_FAMILY)
                    .text_size(px(11. * self.scale))
                    .when(entry.checked, |check| {
                        check
                            .bg(rgba(filled_accent(theme, self.dark)))
                            .text_color(rgba(if contrast { theme.card } else { 0xffff_ffff }))
                            .child("\u{e73e}")
                    })
                    .when(!editable && !entry.checked, |check| {
                        check.text_color(rgba(self.hint_color())).child("\u{e738}")
                    }),
            );
        let identity_area = div()
            .id(("add-review", index))
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(3.))
            .when(editable, |item| {
                item.cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(move |this, _, _, cx| this.open_detail(index, cx)))
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(GAP))
                    .child(avatar(
                        &token.issuer,
                        &token.display_name(),
                        32. * self.scale,
                        theme,
                        self.dark,
                        contrast,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .font_weight(FontWeight::BOLD)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_size(px(HINT_SIZE * self.scale))
                                    .text_color(rgba(self.hint_color()))
                                    .child(if identity.is_empty() {
                                        if editable {
                                            self.text("补充服务商与账户", "Add issuer and account")
                                                .to_owned()
                                        } else {
                                            self.text("未填写账户", "No account name").to_owned()
                                        }
                                    } else {
                                        identity
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(4.))
                    .child(self.badge(&entry.source))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .whitespace_normal()
                            .text_size(px(11. * self.scale))
                            .text_color(rgba(if contrast { theme.text } else { color }))
                            .when(editable, |item| {
                                item.child(glyph("\u{e70f}", 11. * self.scale))
                            })
                            .child(status),
                    ),
            );
        div().w_full().pb(px(GAP)).child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .pl(px(4.))
                .pr(px(8.))
                .py(px(GAP))
                .rounded(px(INSET))
                .bg(rgba(if selected && !contrast {
                    mix(theme.card, theme.accent, 0.06)
                } else {
                    theme.card
                }))
                .border_2()
                .border_color(rgba(if selected {
                    theme.accent
                } else if contrast {
                    theme.text
                } else {
                    0
                }))
                .child(check)
                .child(identity_area),
        )
    }

    fn review_stats(&self, labels: &Labels) -> Div {
        let theme = self.theme;
        let contrast = theme.high_contrast();
        let normal = theme.text;
        let warning = if contrast {
            normal
        } else {
            danger_color(self.dark)
        };
        let state = &self.state;
        let counts = state.counts();
        let stats = if state.phase == Phase::Done {
            [
                (labels.added, counts.added, success_color(self.dark)),
                (labels.skipped, counts.skipped, normal),
                (labels.duplicate, counts.duplicate, normal),
                (
                    labels.failed,
                    counts.failed - state.failed_lines.len(),
                    warning,
                ),
            ]
        } else {
            [
                (
                    self.text("识别账户", "Accounts"),
                    state.entries.len(),
                    normal,
                ),
                (
                    self.text("可添加", "Available"),
                    state.pending.len(),
                    theme.accent,
                ),
                (
                    self.text("重复", "Duplicates"),
                    state.duplicates.len(),
                    normal,
                ),
                (
                    self.text("失败行", "Bad lines"),
                    state.failed_lines.len(),
                    warning,
                ),
            ]
        };
        let mut strip = div()
            .flex_none()
            .w_full()
            .rounded(px(INSET))
            .bg(rgba(theme.card))
            .when(contrast, |s| s.border_1().border_color(rgba(normal)))
            .py(px(10. * self.scale))
            .flex()
            .items_center();
        for (i, (label, count, color)) in stats.into_iter().enumerate() {
            if i > 0 {
                strip = strip.child(div().w(px(1.)).h(px(28. * self.scale)).bg(rgba(
                    if contrast {
                        normal
                    } else {
                        track_color(self.dark)
                    },
                )));
            }
            strip = strip.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(18. * self.scale))
                            .line_height(px(24. * self.scale))
                            .text_color(rgba(if contrast || count == 0 {
                                normal
                            } else {
                                color
                            }))
                            .child(count.to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(11. * self.scale))
                            .line_height(px(16. * self.scale))
                            .text_color(rgba(self.hint_color()))
                            .child(label),
                    ),
            );
        }
        strip
    }

    fn render_failed_lines(&self) -> Stateful<Div> {
        let contrast = self.theme.high_contrast();
        div()
            .id("add-invalid-lines")
            .w_full()
            .flex_none()
            .max_h(px(52. * self.scale))
            .px(px(INSET))
            .py(px(GAP))
            .rounded(px(GAP))
            .bg(rgba(if contrast {
                self.theme.card
            } else {
                crate::ui::theme::danger_zone_bg_color(self.dark)
            }))
            .when(contrast, |s| {
                s.border_1().border_color(rgba(self.theme.text))
            })
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .gap(px(GAP))
                    .child(
                        glyph("\u{e7ba}", 14. * self.scale).text_color(rgba(if contrast {
                            self.theme.text
                        } else {
                            danger_color(self.dark)
                        })),
                    )
                    .child(div().flex_1().min_w_0().child(
                        self.note(failed_lines_text(&self.state.failed_lines, self.zh), true),
                    )),
            )
    }

    pub(super) fn render_review(
        &self,
        labels: &Labels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let done = self.state.phase == Phase::Done;
        let checked = self.state.checked_count();
        let all = checked == self.state.pending.len();
        let busy = self.is_busy();
        let invalid = !self.state.failed_lines.is_empty();
        let mut top = div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .px(px(INSET))
            .pb(px(4.))
            .gap(px(GAP))
            .child(self.review_stats(labels));
        if invalid {
            top = top.child(self.render_failed_lines());
        }
        if !done {
            let mut actions = div()
                .flex_none()
                .w_full()
                .flex()
                .gap(px(GAP))
                .child(self.button(
                    "add-select-all",
                    if all {
                        self.text("取消全选", "Deselect all")
                    } else {
                        self.text("全选", "Select all")
                    },
                    false,
                    busy,
                    cx,
                    |this, cx| {
                        this.state.select_all();
                        cx.notify();
                    },
                ));
            if !all && checked > 0 {
                actions = actions.child(self.button(
                    "add-all",
                    labels.add_all,
                    false,
                    busy,
                    cx,
                    |this, cx| {
                        this.state.select_all();
                        this.submit(cx);
                    },
                ));
            }
            if invalid {
                actions = actions.child(div().flex_1()).child(self.button(
                    "add-correct",
                    if self.paste.read(cx).text().trim().is_empty() {
                        labels.repaste
                    } else {
                        self.text("修正原文", "Correct input")
                    },
                    false,
                    busy,
                    cx,
                    Self::repaste,
                ));
            }
            top = top.child(actions);
        }
        let mut body = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(top);
        if !self.state.entries.is_empty() {
            let view = cx.entity();
            let rows = gpui::list(self.list.clone(), move |index, window, cx| {
                view.update(cx, |this, cx| this.render_row(index, window, cx).into_any())
            })
            .flex_1()
            .min_w_0()
            .h_full();
            let scrollbar = crate::ui::scrollbar::scrollbar(
                &self.list,
                self.theme,
                self.dark,
                self.theme.high_contrast(),
                window,
                cx,
            );
            body = body.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pl(px(INSET))
                    .pr(px(4.))
                    .gap(px(2.))
                    .flex()
                    .when(!done && !busy, |list| {
                        list.track_focus(&self.list_focus).tab_index(0)
                    })
                    .child(rows)
                    .child(scrollbar),
            );
        } else {
            body = body.child(div().flex_1());
        }
        let mut footer = Self::footer();
        if let Some(error) = self.error {
            footer = footer.child(self.note(error, true));
        }
        if done {
            if !self.state.failed.is_empty() {
                footer = footer.child(
                    self.button(
                        "add-retry",
                        self.text("重试失败项", "Retry failed accounts"),
                        false,
                        false,
                        cx,
                        |this, cx| {
                            this.state.retry_failed();
                            this.advance(cx);
                            cx.notify();
                        },
                    )
                    .w_full(),
                );
            }
            if self.state.can_repaste() || invalid {
                footer = footer.child(
                    self.button(
                        "add-repaste",
                        labels.repaste,
                        false,
                        false,
                        cx,
                        Self::repaste,
                    )
                    .w_full(),
                );
            }
            footer = footer.child(
                self.button("add-done", labels.done, true, false, cx, Self::request_back)
                    .track_focus(&self.done_focus)
                    .w_full(),
            );
        } else {
            let text = if busy {
                labels.saving.to_owned()
            } else {
                selected_label(checked, self.zh)
            };
            footer = footer.child(
                self.button(
                    "add-selected",
                    text,
                    true,
                    busy || checked == 0,
                    cx,
                    Self::submit,
                )
                .w_full(),
            );
        }
        body.child(footer)
    }

    pub(super) fn render_detail(
        &self,
        labels: &Labels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let detail = self.detail.as_ref().expect("核对详情未初始化");
        let entry = &self.state.entries[detail.index];
        let theme = self.theme;
        let contrast = theme.high_contrast();
        let busy = self.is_busy();
        let [issuer, account, label] = detail.inputs.each_ref().map(|field| field.read(cx).text());
        let fallback = if !label.is_empty() {
            label
        } else if !account.is_empty() {
            account
        } else {
            "Unknown"
        };
        let caption = if self.state.entries.len() == 1 {
            let bad = self.state.failed_lines.len();
            if self.zh {
                format!("识别 1 个账户 · 可添加 1\n重复 0 · 失败行 {bad}")
            } else {
                format!("1 account · 1 available\n0 duplicates · {bad} bad lines")
            }
        } else {
            let (_, total) = self.state.progress().unwrap_or_default();
            if self.zh {
                format!(
                    "第 {} 项 · 待处理 {} / {total}",
                    detail.index + 1,
                    self.state.pending.len()
                )
            } else {
                format!(
                    "#{} · {} of {total} left",
                    detail.index + 1,
                    self.state.pending.len()
                )
            }
        };
        let mut body = self.body_container("add-detail").child(
            div()
                .flex_none()
                .w_full()
                .flex()
                .items_center()
                .gap(px(GAP))
                .child(avatar(
                    issuer,
                    fallback,
                    32. * self.scale,
                    theme,
                    self.dark,
                    contrast,
                ))
                .child(div().min_w_0().flex_1().child(self.note(caption, false)))
                .child(self.badge(&entry.source)),
        );
        for (name, field) in [
            self.text("服务商", "Issuer"),
            self.text("账户", "Account"),
            self.text("标签", "Label"),
        ]
        .into_iter()
        .zip(&detail.inputs)
        {
            let border = if field.read(cx).focus_handle(cx).is_focused(window) {
                theme.accent
            } else if contrast {
                theme.text
            } else {
                button_border_color(self.dark)
            };
            body = body.child(
                self.card(GAP, 4.).child(self.note(name, false)).child(
                    div()
                        .h(px((36. * self.scale).max(32.)))
                        .w_full()
                        .flex()
                        .items_center()
                        .px(px(GAP))
                        .rounded(px(10.))
                        .bg(rgba(theme.input))
                        .border_1()
                        .border_color(rgba(border))
                        .when(!busy, |control| control.child(field.clone()))
                        .when(busy, |control| {
                            control.child(div().truncate().child(field.read(cx).text().to_owned()))
                        }),
                ),
            );
        }
        if !self.state.failed_lines.is_empty() {
            body = body.child(self.render_failed_lines());
        }
        let mut footer = Self::footer();
        if let Some(error) = self.error {
            footer = footer.child(self.note(error, true));
        }
        let mut actions = div()
            .flex()
            .items_center()
            .gap(px(GAP))
            .justify_end()
            .child(self.button("add-skip", labels.skip, false, busy, cx, Self::skip));
        if self.state.entries.len() > 1 {
            actions = actions.child(self.button(
                "add-keep",
                self.text("保留修改", "Keep edits"),
                false,
                busy,
                cx,
                Self::return_to_review,
            ));
        }
        actions = actions.child(self.button(
            "add-one",
            if busy { labels.saving } else { labels.add },
            true,
            busy,
            cx,
            Self::submit,
        ));
        footer = footer.child(actions);
        div()
            .flex_1()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(body)
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrated_account_can_be_named_without_changing_credentials_or_id() {
        let token = Token::new("", "", "", &keyden_core::base32::encode(b"metadata-test"));
        let edited = edit_token(&token, ["Service", "person@example.com", "Work"]).unwrap();
        assert_eq!(edited.issuer, "Service");
        assert_eq!(edited.account, "person@example.com");
        assert_eq!(edited.label, "Work");
        assert!(edited.secret == token.secret && edited.id == token.id);
        let mut invalid = token;
        invalid.period = 0;
        assert!(edit_token(&invalid, ["", "", ""]).is_err());
    }

    #[test]
    fn labels_distinguish_source_from_original_input() {
        assert_eq!(source_label("migration", true), "Google 迁移");
        assert_eq!(source_label("otpauth", true), "验证器链接");
        assert_eq!(source_label("secret", true), "手动密钥");
        assert_eq!(source_label("untrusted text", false), "Other");
        assert_eq!(selected_label(10, true), "添加所选 10 个账户");
        assert_eq!(selected_label(1, false), "Add 1 selected account");
    }
}
