//! 列表选择按 ID 保存；投影内位置只用于上下移动和目标消失时的就近选择。
use super::*;
use gpui::{FocusHandle, ListOffset};

struct Selection {
    id: String,
    row: usize,
}

struct Anchor {
    id: String,
    y: f32,
}

#[derive(Default)]
pub(super) struct Navigation {
    selected: Option<Selection>,
    anchor: Option<Anchor>,
    last_view: Option<(ListOffset, f32)>,
    pub return_focus: Option<FocusHandle>,
    pub added: HashSet<String>,
    pub edited: Option<String>,
    pub highlight: Option<Task<()>>,
    pub detail: Option<Task<()>>,
    pub hint: Option<Task<()>>,
}

fn index_at(items: &[Item], row: usize) -> Option<usize> {
    match items.get(row)? {
        Item::Account(index) => Some(*index),
        Item::Header { .. } => None,
    }
}

fn nearest(items: &[Item], old: usize) -> Option<usize> {
    items
        .iter()
        .enumerate()
        .filter_map(|(row, item)| matches!(item, Item::Account(_)).then_some(row))
        .min_by_key(|&row| (row.abs_diff(old), row < old))
}

fn step(items: &[Item], row: usize, up: bool) -> usize {
    let next = if up {
        (0..row).rev().find(|&i| index_at(items, i).is_some())
    } else {
        (row + 1..items.len()).find(|&i| index_at(items, i).is_some())
    };
    next.unwrap_or(row)
}

/// 新增或编辑后的定位保留紧邻的服务商标题，避免只露出省略服务商的账户行。
fn saved_row_start(items: &[Item], row: usize) -> usize {
    row.checked_sub(1)
        .filter(|&i| matches!(items.get(i), Some(Item::Header { .. })))
        .unwrap_or(row)
}

/// 只扫描可见段；选中行仍有一部分可见时不抢走用户的选择。
fn visible_selection(
    items: &[Item],
    current: Option<usize>,
    top: ListOffset,
    viewport: f32,
    account_height: f32,
    height: impl Fn(usize) -> f32,
) -> Option<usize> {
    let mut nearest_full = None;
    let mut y = -top.offset_in_item.as_f32();
    for i in top.item_ix..items.len() {
        if y >= viewport {
            break;
        }
        if index_at(items, i).is_some() {
            let bottom = y + account_height;
            if current == Some(i) && bottom > 0. {
                return current;
            }
            if y >= 0. && bottom <= viewport {
                let target = current.unwrap_or(top.item_ix);
                if nearest_full.is_none_or(|old: usize| old.abs_diff(target) > i.abs_diff(target)) {
                    nearest_full = Some(i);
                }
            }
        }
        y += height(i);
    }
    nearest_full
}

impl Navigation {
    pub fn initial(accounts: &Accounts, items: &[Item]) -> Self {
        let selected = items.iter().enumerate().find_map(|(row, _)| {
            let id = accounts.id(index_at(items, row)?)?;
            Some(Selection {
                id: id.to_owned(),
                row,
            })
        });
        Self {
            selected,
            ..Self::default()
        }
    }

    pub fn row(&self) -> Option<usize> {
        self.selected.as_ref().map(|s| s.row)
    }

    pub fn id(&self) -> Option<&str> {
        self.selected.as_ref().map(|s| s.id.as_str())
    }
}

