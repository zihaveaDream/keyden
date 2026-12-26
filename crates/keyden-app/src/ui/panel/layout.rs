//! 面板列表的纯布局推导：真实投影邻项分组、首尾圆角与底栏/分组间距、行次要文案。
//! 全部只读取投影与快照派生的只读元数据，不访问 GPUI 窗口或时钟。

use std::cell::OnceCell;
use std::rc::Rc;

use crate::services::accounts::Item;
use crate::ui::token_row::Presentation;

/// 分组标题高度（逻辑像素）。
pub(super) const GROUP_HEADER_HEIGHT: f32 = 32.;
/// 组与组之间的垂直留白。
pub(super) const GROUP_GAP: f32 = 12.;
/// 列表末尾的底部留白。
pub(super) const LIST_BOTTOM_PAD: f32 = 8.;
/// 列表水平内边距。
pub(super) const LIST_PADDING_X: f32 = 12.;

/// 置顶分组在投影中的固定键。
pub(super) const PINNED_KEY: &str = "__pinned__";

/// 账户行所属的投影上下文：普通服务商分组或跨来源（平铺/置顶）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowKind {
    /// 位于普通服务商分组标题之后；行内不再重复服务商标题。
    ProviderHeader { header_index: usize },
    /// 平铺列表、置顶组或其他缺少普通组头的来源；行内需保留可辨识来源。
    CrossSource,
}

/// 单个投影项的位置信息；None 表示该项是分组标题。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RowPlacement {
    pub kind: RowKind,
    pub first: bool,
    pub last: bool,
    /// 该连续段是否为账户置顶行，用于区分平铺置顶段与普通段。
    pub pinned: bool,
}

/// 投影项之后的垂直间距类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BottomGap {
    /// 同一连续组内部，无额外间距。
    None,
    /// 当前组结束，与下一组之间留白。
    Group,
    /// 列表最后一项。
    ListEnd,
}

/// 根据真实投影的相邻项计算每个账户行的分组上下文与首尾。
///
/// 只依据投影中相邻的 Account 连续段判断，不参考视口可见范围，因此滚出视口的
/// 中间行仍保持直边；Header 只在紧邻账户段时提供分组来源。
pub(super) fn row_placements(
    items: &[Item],
    is_pinned: impl Fn(usize) -> bool,
) -> Vec<Option<RowPlacement>> {
    let mut placements = vec![None; items.len()];
    let mut index = 0usize;
    while index < items.len() {
        match &items[index] {
            Item::Header { .. } => {
                index += 1;
            }
            Item::Account(account_index) => {
                let kind = match index
                    .checked_sub(1)
                    .and_then(|previous| items.get(previous))
                {
                    Some(Item::Header { key, .. }) if key != PINNED_KEY => {
                        RowKind::ProviderHeader {
                            header_index: index - 1,
                        }
                    }
                    _ => RowKind::CrossSource,
                };
                let segment_pinned = is_pinned(*account_index);
                let start = index;
                // 连续账户段按置顶状态再分段：平铺列表中的置顶行与普通行是两个独立底面。
                loop {
                    index += 1;
                    match items.get(index) {
                        Some(Item::Account(next_index))
                            if is_pinned(*next_index) == segment_pinned =>
                        {
                            continue;
                        }
                        _ => break,
                    }
                }
                let end = index;
                for (offset, slot) in placements[start..end].iter_mut().enumerate() {
                    *slot = Some(RowPlacement {
                        kind,
                        first: offset == 0,
                        last: start + offset + 1 == end,
                        pinned: segment_pinned,
                    });
                }
            }
        }
    }
    placements
}

/// 投影项之后的间距：同一连续段内紧贴，遇标题、分段结束或列表末尾时留出组间距。
pub(super) fn item_bottom_gap(
    items: &[Item],
    placements: &[Option<RowPlacement>],
    index: usize,
) -> BottomGap {
    match items.get(index + 1) {
        None => BottomGap::ListEnd,
        Some(Item::Header { .. }) => BottomGap::Group,
        Some(Item::Account(_)) => {
            if let Some(current) = placements.get(index).and_then(|slot| slot.as_ref()) {
                if current.last {
                    return BottomGap::Group;
                }
                return BottomGap::None;
            }
            // 当前是标题：普通组头紧跟其账户；折叠的置顶组头与后面的平铺普通行分开。
            match items.get(index) {
                Some(Item::Header { key, .. })
                    if key == PINNED_KEY && !placements_pinned(placements, index + 1) =>
                {
                    BottomGap::Group
                }
                Some(Item::Header { .. }) => BottomGap::None,
                _ => BottomGap::None,
            }
        }
    }
}

fn placements_pinned(placements: &[Option<RowPlacement>], row_index: usize) -> bool {
    placements
        .get(row_index)
        .and_then(|slot| slot.as_ref())
        .is_some_and(|placement| placement.pinned)
}

/// 间距对应的逻辑像素。
pub(super) fn bottom_gap_px(gap: BottomGap, compact: bool) -> f32 {
    match gap {
        BottomGap::None => 0.,
        BottomGap::Group if compact => 8.,
        BottomGap::Group => GROUP_GAP,
        BottomGap::ListEnd => LIST_BOTTOM_PAD,
    }
}

pub(super) fn group_font_size(base_size: f32, compact: bool) -> f32 {
    if compact {
        base_size * 12. / 13.
    } else {
        base_size
    }
}

/// 单条账户的只读身份元数据；随快照修订号构建一次，不在每帧扫描全库。
#[derive(Default)]
pub(super) struct RowIdentity {
    pub issuer: String,
    pub account: String,
    pub label: String,
    pub pinned: bool,
    grouped: OnceCell<Rc<Presentation>>,
    flat: OnceCell<Rc<Presentation>>,
}

impl RowIdentity {
    /// 从 token 提取用于行展示的短字段，移除换行并裁剪首尾空白。
    pub(super) fn from_token(token: &keyden_core::models::Token) -> Self {
        Self {
            issuer: clean_field(&token.issuer),
            account: clean_field(&token.account),
            label: clean_field(&token.label),
            pinned: token.is_pinned,
            ..Self::default()
        }
    }

    /// 同一快照、同一投影内只在首次可见时组装展示数据。不会持有验证码或密钥。
    pub(super) fn presentation(&self, provider_title: Option<&str>) -> Rc<Presentation> {
        let slot = if provider_title.is_some() {
            &self.grouped
        } else {
            &self.flat
        };
        Rc::clone(slot.get_or_init(|| {
            let title = [&self.issuer, &self.label, &self.account]
                .into_iter()
                .find(|value| !value.is_empty())
                .map_or("Unknown", String::as_str);
            let secondary = secondary_text(Some(self), title, provider_title);
            Rc::new(Presentation::new(
                &self.issuer,
                title,
                secondary,
                &self.account,
            ))
        }))
    }
}

fn clean_field(value: &str) -> String {
    value.trim().replace(
        |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'),
        " ",
    )
}

fn push_unique<'a>(parts: &mut Vec<&'a str>, value: &'a str) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    if parts.contains(&value) {
        return;
    }
    parts.push(value);
}

/// 计算账户行次行文案：普通服务商组内去掉重复服务商标题，优先标签与账户；
/// 平铺、置顶组与缺少服务商的账户组合可辨识来源。过长内容交由界面单行省略。
pub(super) fn secondary_text(
    identity: Option<&RowIdentity>,
    display_title: &str,
    provider_title: Option<&str>,
) -> String {
    let empty = RowIdentity::default();
    let identity = identity.unwrap_or(&empty);
    let mut parts = Vec::with_capacity(3);

    if let Some(provider) = provider_title {
        // 普通分组：服务商已在组标题显示，不再在行内重复。
        let provider = provider.trim();
        if !identity.label.is_empty() && !identity.label.eq_ignore_ascii_case(provider) {
            push_unique(&mut parts, &identity.label);
        }
        if identity.account != provider {
            push_unique(&mut parts, &identity.account);
        }
        if parts.is_empty() {
            let title = display_title.trim();
            if !title.is_empty() && !title.eq_ignore_ascii_case(provider) {
                push_unique(&mut parts, title);
            }
        }
    } else {
        // 平铺或置顶组：保留服务商/账户来源，并按可用宽度截断次要内容。
        if !identity.issuer.is_empty() {
            push_unique(&mut parts, &identity.issuer);
        }
        if !identity.label.is_empty() && !identity.label.eq_ignore_ascii_case(&identity.issuer) {
            push_unique(&mut parts, &identity.label);
        }
        push_unique(&mut parts, &identity.account);
        if parts.is_empty() {
            push_unique(&mut parts, display_title);
        }
    }

    parts.join(" · ")
}

/// 分组标题右侧摘要：仅展示当前投影匹配账户数。
pub(super) fn group_count_text(count: usize) -> String {
    count.to_string()
}