impl Panel {
    pub(super) fn sync_query(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.query == text {
            return;
        }
        self.query.clear();
        self.query.push_str(text);
        self.search_collapsed.clear();
        self.projection_revision = None;
        self.nav.selected = None;
        self.nav.anchor = None;
        self.nav.detail = None;
        self.nav.highlight = None;
        self.cancel_wait();
        self.nav.hint = search_active(text).then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let _ = this.update(cx, |panel, cx| {
                    panel.nav.hint = None;
                    cx.notify();
                });
            })
        });
        cx.notify();
    }

    pub(super) fn select_row(&mut self, row: Option<usize>) {
        if row == self.nav.row()
            && self.nav.id()
                == row
                    .and_then(|i| index_at(&self.items, i))
                    .and_then(|i| self.accounts.id(i))
        {
            return;
        }
        let next = row.and_then(|row| {
            let id = self.accounts.id(index_at(&self.items, row)?)?.to_owned();
            Some(Selection { id, row })
        });
        if next.as_ref().map(|s| s.id.as_str()) != self.nav.id() {
            self.cancel_wait();
            self.nav.detail = None;
            self.nav.highlight = None;
        }
        self.nav.selected = next;
    }

    fn row_of(&self, id: &str) -> Option<usize> {
        let index = self.accounts.index_by_id(id)?;
        self.items
            .iter()
            .position(|item| matches!(item,Item::Account(i) if *i == index))
    }

    pub(super) fn reset_top(&mut self) {
        self.nav.anchor = None;
        self.nav.return_focus = None;
        self.nav.selected = None;
        if self.projection_revision == Some(self.accounts.revision()) {
            self.select_row(
                self.items
                    .iter()
                    .position(|item| matches!(item, Item::Account(_))),
            );
        }
        self.scroll_to(ListOffset::default());
    }

    pub(super) fn remap_selection(&mut self, previous_top: ListOffset) {
        let old = self.nav.row();
        let row = self
            .nav
            .id()
            .and_then(|id| self.row_of(id))
            .or_else(|| match old {
                Some(row) => nearest(&self.items, row),
                None => self
                    .items
                    .iter()
                    .position(|item| matches!(item, Item::Account(_))),
            });
        self.select_row(row);
        if old.is_some() && !self.items.is_empty() {
            let row = previous_top.item_ix.min(self.items.len() - 1);
            self.scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: previous_top
                    .offset_in_item
                    .min(px(self.height_at(row) - 1.)),
            });
            if self.nav.anchor.is_none() {
                self.reveal_selected();
            }
        } else {
            self.scroll_to(ListOffset::default());
            if row.is_some_and(|i| i > 1) {
                self.reveal_selected();
            }
        }
    }

    pub(super) fn move_selection(&mut self, up: bool, cx: &mut Context<Self>) {
        let next = if let Some(row) = self.nav.row() {
            Some(step(&self.items, row, up))
        } else {
            // 视口中只有折叠标题时，从当前滚动位置继续向指定方向查找。
            let first = self
                .list_state
                .logical_scroll_top()
                .item_ix
                .min(self.items.len());
            if up {
                (0..first)
                    .rev()
                    .find(|&i| index_at(&self.items, i).is_some())
            } else {
                (first..self.items.len()).find(|&i| index_at(&self.items, i).is_some())
            }
        };
        let Some(next) = next else {
            return;
        };
        self.select_row(Some(next));
        self.reveal_selected();
        self.show_detail(cx);
    }

    pub(super) fn show_detail(&mut self, cx: &mut Context<Self>) {
        self.nav.detail = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1800))
                .await;
            let _ = this.update(cx, |panel, cx| {
                panel.nav.detail = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn account_height(&self) -> f32 {
        token_row::row_height(self.font_size() as f32, self.compact)
    }

    fn height_at(&self, row: usize) -> f32 {
        let height = if index_at(&self.items, row).is_some() {
            self.account_height()
        } else {
            layout::GROUP_HEADER_HEIGHT
        };
        height
            + bottom_gap_px(
                item_bottom_gap(&self.items, &self.placements, row),
                self.compact,
            )
    }

    fn scroll_to(&mut self, top: ListOffset) {
        self.list_state.scroll_to(top);
        self.nav.last_view = None;
    }

    // 从目标向上只遍历一个视口。异高标题和组间距不依赖 GPUI 的未测量高度估计。
    fn position_at(&mut self, row: usize, y: f32) {
        let mut i = row;
        let mut distance = y.max(1. - self.account_height());
        while distance > 0. && i > 0 {
            i -= 1;
            distance -= self.height_at(i);
        }
        self.scroll_to(ListOffset {
            item_ix: i,
            offset_in_item: px((-distance).max(0.)),
        });
    }

    pub(super) fn reveal_selected(&mut self) {
        let Some(row) = self.nav.row() else { return };
        let top = self.list_state.logical_scroll_top();
        let viewport = self.list_state.viewport_bounds().size.height.as_f32();
        if row < top.item_ix || (row == top.item_ix && top.offset_in_item > px(0.)) {
            self.position_at(row, 0.);
        } else if viewport > 0. {
            let mut y = -top.offset_in_item.as_f32();
            for i in top.item_ix..row {
                y += self.height_at(i);
                if y >= viewport {
                    break;
                }
            }
            if y + self.account_height() > viewport {
                self.position_at(row, viewport - self.account_height());
            }
        } else if row > 1 {
            self.position_at(row, 0.);
        }
    }

    /// 滚轮和自绘滚动条共用实际逻辑偏移；只在完全离屏时改变键盘目标。
    pub(super) fn sync_scroll(&mut self, window: &Window) {
        let viewport =
            window.viewport_size().height.as_f32() - HEADER_HEIGHT - footer::FOOTER_HEIGHT - 2.;
        let mut top = self.list_state.logical_scroll_top();
        if self.nav.last_view == Some((top, viewport)) || viewport <= 0. {
            return;
        }
        if top.item_ix == self.items.len() && !self.items.is_empty() {
            // GPUI 的 scroll_to_end 先发出末尾哨兵，下一次布局才回填实际首行。
            let mut y = viewport;
            while top.item_ix > 0 && y > 0. {
                top.item_ix -= 1;
                y -= self.height_at(top.item_ix);
            }
            top.offset_in_item = px((-y).max(0.));
        }
        self.nav.last_view = Some((top, viewport));
        let row = visible_selection(
            &self.items,
            self.nav.row(),
            top,
            viewport,
            self.account_height(),
            |i| self.height_at(i),
        );
        self.select_row(row);
    }

    /// 列表绘制时 GPUI 持有 ListState 的可变借用。只用本帧已记录的视口决定提示方向。
    pub(super) fn detail_above(&self, row: usize) -> bool {
        let Some((top, viewport)) = self.nav.last_view else {
            return false;
        };
        let y = (top.item_ix..row).map(|i| self.height_at(i)).sum::<f32>()
            - top.offset_in_item.as_f32();
        y > viewport * 0.5
    }

    pub(super) fn remember_position(&mut self) {
        let top = self.list_state.logical_scroll_top();
        let mut y = -top.offset_in_item.as_f32();
        self.nav.anchor = None;
        for row in top.item_ix..self.items.len() {
            if let Some(id) = index_at(&self.items, row).and_then(|i| self.accounts.id(i)) {
                if y + self.account_height() > 0. {
                    self.nav.anchor = Some(Anchor {
                        id: id.to_owned(),
                        y,
                    });
                    break;
                }
            }
            y += self.height_at(row);
        }
    }

    pub(super) fn restore_position(&mut self) {
        if let Some(anchor) = self.nav.anchor.take() {
            if let Some(row) = self.row_of(&anchor.id) {
                self.position_at(row, anchor.y);
            } else {
                self.reveal_selected();
            }
        }
    }

    /// 编辑、手动创建或多次提交的批次只在回到列表时消费一次。
    pub(super) fn locate_saved(&mut self, cx: &mut Context<Self>) {
        if self.nav.edited.is_none() && self.nav.added.is_empty() {
            return;
        }
        let edited = self.nav.edited.take();
        let added = std::mem::take(&mut self.nav.added);
        let wanted = |id: &str| edited.as_deref() == Some(id) || added.contains(id);
        let mut target = self.items.iter().enumerate().position(|(i, _)| {
            index_at(&self.items, i)
                .and_then(|ix| self.accounts.id(ix))
                .is_some_and(wanted)
        });
        // 若唯一的匹配项在折叠组，展开对应组，搜索时只更新临时集合。
        if target.is_none() {
            let all = self.accounts.project_sorted(
                &self.query,
                self.grouped,
                &HashSet::new(),
                self.by_name,
            );
            let mut key = None;
            for item in all {
                match item {
                    Item::Header { key: k, .. } => key = Some(k),
                    Item::Account(i) if self.accounts.id(i).is_some_and(wanted) => {
                        if let Some(k) = key {
                            self.toggle_group(&k, cx);
                            target = self
                                .items
                                .iter()
                                .position(|item| matches!(item,Item::Account(v) if *v==i));
                        }
                        break;
                    }
                    _ => {}
                }
            }
        }
        if let Some(row) = target {
            self.nav.return_focus = None;
            self.select_row(Some(row));
            self.reveal_selected();
            let start = saved_row_start(&self.items, row);
            let top = self.list_state.logical_scroll_top();
            if start < row
                && (top.item_ix > start || top.item_ix == start && top.offset_in_item > px(0.))
            {
                self.position_at(start, 0.);
            }
            self.nav.highlight = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(1250))
                    .await;
                let _ = this.update(cx, |panel, cx| {
                    panel.nav.highlight = None;
                    cx.notify();
                });
            }));
        } else if search_active(&self.query) {
            self.show_feedback(
                if edited.is_some() {
                    "已保存，清除搜索后查看"
                } else {
                    "已添加，清除搜索后查看"
                },
                ToastKind::Info,
                cx,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_scroll_keeps_partial_row_and_never_copies_a_hidden_account() {
        let h = Item::Header {
            key: "group".into(),
            title: "group".into(),
            count: 1,
        };
        let items = [
            Item::Account(0),
            h.clone(),
            h,
            Item::Account(1),
            Item::Account(2),
        ];
        let select = |current, first, offset, vp| {
            visible_selection(
                &items,
                current,
                ListOffset {
                    item_ix: first,
                    offset_in_item: px(offset),
                },
                vp,
                68.,
                |i| {
                    if index_at(&items, i).is_some() {
                        68.
                    } else {
                        32.
                    }
                },
            )
        };
        assert_eq!(select(Some(0), 0, 67., 136.), Some(0));
        assert_eq!(select(Some(0), 1, 0., 64.), None);
        assert_eq!(select(None, 1, 0., 132.), Some(3));
        assert_eq!(select(Some(0), 1, 0., 200.), Some(3));
        assert_eq!(select(Some(4), 0, 0., 200.), Some(3));
        assert_eq!(select(Some(4), 0, 0., 120.), Some(0));
    }

    #[test]
    fn keyboard_skips_headers_keeps_edges_and_prefers_next_on_tie() {
        let header = Item::Header {
            key: "group".into(),
            title: "group".into(),
            count: 1,
        };
        let items = [
            header.clone(),
            Item::Account(2),
            header.clone(),
            header.clone(),
            Item::Account(0),
        ];
        assert_eq!(step(&items, 1, true), 1);
        assert_eq!(step(&items, 1, false), 4);
        assert_eq!(step(&items, 4, true), 1);
        assert_eq!(step(&items, 4, false), 4);
        assert_eq!(saved_row_start(&items, 4), 3);
        assert_eq!(saved_row_start(&[Item::Account(0), Item::Account(1)], 1), 1);
        assert_eq!(saved_row_start(&[Item::Account(0)], 0), 0);
        assert_eq!(nearest(&items, 3), Some(4));
        assert_eq!(
            nearest(&[Item::Account(0), header.clone(), Item::Account(1)], 1),
            Some(2)
        );
        assert_eq!(nearest(&[header], 0), None);
        assert_eq!(nearest(&[], 5), None);
    }
}