/// 复制成功对勾反馈的持续时间（毫秒）。
pub(super) const COPY_CHECK_MS: u64 = 1000;

#[cfg(test)]
mod tests {
    use super::*;

    fn header(key: &str, title: &str, count: usize) -> Item {
        Item::Header {
            key: key.to_owned(),
            title: title.to_owned(),
            count,
        }
    }

    fn identity(issuer: &str, account: &str, label: &str) -> RowIdentity {
        RowIdentity {
            issuer: issuer.to_owned(),
            account: account.to_owned(),
            label: label.to_owned(),
            pinned: false,
            ..RowIdentity::default()
        }
    }

    fn placements_for(items: &[Item]) -> Vec<Option<RowPlacement>> {
        row_placements(items, |_| false)
    }

    #[test]
    fn row_placements_use_real_projection_neighbors() {
        // 分组投影：置顶组、普通组、折叠组后接下一组。
        let items = vec![
            header("__pinned__", "置顶", 1),
            Item::Account(0),
            header("github", "GitHub", 2),
            Item::Account(1),
            Item::Account(2),
            header("google", "Google", 1),
            Item::Account(3),
            header("collapsed", "Collapsed", 1),
            header("tail", "Tail", 1),
            Item::Account(4),
        ];
        let placements = placements_for(&items);
        assert_eq!(placements[0], None);
        assert_eq!(
            placements[1],
            Some(RowPlacement {
                kind: RowKind::CrossSource,
                first: true,
                last: true,
                pinned: false
            })
        );
        assert_eq!(placements[2], None);
        assert_eq!(
            placements[3],
            Some(RowPlacement {
                kind: RowKind::ProviderHeader { header_index: 2 },
                first: true,
                last: false,
                pinned: false
            })
        );
        assert_eq!(
            placements[4],
            Some(RowPlacement {
                kind: RowKind::ProviderHeader { header_index: 2 },
                first: false,
                last: true,
                pinned: false
            })
        );
        assert_eq!(
            placements[6],
            Some(RowPlacement {
                kind: RowKind::ProviderHeader { header_index: 5 },
                first: true,
                last: true,
                pinned: false
            })
        );
        // 折叠组标题后紧跟的组标题不影响后续账户。
        assert_eq!(
            placements[9],
            Some(RowPlacement {
                kind: RowKind::ProviderHeader { header_index: 8 },
                first: true,
                last: true,
                pinned: false
            })
        );
    }

    #[test]
    fn flat_and_pinned_rows_are_cross_source_runs() {
        let flat = vec![Item::Account(0), Item::Account(1), Item::Account(2)];
        let placements = placements_for(&flat);
        assert_eq!(
            placements[0],
            Some(RowPlacement {
                kind: RowKind::CrossSource,
                first: true,
                last: false,
                pinned: false
            })
        );
        assert_eq!(
            placements[1],
            Some(RowPlacement {
                kind: RowKind::CrossSource,
                first: false,
                last: false,
                pinned: false
            })
        );
        assert_eq!(
            placements[2],
            Some(RowPlacement {
                kind: RowKind::CrossSource,
                first: false,
                last: true,
                pinned: false
            })
        );

        // 平铺 + 置顶：置顶组带标题但仍是跨服务商来源，普通平铺紧接其后单独成段。
        let mixed = vec![
            header("__pinned__", "置顶", 1),
            Item::Account(0),
            Item::Account(1),
            Item::Account(2),
        ];
        let mixed_placements = placements_for(&mixed);
        assert_eq!(
            mixed_placements[1],
            Some(RowPlacement {
                kind: RowKind::CrossSource,
                first: true,
                last: false,
                pinned: false
            })
        );
        assert_eq!(
            mixed_placements[3],
            Some(RowPlacement {
                kind: RowKind::CrossSource,
                first: false,
                last: true,
                pinned: false
            })
        );
        assert_eq!(placements_for(&[]).len(), 0);
        assert_eq!(placements_for(&[header("a", "A", 0)]), vec![None]);
    }

    #[test]
    fn bottom_gaps_separate_groups_segments_and_end_the_list() {
        let items = vec![
            header("a", "A", 2),
            Item::Account(0),
            Item::Account(1),
            header("b", "B", 1),
            Item::Account(2),
            header("c", "C", 1),
        ];
        let placements = placements_for(&items);
        assert_eq!(item_bottom_gap(&items, &placements, 0), BottomGap::None);
        assert_eq!(item_bottom_gap(&items, &placements, 1), BottomGap::None);
        assert_eq!(item_bottom_gap(&items, &placements, 2), BottomGap::Group);
        assert_eq!(item_bottom_gap(&items, &placements, 3), BottomGap::None);
        assert_eq!(item_bottom_gap(&items, &placements, 4), BottomGap::Group);
        assert_eq!(item_bottom_gap(&items, &placements, 5), BottomGap::ListEnd);
        assert_eq!(item_bottom_gap(&items, &placements, 99), BottomGap::ListEnd);
        assert_eq!(bottom_gap_px(BottomGap::None, false), 0.);
        assert_eq!(bottom_gap_px(BottomGap::Group, false), GROUP_GAP);
        assert_eq!(bottom_gap_px(BottomGap::ListEnd, false), LIST_BOTTOM_PAD);
        assert_eq!(bottom_gap_px(BottomGap::None, true), 0.);
        assert_eq!(bottom_gap_px(BottomGap::Group, true), 8.);
        assert_eq!(bottom_gap_px(BottomGap::ListEnd, true), LIST_BOTTOM_PAD);
        assert_eq!(group_font_size(13., false), 13.);
        assert_eq!(group_font_size(13., true), 12.);
        assert_eq!(group_count_text(0), "0");
        assert_eq!(group_count_text(12), "12");
        assert_eq!(COPY_CHECK_MS, 1000);
        assert_eq!(GROUP_HEADER_HEIGHT, 32.);
        assert_eq!(GROUP_GAP, 12.);
        assert_eq!(LIST_BOTTOM_PAD, 8.);
        assert_eq!(LIST_PADDING_X, 12.);
    }

    #[test]
    fn flat_pinned_and_normal_segments_are_separate_groups() {
        // 平铺 + 置顶：置顶行与普通平铺行是两个独立圆角段，即使中间没有额外组头。
        let items = vec![
            header("__pinned__", "置顶", 2),
            Item::Account(0),
            Item::Account(1),
            Item::Account(2),
            Item::Account(3),
        ];
        let pinned = [true, true, false, false];
        let placements = row_placements(&items, |index| pinned[index]);
        assert_eq!(
            placements[1],
            Some(RowPlacement {
                kind: RowKind::CrossSource,
                first: true,
                last: false,
                pinned: true
            })
        );
        assert_eq!(
            placements[2],
            Some(RowPlacement {
                kind: RowKind::CrossSource,
                first: false,
                last: true,
                pinned: true
            })
        );
        assert_eq!(
            placements[3],
            Some(RowPlacement {
                kind: RowKind::CrossSource,
                first: true,
                last: false,
                pinned: false
            })
        );
        assert_eq!(
            placements[4],
            Some(RowPlacement {
                kind: RowKind::CrossSource,
                first: false,
                last: true,
                pinned: false
            })
        );
        assert_eq!(item_bottom_gap(&items, &placements, 0), BottomGap::None);
        assert_eq!(item_bottom_gap(&items, &placements, 2), BottomGap::Group);
        assert_eq!(item_bottom_gap(&items, &placements, 3), BottomGap::None);
        assert_eq!(item_bottom_gap(&items, &placements, 4), BottomGap::ListEnd);

        // 置顶组折叠后紧接着平铺普通行：折叠标题与平铺段之间保留组间距。
        let collapsed = vec![
            header("__pinned__", "置顶", 1),
            Item::Account(2),
            Item::Account(3),
        ];
        let placements = row_placements(&collapsed, |index| pinned[index]);
        assert_eq!(
            placements[1],
            Some(RowPlacement {
                kind: RowKind::CrossSource,
                first: true,
                last: false,
                pinned: false
            })
        );
        assert_eq!(
            item_bottom_gap(&collapsed, &placements, 0),
            BottomGap::Group
        );
        assert_eq!(item_bottom_gap(&collapsed, &placements, 1), BottomGap::None);
        assert_eq!(
            item_bottom_gap(&collapsed, &placements, 2),
            BottomGap::ListEnd
        );
    }

    #[test]
    fn presentation_lifetime_follows_snapshot_and_grouping() {
        let source = identity("Google", "alex@example.com", "Work");
        let grouped = source.presentation(Some("Google"));
        assert!(Rc::ptr_eq(&grouped, &source.presentation(Some("Google"))));
        let flat = source.presentation(None);
        assert!(!Rc::ptr_eq(&grouped, &flat));
        assert!(Rc::ptr_eq(&flat, &source.presentation(None)));
        let revised = identity("Google", "alex@example.com", "Home");
        assert!(!Rc::ptr_eq(&flat, &revised.presentation(None)));
        assert_eq!(clean_field("  标签\u{2028}a\tb\u{0000}c "), "标签 a b c");
    }

    #[test]
    fn secondary_text_dedupes_provider_and_keeps_label_and_account() {
        // 普通分组：服务商已在标题展示，行内只保留账户。
        let plain = identity("GitHub", "alex@work.dev", "");
        assert_eq!(
            secondary_text(Some(&plain), "GitHub", Some("GitHub")),
            "alex@work.dev"
        );
        // 带标签且与账户不同：同时保留标签与账户标识。
        let labeled = identity("GitHub", "alex@work.dev", "Work");
        assert_eq!(
            secondary_text(Some(&labeled), "GitHub", Some("GitHub")),
            "Work · alex@work.dev"
        );
        // 标签与账户相同只显示一次。
        let same = identity("GitHub", "alex", "alex");
        assert_eq!(
            secondary_text(Some(&same), "GitHub", Some("GitHub")),
            "alex"
        );
        // 标签等于服务商标题时不重复出现。
        let label_same = identity("GitHub", "alex", "GitHub");
        assert_eq!(
            secondary_text(Some(&label_same), "GitHub", Some("GitHub")),
            "alex"
        );
        // 账户为空回退标签，其次回退非重复的展示标题。
        let label_only = identity("GitHub", "", "Work");
        assert_eq!(
            secondary_text(Some(&label_only), "GitHub", Some("GitHub")),
            "Work"
        );
        let only_issuer = identity("GitHub", "", "");
        assert_eq!(
            secondary_text(Some(&only_issuer), "GitHub", Some("GitHub")),
            ""
        );
        let same_title = identity("GitHub", "GitHub", "Work");
        assert_eq!(
            secondary_text(Some(&same_title), "GitHub", Some("GitHub")),
            "Work"
        );
        let unknown = identity("", "", "");
        assert_eq!(
            secondary_text(Some(&unknown), "Unknown", Some("·")),
            "Unknown"
        );
        assert_eq!(secondary_text(None, "GitHub", Some("GitHub")), "");
    }

    #[test]
    fn secondary_text_combines_source_for_flat_pinned_and_missing_issuer() {
        // 平铺 / 置顶组：组合服务商与账户，避免与跨服务商行混淆。
        let pinned = identity("GitHub", "alex@work.dev", "");
        assert_eq!(
            secondary_text(Some(&pinned), "GitHub", None),
            "GitHub · alex@work.dev"
        );
        let labeled = identity("Google", "mira@gmail.com", "Personal");
        assert_eq!(
            secondary_text(Some(&labeled), "Google", None),
            "Google · Personal · mira@gmail.com"
        );
        // 标签与服务商相同或与账户相同均去重。
        let label_same_issuer = identity("Google", "mira@gmail.com", "Google");
        assert_eq!(
            secondary_text(Some(&label_same_issuer), "Google", None),
            "Google · mira@gmail.com"
        );
        let label_same_account = identity("Google", "mira@gmail.com", "mira@gmail.com");
        assert_eq!(
            secondary_text(Some(&label_same_account), "Google", None),
            "Google · mira@gmail.com"
        );
        // 缺少服务商时仍保留标签与账户或展示名作为来源。
        let no_issuer = identity("", "alex", "");
        assert_eq!(secondary_text(Some(&no_issuer), "alex", None), "alex");
        let no_issuer_label = identity("", "alex", "Work");
        assert_eq!(
            secondary_text(Some(&no_issuer_label), "Work", None),
            "Work · alex"
        );
        let empty = identity("", "", "");
        assert_eq!(secondary_text(Some(&empty), "Unknown", None), "Unknown");
        // 换行清理后参与去重与组合。
        let multiline = RowIdentity::from_token(&keyden_core::models::Token {
            id: "id".to_owned(),
            issuer: " Git\nHub ".to_owned(),
            account: "alex\r\n".to_owned(),
            label: " Work\n".to_owned(),
            secret: String::new(),
            digits: 6,
            period: 30,
            algorithm: keyden_core::models::TOTPAlgorithm::Sha1,
            sort_order: 0,
            is_pinned: false,
            updated_at: 0.,
        });
        assert_eq!(multiline.issuer, "Git Hub");
        assert_eq!(multiline.account, "alex");
        assert_eq!(multiline.label, "Work");
        assert!(!multiline.pinned);
        assert_eq!(
            secondary_text(Some(&multiline), "Git Hub", None),
            "Git Hub · Work · alex"
        );
    }
}
