//! 覆盖层纯展示：右键菜单与确认框。
//! 实体、焦点、Esc 与业务逻辑由协调者管理；本模块只绘制并通过 Rc 回调上报意图。

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    div, px, relative, rgba, AnyElement, AnyView, App, BoxShadow, Context, CursorStyle, Div,
    FontWeight, Pixels, Point, Render, Size, Stateful, Window,
};

use super::theme::{self, Theme};

/// 菜单动作；回调只上报用户选择，不直接触碰业务状态。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuAction {
    Edit,
    TogglePin,
    CopyCode,
    Wait,
    CopyLink,
    CopyCommand,
    DownloadQr,
    Delete,
    Dismiss,
}

type MenuDispatch = Rc<dyn Fn(MenuAction, &mut Window, &mut App)>;
type ConfirmDispatch = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// 面板字体族。
const FONT_FAMILY: &str = "Microsoft YaHei";
/// 图标字体族。
const ICON_FONT: &str = "Segoe MDL2 Assets";
/// 编辑图标。
const ICON_EDIT: &str = "\u{e70f}";
/// 置顶图标。
const ICON_PIN: &str = "\u{e718}";
/// 取消置顶图标。
const ICON_UNPIN: &str = "\u{e77a}";
/// 复制验证码图标。
const ICON_COPY: &str = "\u{e8c8}";
/// 复制链接图标。
const ICON_LINK: &str = "\u{e71b}";
/// 复制 CLI 命令图标。
const ICON_COMMAND: &str = "\u{e756}";
/// 下载二维码图标。
const ICON_DOWNLOAD: &str = "\u{e896}";
/// 删除图标。
const ICON_DELETE: &str = "\u{e74d}";
/// 选中标记图标。
const ICON_CHECK: &str = "\u{e73e}";

/// 菜单宽度。
const MENU_WIDTH: f32 = 266.;
/// 菜单单行高度。
const MENU_ROW_HEIGHT: f32 = 32.;
/// 菜单行与面板左右边缘的内缩。
const MENU_INNER_PADDING_X: f32 = 4.;
/// 菜单行圆角。
const MENU_ROW_RADIUS: f32 = 6.;
/// 菜单上下内边距。
const MENU_PADDING_Y: f32 = 6.;
/// 菜单分隔区域高度。
const MENU_SEPARATOR_HEIGHT: f32 = 7.;
/// 菜单圆角。
const MENU_RADIUS: f32 = 10.;
/// 菜单边线宽度。
const MENU_BORDER_WIDTH: f32 = 1.;
/// 菜单距窗口边缘的最小留白。
const MENU_MARGIN: f32 = 8.;
/// 菜单条目数。
const MENU_ITEM_COUNT: usize = 8;
const ICON_WAIT: &str = "\u{e823}";
/// 菜单分隔区域数。
const MENU_SEPARATOR_COUNT: usize = 2;
/// 菜单文字字号。
const MENU_TEXT_SIZE: f32 = 12.;
/// 菜单图标字号。
const ICON_SIZE: f32 = 13.;
/// 菜单内容总高度（不含边线与上下内边距）。
const MENU_CONTENT_HEIGHT: f32 =
    MENU_ITEM_COUNT as f32 * MENU_ROW_HEIGHT + MENU_SEPARATOR_COUNT as f32 * MENU_SEPARATOR_HEIGHT;
/// 菜单自然外高度。
const MENU_NATURAL_HEIGHT: f32 = MENU_CONTENT_HEIGHT + 2. * MENU_BORDER_WIDTH + 2. * MENU_PADDING_Y;

/// 分组菜单宽度。
const GROUP_MENU_WIDTH: f32 = 168.;
/// 分组菜单单行高度。
const GROUP_MENU_ROW_HEIGHT: f32 = 30.;
/// 分组菜单上下内边距。
const GROUP_MENU_PADDING_Y: f32 = 6.;
/// 分组菜单左右内边距。
const GROUP_MENU_INNER_PADDING_X: f32 = 4.;
/// 分组菜单分隔区域高度。
const GROUP_MENU_SEPARATOR_HEIGHT: f32 = 7.;
/// 分组菜单圆角。
const GROUP_MENU_RADIUS: f32 = 10.;
/// 分组菜单行圆角。
const GROUP_MENU_ROW_RADIUS: f32 = 6.;
/// 分组菜单边线宽度。
const GROUP_MENU_BORDER_WIDTH: f32 = 1.;

/// 确认框标题字号。
const CONFIRM_TITLE_SIZE: f32 = 14.;
/// 确认框正文字号。
const CONFIRM_BODY_SIZE: f32 = 12.;
/// 确认框按钮高度。
const CONFIRM_BUTTON_HEIGHT: f32 = 32.;
/// 确认框按钮字号。
const CONFIRM_BUTTON_TEXT_SIZE: f32 = 12.;

/// 菜单条目展示数据。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MenuEntry {
    label: &'static str,
    glyph: &'static str,
    action: MenuAction,
    danger: bool,
}

/// 菜单坐标与滚动高度计算结果。
#[derive(Clone, Copy, Debug, PartialEq)]
struct MenuGeometry {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    padding_y: f32,
    scroll_height: f32,
}

/// 按卡片底色亮度判断浅深色，用于选择危险色与辅助色。
fn is_dark(theme: Theme) -> bool {
    let r = ((theme.card >> 24) & 0xff) as f32 / 255.;
    let g = ((theme.card >> 16) & 0xff) as f32 / 255.;
    let b = ((theme.card >> 8) & 0xff) as f32 / 255.;
    r * 0.2126 + g * 0.7152 + b * 0.0722 < 0.5
}

fn danger_color(theme: Theme) -> u32 {
    if theme.high_contrast() {
        theme.text
    } else {
        theme::danger_color(is_dark(theme))
    }
}

/// 次要文字色：从正文色向卡片底色混合，兼顾浅深与高对比主题。
fn muted_text(theme: Theme) -> u32 {
    if theme.high_contrast() {
        theme.text
    } else {
        theme::muted_color(is_dark(theme))
    }
}

/// 菜单配色集合。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MenuColors {
    text: u32,
    warning: u32,
    icon: u32,
    danger: u32,
    hover: u32,
    danger_hover: u32,
    border: u32,
    separator: u32,
    shadow: u32,
    checked: u32,
}

/// 根据主题计算菜单各层颜色。
fn menu_colors(theme: Theme) -> MenuColors {
    let dark = is_dark(theme);
    let danger = danger_color(theme);
    let hover_alpha = if dark { 0x26 } else { 0x1a };
    let icon = theme::mix(theme.text, theme.card, 0.25);
    MenuColors {
        text: theme.text,
        warning: if theme.high_contrast() {
            theme.text
        } else {
            theme::warning_color(dark)
        },
        icon,
        danger,
        hover: theme::with_alpha(theme.accent, hover_alpha),
        danger_hover: theme::with_alpha(danger, hover_alpha),
        border: if theme.high_contrast() {
            theme.text
        } else if dark {
            0xffffff24
        } else {
            0x0000001f
        },
        separator: if dark { 0xffffff1a } else { 0x00000014 },
        shadow: if dark { 0x00000073 } else { 0x1d1d2b29 },
        checked: theme.accent,
    }
}

/// 确认框按钮配色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ButtonColors {
    bg: u32,
    border: u32,
    text: u32,
    hover_bg: u32,
}

/// 确认框按钮配色：危险操作用红色淡底，busy 时保留可读的禁用态。
fn dialog_button_colors(
    theme: Theme,
    busy: bool,
    danger: bool,
    danger_color: u32,
    neutral_border: u32,
) -> ButtonColors {
    let dark = is_dark(theme);
    if busy {
        return ButtonColors {
            bg: theme.input,
            border: if dark { 0xffffff1f } else { 0x0000001a },
            text: muted_text(theme),
            hover_bg: theme.input,
        };
    }
    if danger {
        ButtonColors {
            bg: theme::with_alpha(danger_color, if dark { 0x24 } else { 0x14 }),
            border: danger_color,
            text: danger_color,
            hover_bg: theme::with_alpha(danger_color, if dark { 0x3d } else { 0x26 }),
        }
    } else {
        ButtonColors {
            bg: theme.input,
            border: neutral_border,
            text: theme.text,
            hover_bg: theme::mix(theme.input, theme.text, if dark { 0.12 } else { 0.06 }),
        }
    }
}

/// 固定顺序与文案；置顶项按状态切换标签和图标。
fn menu_entries(pinned: bool, zh: bool) -> [MenuEntry; MENU_ITEM_COUNT] {
    let item = |label, glyph, action| MenuEntry {
        label,
        glyph,
        action,
        danger: action == MenuAction::Delete,
    };
    let text = |cn, en| if zh { cn } else { en };
    [
        item(
            text("复制验证码", "Copy code"),
            ICON_COPY,
            MenuAction::CopyCode,
        ),
        item(
            text("编辑账户", "Edit account"),
            ICON_EDIT,
            MenuAction::Edit,
        ),
        if pinned {
            item(
                text("取消账户置顶", "Unpin account"),
                ICON_UNPIN,
                MenuAction::TogglePin,
            )
        } else {
            item(
                text("账户置顶", "Pin account"),
                ICON_PIN,
                MenuAction::TogglePin,
            )
        },
        item(
            text("等待下一组验证码", "Wait for next code"),
            ICON_WAIT,
            MenuAction::Wait,
        ),
        item(
            text("复制 CLI 命令", "Copy CLI command"),
            ICON_COMMAND,
            MenuAction::CopyCommand,
        ),
        item(
            text("复制验证器链接（含密钥）", "Copy link (contains secret)"),
            ICON_LINK,
            MenuAction::CopyLink,
        ),
        item(
            text("下载二维码（含密钥）", "Save QR code (contains secret)"),
            ICON_DOWNLOAD,
            MenuAction::DownloadQr,
        ),
        item(
            text("删除账户", "Delete account"),
            ICON_DELETE,
            MenuAction::Delete,
        ),
    ]
}

/// 通用弹出菜单位置、尺寸与滚动区高度；靠边反向展开并夹在窗口 8px 内。
fn popup_geometry(
    anchor: Point<Pixels>,
    viewport: Size<Pixels>,
    preferred_width: f32,
    natural_height: f32,
    padding_y_preferred: f32,
) -> MenuGeometry {
    let viewport_width = viewport.width.as_f32().max(0.);
    let viewport_height = viewport.height.as_f32().max(0.);
    let width = preferred_width.min((viewport_width - 2. * MENU_MARGIN).max(0.));
    let height = natural_height.min((viewport_height - 2. * MENU_MARGIN).max(0.));
    let anchor_x = anchor.x.as_f32();
    let anchor_y = anchor.y.as_f32();

    let x = if anchor_x + width > viewport_width - MENU_MARGIN {
        anchor_x - width
    } else {
        anchor_x
    };
    let max_left = (viewport_width - width - MENU_MARGIN).max(0.);
    let min_left = MENU_MARGIN.min(max_left);
    let left = x.clamp(min_left, max_left);

    let y = if anchor_y + height > viewport_height - MENU_MARGIN {
        anchor_y - height
    } else {
        anchor_y
    };
    let max_top = (viewport_height - height - MENU_MARGIN).max(0.);
    let min_top = MENU_MARGIN.min(max_top);
    let top = y.clamp(min_top, max_top);

    // 极小视口下同步压缩上下内边距，保证外框不越界。
    let padding_y = padding_y_preferred.min((height - 2. * MENU_BORDER_WIDTH).max(0.) / 2.);
    let scroll_height = (height - 2. * MENU_BORDER_WIDTH - 2. * padding_y).max(0.);

    MenuGeometry {
        left,
        top,
        width,
        height,
        padding_y,
        scroll_height,
    }
}

/// 计算账户右键菜单位置、尺寸与滚动区高度；靠边反向展开并夹在窗口 8px 内。
fn scaled_menu_geometry(
    anchor: Point<Pixels>,
    viewport: Size<Pixels>,
    scale: f32,
    zh: bool,
) -> MenuGeometry {
    popup_geometry(
        anchor,
        viewport,
        if zh {
            212. * scale.max(0.92)
        } else {
            MENU_WIDTH * scale.max(0.90)
        },
        MENU_NATURAL_HEIGHT + MENU_ITEM_COUNT as f32 * MENU_ROW_HEIGHT * (scale - 1.).max(0.),
        MENU_PADDING_Y,
    )
}

/// 分组菜单所需行数、分隔数与自然高度；无可用组头时隐藏展开/折叠两项。
fn group_menu_layout(has_headers: bool) -> (usize, usize, f32) {
    let rows = if has_headers { 4 } else { 2 };
    let separators = if has_headers { 1 } else { 0 };
    let content =
        rows as f32 * GROUP_MENU_ROW_HEIGHT + separators as f32 * GROUP_MENU_SEPARATOR_HEIGHT;
    let height = content + 2. * GROUP_MENU_BORDER_WIDTH + 2. * GROUP_MENU_PADDING_Y;
    (rows, separators, height)
}

/// 计算分组菜单几何。
fn group_menu_geometry(
    anchor: Point<Pixels>,
    viewport: Size<Pixels>,
    has_headers: bool,
    scale: f32,
) -> MenuGeometry {
    let (_, _, height) = group_menu_layout(has_headers);
    popup_geometry(
        anchor,
        viewport,
        GROUP_MENU_WIDTH * scale,
        height,
        GROUP_MENU_PADDING_Y,
    )
}

/// 单条菜单行：固定高度、图标与危险色，点击阻止冒泡并只派发一次。
fn menu_row(
    index: usize,
    entry: MenuEntry,
    colors: MenuColors,
    dispatch: &MenuDispatch,
    scale: f32,
    focus: &gpui::FocusHandle,
) -> Stateful<Div> {
    let color = if entry.danger {
        colors.danger
    } else {
        colors.text
    };
    let icon_color = if entry.danger {
        colors.danger
    } else {
        colors.icon
    };
    let hover_bg = rgba(if entry.danger {
        colors.danger_hover
    } else {
        colors.hover
    });
    let dispatch = Rc::clone(dispatch);
    let action = entry.action;
    let (label, warning) = if let Some(label) = entry.label.strip_suffix("（含密钥）") {
        (label, Some("含密钥"))
    } else if let Some(label) = entry.label.strip_suffix(" (contains secret)") {
        (label, Some("Contains secret"))
    } else {
        (entry.label, None)
    };
    div()
        .id(("overlay-menu-item", index))
        .w_full()
        .track_focus(focus)
        .focus_visible(|s| s.border_2().border_color(rgba(colors.checked)))
        .h(px(MENU_ROW_HEIGHT * scale.max(1.)))
        .px(px(8.))
        .rounded(px(MENU_ROW_RADIUS))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .cursor(CursorStyle::PointingHand)
        .hover(move |style| style.bg(hover_bg))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            dispatch(action, window, cx);
        })
        .child(
            div()
                .flex_none()
                .w(px(16.))
                .flex()
                .justify_center()
                .font_family(ICON_FONT)
                .text_size(px(ICON_SIZE))
                .text_color(rgba(icon_color))
                .child(entry.glyph),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .line_height(px(18. * scale))
                .text_size(px(MENU_TEXT_SIZE * scale))
                .text_color(rgba(color))
                .child(label),
        )
        .when_some(warning, |row, note| {
            row.child(
                div()
                    .flex_none()
                    .rounded(px(6.))
                    .px(px(6.))
                    .py(px(1.))
                    .text_size(px(10.5 * scale))
                    .line_height(px(16. * scale))
                    .text_color(rgba(colors.warning))
                    .bg(rgba(theme::with_alpha(colors.warning, 0x10)))
                    .child(note),
            )
        })
}

/// 分隔区域：固定 7px 高，内含 1px 分隔线。
fn menu_separator(color: u32) -> Div {
    div()
        .w_full()
        .h(px(MENU_SEPARATOR_HEIGHT))
        .px(px(8.))
        .flex()
        .items_center()
        .child(div().w_full().h(px(1.)).bg(rgba(color)))
}

/// 右键菜单覆盖层。
pub fn menu(
    anchor: Point<Pixels>,
    viewport: Size<Pixels>,
    pinned: bool,
    zh: bool,
    theme: Theme,
    scale: f32,
    focus: &[gpui::FocusHandle; MENU_ITEM_COUNT],
    dispatch: impl Fn(MenuAction, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let geometry = scaled_menu_geometry(anchor, viewport, scale, zh);
    let colors = menu_colors(theme);
    let dispatch: MenuDispatch = Rc::new(dispatch);

    let mut children: Vec<AnyElement> = Vec::with_capacity(MENU_ITEM_COUNT + MENU_SEPARATOR_COUNT);
    for (index, entry) in menu_entries(pinned, zh).into_iter().enumerate() {
        children.push(menu_row(index, entry, colors, &dispatch, scale, &focus[index]).into_any());
        if index == 3 || index == 6 {
            children.push(menu_separator(colors.separator).into_any());
        }
    }

    let panel = div()
        .id("overlay-menu-panel")
        .absolute()
        .left(px(geometry.left))
        .top(px(geometry.top))
        .w(px(geometry.width))
        .h(px(geometry.height))
        .px(px(MENU_INNER_PADDING_X))
        .pt(px(geometry.padding_y))
        .pb(px(geometry.padding_y))
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(MENU_RADIUS))
        .border_1()
        .border_color(rgba(colors.border))
        .bg(rgba(theme.card | 0xff))
        .shadow(vec![BoxShadow::new(
            px(0.),
            px(8.),
            rgba(colors.shadow).into(),
        )
        .blur_radius(px(32.))])
        .font_family(FONT_FAMILY)
        .text_size(px(MENU_TEXT_SIZE))
        .text_color(rgba(theme.text))
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .id("overlay-menu-scroll")
                .w_full()
                .h(px(geometry.scroll_height))
                .overflow_y_scroll()
                .children(children),
        );

    let dismiss = Rc::clone(&dispatch);
    div()
        .id("overlay-menu")
        .absolute()
        .inset_0()
        .occlude()
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            dismiss(MenuAction::Dismiss, window, cx);
        })
        .child(panel)
        .into_any()
}

/// 确认框按钮：取消为普通样式，确认为危险淡底；busy 保留可读禁用态。
fn dialog_button(
    id: &'static str,
    label: String,
    theme: Theme,
    busy: bool,
    danger: bool,
    danger_color: u32,
    border: u32,
    scale: f32,
) -> Stateful<Div> {
    let colors = dialog_button_colors(theme, busy, danger, danger_color, border);
    let button = div()
        .id(id)
        .occlude()
        .h(px(CONFIRM_BUTTON_HEIGHT * scale.max(1.)))
        .px(px(10. * scale))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .border_1()
        .border_color(rgba(colors.border))
        .bg(rgba(colors.bg))
        .font_family(FONT_FAMILY)
        .text_size(px(CONFIRM_BUTTON_TEXT_SIZE * scale))
        .text_color(rgba(colors.text))
        .child(label);
    if busy {
        button
    } else {
        let hover_bg = rgba(colors.hover_bg);
        button
            .cursor(CursorStyle::PointingHand)
            .hover(move |style| style.bg(hover_bg))
    }
}

/// 确认框：全屏遮罩 + 居中卡片，busy 时禁止取消与重复确认。
pub fn confirm(
    title: String,
    body: String,
    ok: String,
    cancel: String,
    theme: Theme,
    busy: bool,
    scale: f32,
    focus: &[gpui::FocusHandle; 2],
    dispatch: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let colors = menu_colors(theme);
    let danger = colors.danger;
    let border = colors.border;
    let muted = muted_text(theme);
    let shadow = colors.shadow;
    let dispatch: ConfirmDispatch = Rc::new(dispatch);

    let overlay_dispatch = Rc::clone(&dispatch);
    let cancel_dispatch = Rc::clone(&dispatch);
    let ok_dispatch = Rc::clone(&dispatch);

    let cancel_button = dialog_button(
        "overlay-confirm-cancel",
        cancel,
        theme,
        busy,
        false,
        danger,
        border,
        scale,
    )
    .track_focus(&focus[0])
    .focus(|s| s.border_2().border_color(rgba(theme.accent)))
    .on_click(move |_, window, cx| {
        cx.stop_propagation();
        if !busy {
            cancel_dispatch(false, window, cx);
        }
    });
    let ok_button = dialog_button(
        "overlay-confirm-ok",
        ok,
        theme,
        busy,
        true,
        danger,
        border,
        scale,
    )
    .track_focus(&focus[1])
    .focus(|s| s.border_2().border_color(rgba(theme.accent)))
    .on_click(move |_, window, cx| {
        cx.stop_propagation();
        if !busy {
            ok_dispatch(true, window, cx);
        }
    });

    div()
        .id("overlay-confirm")
        .absolute()
        .inset_0()
        .occlude()
        .bg(rgba(0x00000066))
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            if !busy {
                overlay_dispatch(false, window, cx);
            }
        })
        .child(
            div()
                .id("overlay-confirm-card")
                .occlude()
                .w(relative(0.92))
                .max_w(px(314. * scale))
                .max_h(relative(1.))
                .p(px(16.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .rounded(px(12.))
                .border_1()
                .border_color(rgba(border))
                .bg(rgba(theme.card | 0xff))
                .shadow(vec![
                    BoxShadow::new(px(0.), px(8.), rgba(shadow).into()).blur_radius(px(32.))
                ])
                .font_family(FONT_FAMILY)
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex_none()
                        .w_full()
                        .whitespace_normal()
                        .text_size(px(CONFIRM_TITLE_SIZE * scale))
                        .line_height(px(20. * scale))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgba(theme.text))
                        .child(title),
                )
                .child(
                    div()
                        .id("overlay-confirm-body")
                        .flex_shrink(1.)
                        .min_h_0()
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .overflow_y_scroll()
                        .text_size(px(CONFIRM_BODY_SIZE * scale))
                        .line_height(px(18. * scale))
                        .text_color(rgba(muted))
                        .child(body),
                )
                .child(
                    div()
                        .flex_none()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .gap(px(8.))
                        .child(cancel_button)
                        .child(ok_button),
                ),
        )
        .into_any()
}

/// 底栏分组菜单动作；仅上报意图，由面板实体决定是否重建投影。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GroupMenuAction {
    Grouped,
    Flat,
    ExpandAll,
    CollapseAll,
    Dismiss,
}

type GroupMenuDispatch = Rc<dyn Fn(GroupMenuAction, &mut Window, &mut App)>;

/// 分组菜单条目。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct GroupMenuEntry {
    label: &'static str,
    action: GroupMenuAction,
    selected: bool,
}

/// 分组菜单条目：当前视图带选中标志；无可用组头时隐藏展开/折叠两项。
fn group_menu_entries(grouped: bool, has_headers: bool, zh: bool) -> Vec<GroupMenuEntry> {
    let mut entries = vec![
        GroupMenuEntry {
            label: if zh {
                "按服务商分组"
            } else {
                "Group by service"
            },
            action: GroupMenuAction::Grouped,
            selected: grouped,
        },
        GroupMenuEntry {
            label: if zh { "平铺列表" } else { "Flat list" },
            action: GroupMenuAction::Flat,
            selected: !grouped,
        },
    ];
    if has_headers {
        entries.push(GroupMenuEntry {
            label: if zh { "全部展开" } else { "Expand all" },
            action: GroupMenuAction::ExpandAll,
            selected: false,
        });
        entries.push(GroupMenuEntry {
            label: if zh { "全部折叠" } else { "Collapse all" },
            action: GroupMenuAction::CollapseAll,
            selected: false,
        });
    }
    entries
}

/// 单条分组菜单行：点击阻止冒泡并只派发一次，最右显示选中标志。
fn group_menu_row(
    index: usize,
    entry: GroupMenuEntry,
    colors: MenuColors,
    dispatch: &GroupMenuDispatch,
    scale: f32,
    focus: &gpui::FocusHandle,
) -> Stateful<Div> {
    let hover_bg = rgba(colors.hover);
    let dispatch = Rc::clone(dispatch);
    let action = entry.action;
    let check_color = if entry.selected {
        colors.checked
    } else {
        0x00000000
    };
    div()
        .id(("overlay-group-menu-item", index))
        .w_full()
        .track_focus(focus)
        .focus_visible(|s| s.border_2().border_color(rgba(colors.checked)))
        .h(px(GROUP_MENU_ROW_HEIGHT))
        .px(px(8.))
        .rounded(px(GROUP_MENU_ROW_RADIUS))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .cursor(CursorStyle::PointingHand)
        .hover(move |style| style.bg(hover_bg))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            dispatch(action, window, cx);
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .line_height(px(18. * scale))
                .text_size(px(MENU_TEXT_SIZE * scale))
                .text_color(rgba(colors.text))
                .child(entry.label),
        )
        .child(
            div()
                .flex_none()
                .w(px(16.))
                .flex()
                .justify_end()
                .font_family(ICON_FONT)
                .text_size(px(11.))
                .text_color(rgba(check_color))
                .child(if entry.selected { ICON_CHECK } else { "" }),
        )
}

/// 底栏分组菜单覆盖层：点击外部或 Esc 由面板关闭；当前视图带选中标志。
pub fn group_menu(
    anchor: Point<Pixels>,
    viewport: Size<Pixels>,
    grouped: bool,
    has_headers: bool,
    zh: bool,
    theme: Theme,
    scale: f32,
    focus: &[gpui::FocusHandle; MENU_ITEM_COUNT],
    dispatch: impl Fn(GroupMenuAction, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let geometry = group_menu_geometry(anchor, viewport, has_headers, scale);
    let colors = menu_colors(theme);
    let dispatch: GroupMenuDispatch = Rc::new(dispatch);
    let entries = group_menu_entries(grouped, has_headers, zh);

    let mut children: Vec<AnyElement> = Vec::with_capacity(entries.len() + 1);
    for (index, entry) in entries.into_iter().enumerate() {
        children
            .push(group_menu_row(index, entry, colors, &dispatch, scale, &focus[index]).into_any());
        if has_headers && index == 1 {
            children.push(menu_separator(colors.separator).into_any());
        }
    }

    let panel = div()
        .id("overlay-group-menu-panel")
        .absolute()
        .left(px(geometry.left))
        .top(px(geometry.top))
        .w(px(geometry.width))
        .h(px(geometry.height))
        .px(px(GROUP_MENU_INNER_PADDING_X))
        .pt(px(geometry.padding_y))
        .pb(px(geometry.padding_y))
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(GROUP_MENU_RADIUS))
        .border_1()
        .border_color(rgba(colors.border))
        .bg(rgba(theme.card | 0xff))
        .shadow(vec![BoxShadow::new(
            px(0.),
            px(8.),
            rgba(colors.shadow).into(),
        )
        .blur_radius(px(32.))])
        .font_family(FONT_FAMILY)
        .text_size(px(MENU_TEXT_SIZE))
        .text_color(rgba(theme.text))
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .id("overlay-group-menu-scroll")
                .w_full()
                .h(px(geometry.scroll_height))
                .overflow_y_scroll()
                .children(children),
        );

    let dismiss = Rc::clone(&dispatch);
    div()
        .id("overlay-group-menu")
        .absolute()
        .inset_0()
        .occlude()
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            dismiss(GroupMenuAction::Dismiss, window, cx);
        })
        .child(panel)
        .into_any()
}

/// 本地化工具提示文字视图。
struct TooltipView {
    text: String,
    base_size: f32,
    dwell: theme::tooltip::Dwell,
    bg: u32,
    fg: u32,
    border: u32,
}

/// 工具提示配色：高对比度使用系统卡片与文字色，普通模式使用深色浮层。
fn tooltip_colors(dark: bool, high_contrast: bool, theme: Theme) -> (u32, u32, u32) {
    if high_contrast {
        (theme.card | 0xff, theme.text, theme.text)
    } else if dark {
        (0x3a3c50ff, 0xffffffff, 0xffffff1f)
    } else {
        (0x2b2d3dff, 0xffffffff, 0x00000000)
    }
}

impl Render for TooltipView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.dwell.display(
            div()
                .max_w(window.viewport_size().width - px(24.))
                .whitespace_normal()
                .px(px(8.))
                .py(px(5.))
                .rounded(px(8.))
                .border_1()
                .border_color(rgba(self.border))
                .bg(rgba(self.bg))
                .font_family(FONT_FAMILY)
                .text_size(px(self.base_size * 11. / 13.))
                .line_height(px(self.base_size * 16. / 13.))
                .text_color(rgba(self.fg))
                .child(self.text.clone()),
        )
    }
}

/// 创建不随图标常驻、按延迟显示并随交互撤销的工具提示视图。
pub(super) fn tooltip_view(
    text: String,
    theme: Theme,
    dark: bool,
    high_contrast: bool,
    base_size: f32,
    cx: &mut App,
) -> AnyView {
    let (bg, fg, border) = tooltip_colors(dark, high_contrast, theme);
    cx.new(|_| TooltipView {
        text,
        base_size,
        dwell: theme::tooltip::Dwell::default(),
        bg,
        fg,
        border,
    })
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    fn viewport(width: f32, height: f32) -> Size<Pixels> {
        size(px(width), px(height))
    }

    fn assert_inside(geometry: MenuGeometry, width: f32, height: f32) {
        assert!(geometry.left >= 0.);
        assert!(geometry.top >= 0.);
        assert!(geometry.left + geometry.width <= width);
        assert!(geometry.top + geometry.height <= height);
    }

    #[test]
    fn menu_action_derives() {
        fn assert_traits<T: Clone + Copy + std::fmt::Debug + Eq + PartialEq>() {}
        assert_traits::<MenuAction>();
        assert_eq!(MenuAction::Edit, MenuAction::Edit);
        assert_ne!(MenuAction::Delete, MenuAction::Dismiss);
    }

    #[test]
    fn menu_entries_fixed_order_and_text() {
        let zh = menu_entries(false, true);
        use MenuAction::*;
        assert_eq!(
            zh.map(|e| e.action),
            [
                CopyCode,
                Edit,
                TogglePin,
                Wait,
                CopyCommand,
                CopyLink,
                DownloadQr,
                Delete
            ]
        );
        assert_eq!(
            zh.map(|e| e.glyph),
            [
                ICON_COPY,
                ICON_EDIT,
                ICON_PIN,
                ICON_WAIT,
                ICON_COMMAND,
                ICON_LINK,
                ICON_DOWNLOAD,
                ICON_DELETE
            ]
        );
        assert_eq!(
            zh.map(|e| e.label),
            [
                "复制验证码",
                "编辑账户",
                "账户置顶",
                "等待下一组验证码",
                "复制 CLI 命令",
                "复制验证器链接（含密钥）",
                "下载二维码（含密钥）",
                "删除账户"
            ]
        );
        assert_eq!(zh.iter().filter(|entry| entry.danger).count(), 1);
        assert!(zh[7].danger);
        assert_eq!(menu_entries(true, true)[2].label, "取消账户置顶");
        assert_eq!(menu_entries(true, true)[2].glyph, ICON_UNPIN);
        assert_eq!(menu_entries(true, false)[2].label, "Unpin account");
        assert_eq!(menu_entries(true, false)[2].glyph, ICON_UNPIN);
        assert_eq!(
            menu_entries(false, false).map(|e| e.label),
            [
                "Copy code",
                "Edit account",
                "Pin account",
                "Wait for next code",
                "Copy CLI command",
                "Copy link (contains secret)",
                "Save QR code (contains secret)",
                "Delete account"
            ]
        );
    }

    fn menu_geometry(anchor: Point<Pixels>, viewport: Size<Pixels>) -> MenuGeometry {
        scaled_menu_geometry(anchor, viewport, 1., false)
    }

    #[test]
    fn menu_geometry_four_corners() {
        let screen = viewport(340., 560.);
        let top_left = menu_geometry(at(0., 0.), screen);
        assert_eq!(
            (top_left.left, top_left.top, top_left.width, top_left.height),
            (8., 8., MENU_WIDTH, MENU_NATURAL_HEIGHT)
        );

        let top_right = menu_geometry(at(340., 0.), screen);
        assert_eq!(
            (
                top_right.left,
                top_right.top,
                top_right.width,
                top_right.height
            ),
            (340. - MENU_WIDTH - 8., 8., MENU_WIDTH, MENU_NATURAL_HEIGHT)
        );

        let bottom_left = menu_geometry(at(0., 560.), screen);
        assert_eq!(
            (
                bottom_left.left,
                bottom_left.top,
                bottom_left.width,
                bottom_left.height
            ),
            (
                8.,
                560. - MENU_NATURAL_HEIGHT - 8.,
                MENU_WIDTH,
                MENU_NATURAL_HEIGHT
            )
        );

        let bottom_right = menu_geometry(at(340., 560.), screen);
        assert_eq!(
            (
                bottom_right.left,
                bottom_right.top,
                bottom_right.width,
                bottom_right.height
            ),
            (
                340. - MENU_WIDTH - 8.,
                560. - MENU_NATURAL_HEIGHT - 8.,
                MENU_WIDTH,
                MENU_NATURAL_HEIGHT
            )
        );

        let interior = menu_geometry(at(48., 100.), screen);
        assert_eq!((interior.left, interior.top), (48., 100.));
        // 标签携带密钥提示后，原 100px 锚点已无足够的右侧空间。
        let reversed = menu_geometry(at(100., 100.), screen);
        assert_eq!((reversed.left, reversed.top), (MENU_MARGIN, 100.));
        for font in [11., 13., 17.] {
            let scale = font / 13.;
            let (w, h) = (340. * scale, 400. * scale);
            let geometry = scaled_menu_geometry(at(w, h), viewport(w, h), scale, false);
            assert_inside(geometry, w, h);
            assert!(geometry.scroll_height >= MENU_CONTENT_HEIGHT);
        }
        for geometry in [top_left, top_right, bottom_left, bottom_right, interior] {
            assert_inside(geometry, 340., 560.);
        }
    }

    #[test]
    fn menu_geometry_tiny_viewports_never_overflow() {
        for (width, height) in [(120., 50.), (10., 10.), (0., 0.), (340., 20.)] {
            let geometry = menu_geometry(at(width, height), viewport(width, height));
            assert!(geometry.width <= MENU_WIDTH);
            assert!(geometry.height <= MENU_NATURAL_HEIGHT);
            assert_inside(geometry, width, height);
        }

        let narrow = menu_geometry(at(60., 25.), viewport(120., 50.));
        assert_eq!(
            (
                narrow.left,
                narrow.top,
                narrow.width,
                narrow.height,
                narrow.scroll_height
            ),
            (8., 8., 104., 34., 20.)
        );

        let empty = menu_geometry(at(5., 5.), viewport(10., 10.));
        assert_eq!(
            (empty.width, empty.height, empty.scroll_height),
            (0., 0., 0.)
        );
        assert_inside(empty, 10., 10.);
    }

    #[test]
    fn menu_geometry_scroll_height() {
        assert_eq!(MENU_NATURAL_HEIGHT, 284.);
        assert_eq!(MENU_CONTENT_HEIGHT, 270.);

        let normal = menu_geometry(at(100., 100.), viewport(340., 560.));
        assert_eq!(normal.height, MENU_NATURAL_HEIGHT);
        assert_eq!(normal.padding_y, MENU_PADDING_Y);
        assert_eq!(normal.scroll_height, MENU_CONTENT_HEIGHT);

        let short = menu_geometry(at(100., 400.), viewport(340., 150.));
        assert_eq!(short.height, 134.);
        assert_eq!(short.top, 8.);
        assert_eq!(short.top + short.height, 142.);
        assert_eq!(short.scroll_height, 120.);
        assert!(MENU_CONTENT_HEIGHT > short.scroll_height);

        let very_short = menu_geometry(at(0., 0.), viewport(340., 20.));
        assert_eq!(very_short.height, 4.);
        assert_eq!(very_short.padding_y, 1.);
        assert_eq!(very_short.scroll_height, 0.);
        assert_inside(very_short, 340., 20.);
    }

    #[test]
    fn menu_and_button_colors_respect_theme_contrast() {
        let light = Theme {
            panel: 0xf2f3f7ff,
            card: 0xffffffff,
            input: 0xf4f5faff,
            text: 0x1d1d2bff,
            code: 0xf0f1f8ff,
            accent: 0x5856d6ff,
        };
        let dark = Theme {
            panel: 0x1c1d26ff,
            card: 0x262735ff,
            input: 0x2b2d3dff,
            text: 0xf2f3f8ff,
            code: 0x1f2130ff,
            accent: 0x7c7af0ff,
        };
        for theme in [light, dark] {
            let colors = menu_colors(theme);
            assert_ne!(colors.hover & 0xff, 0);
            assert_ne!(colors.danger_hover & 0xff, 0);
            assert_ne!(colors.hover & 0xffffff00, colors.danger_hover & 0xffffff00);
            assert_ne!(colors.border & 0xff, 0);
            assert_ne!(colors.separator & 0xff, 0);
            // 透明叠色必须保留完整 RGB，不能把 24 位 RGB 当 32 位 RGBA 使用。
            assert_eq!(
                colors.hover & 0xffffff00,
                theme.accent & 0xffffff00,
                "menu hover must keep theme accent RGB channels"
            );
            assert_eq!(
                colors.danger_hover & 0xffffff00,
                colors.danger & 0xffffff00,
                "danger hover must keep danger RGB channels"
            );
            assert_eq!(
                colors.icon,
                theme::mix(theme.text, theme.card, 0.25),
                "menu icon must derive from theme text instead of fixed gray"
            );
            // 菜单图标与次要文字在卡片底色上保持可读。
            assert!(contrast_ratio(colors.icon, theme.card) >= 4.5);
            assert!(contrast_ratio(muted_text(theme), theme.card) >= 4.5);

            let cancel = dialog_button_colors(theme, false, false, colors.danger, colors.border);
            assert_ne!(cancel.hover_bg, cancel.bg);
            assert!(contrast_ratio(cancel.text, theme.card) >= 4.5);
            assert!(contrast_ratio(cancel.text, theme.input) >= 4.5);
            let danger = dialog_button_colors(theme, false, true, colors.danger, colors.border);
            assert_eq!(danger.text, colors.danger);
            assert_eq!(danger.border, colors.danger);
            assert_ne!(danger.hover_bg & 0xff, danger.bg & 0xff);
            let busy = dialog_button_colors(theme, true, true, colors.danger, colors.border);
            assert_ne!(busy.text, colors.danger);
            assert!(contrast_ratio(busy.text, theme.card) >= 4.5);
            assert_eq!(busy.bg, theme.input);
            assert_eq!(busy.hover_bg, theme.input);
        }
        // 高对比主题（黑底黄字）下菜单图标与悬停色必须跟随系统色，不能用固定灰遮挡。
        let high_contrast = Theme {
            panel: 0x000000ff,
            card: 0x000000ff,
            input: 0x000000ff,
            text: 0xffff00ff,
            code: 0x000000ff,
            accent: 0x00ffffff,
        };
        let hc = menu_colors(high_contrast);
        assert_eq!(
            hc.icon,
            theme::mix(high_contrast.text, high_contrast.card, 0.25)
        );
        assert_ne!(hc.icon, 0xb9bbd0ff);
        assert_ne!(hc.icon, 0x5c5e70ff);
        assert!(contrast_ratio(hc.icon, high_contrast.card) >= 7.0);
        assert_eq!(hc.hover & 0xffffff00, high_contrast.accent & 0xffffff00);
        assert_eq!(CONFIRM_BUTTON_HEIGHT, 32.);
        assert_eq!(MENU_INNER_PADDING_X, 4.);
        assert_eq!(MENU_ROW_RADIUS, 6.);
    }

    fn contrast_ratio(foreground: u32, background: u32) -> f32 {
        let luminance = |color: u32| {
            let channel = |shift: u32| {
                let value = ((color >> shift) & 0xff) as f32 / 255.;
                if value <= 0.03928 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(24) + 0.7152 * channel(16) + 0.0722 * channel(8)
        };
        let a = luminance(foreground);
        let b = luminance(background);
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn danger_colors_follow_theme_luminance() {
        let light = Theme {
            panel: 0xf2f3f7ff,
            card: 0xffffffff,
            input: 0xf4f5faff,
            text: 0x1d1d2bff,
            code: 0xf0f1f8ff,
            accent: 0x5856d6ff,
        };
        let dark = Theme {
            panel: 0x1c1d26ff,
            card: 0x262735ff,
            input: 0x2b2d3dff,
            text: 0xf2f3f8ff,
            code: 0x1f2130ff,
            accent: 0x7c7af0ff,
        };
        assert!(!is_dark(light));
        assert!(is_dark(dark));
        assert_eq!(danger_color(light), 0xb42318ff);
        assert_eq!(danger_color(dark), 0xff918dff);
    }
    #[test]
    fn group_menu_action_derives_and_entries() {
        fn assert_traits<T: Clone + Copy + std::fmt::Debug + Eq + PartialEq>() {}
        assert_traits::<GroupMenuAction>();
        assert_ne!(GroupMenuAction::Grouped, GroupMenuAction::Flat);

        let grouped = group_menu_entries(true, true, true);
        assert_eq!(
            grouped.iter().map(|entry| entry.action).collect::<Vec<_>>(),
            vec![
                GroupMenuAction::Grouped,
                GroupMenuAction::Flat,
                GroupMenuAction::ExpandAll,
                GroupMenuAction::CollapseAll,
            ]
        );
        assert_eq!(
            grouped.iter().map(|entry| entry.label).collect::<Vec<_>>(),
            vec!["按服务商分组", "平铺列表", "全部展开", "全部折叠"]
        );
        assert!(grouped[0].selected);
        assert!(!grouped[1].selected);
        assert!(!grouped[2].selected && !grouped[3].selected);

        let flat = group_menu_entries(false, true, false);
        assert_eq!(
            flat.iter().map(|entry| entry.label).collect::<Vec<_>>(),
            vec![
                "Group by service",
                "Flat list",
                "Expand all",
                "Collapse all"
            ]
        );
        assert!(!flat[0].selected);
        assert!(flat[1].selected);

        // 无可用组头时隐藏批量展开/折叠两项，当前视图选中标志仍存在。
        let no_headers = group_menu_entries(true, false, true);
        assert_eq!(no_headers.len(), 2);
        assert!(no_headers[0].selected);
        assert_eq!(
            no_headers
                .iter()
                .map(|entry| entry.action)
                .collect::<Vec<_>>(),
            vec![GroupMenuAction::Grouped, GroupMenuAction::Flat]
        );
    }

    #[test]
    fn group_menu_geometry_fits_edges_and_tiny_viewports() {
        let (rows, separators, height) = group_menu_layout(true);
        assert_eq!((rows, separators, height), (4, 1, 141.));
        let (rows, separators, height) = group_menu_layout(false);
        assert_eq!((rows, separators, height), (2, 0, 74.));

        let screen = viewport(340., 560.);
        let from_corner = group_menu_geometry(at(320., 530.), screen, true, 1.);
        assert_eq!(from_corner.left, 320. - GROUP_MENU_WIDTH);
        assert_eq!(from_corner.top, 530. - 141.);
        assert_eq!(from_corner.width, GROUP_MENU_WIDTH);
        assert_eq!(from_corner.height, 141.);
        assert_eq!(from_corner.padding_y, GROUP_MENU_PADDING_Y);
        assert_eq!(from_corner.scroll_height, 127.);
        assert_inside(from_corner, 340., 560.);

        let clipped = group_menu_geometry(at(10., 10.), viewport(120., 100.), true, 1.);
        assert_eq!(clipped.width, 104.);
        assert_eq!(clipped.height, 84.);
        assert_eq!(clipped.left, 8.);
        assert_eq!(clipped.top, 8.);
        assert_inside(clipped, 120., 100.);

        for (width, height) in [(0., 0.), (10., 10.), (168., 20.)] {
            let geometry =
                group_menu_geometry(at(width, height), viewport(width, height), true, 1.);
            assert_inside(geometry, width, height);
            assert!(geometry.width <= GROUP_MENU_WIDTH);
            assert!(geometry.height <= 141.);
        }
    }

    #[test]
    fn tooltip_colors_are_legible_in_all_themes() {
        let light = Theme {
            panel: 0xf2f3f7ff,
            card: 0xffffffff,
            input: 0xf4f5faff,
            text: 0x1d1d2bff,
            code: 0xf0f1f8ff,
            accent: 0x5856d6ff,
        };
        let dark = Theme {
            panel: 0x1c1d26ff,
            card: 0x262735ff,
            input: 0x2b2d3dff,
            text: 0xf2f3f8ff,
            code: 0x1f2130ff,
            accent: 0x7c7af0ff,
        };
        for (theme, dark_mode) in [(light, false), (dark, true)] {
            let (bg, fg, _) = tooltip_colors(dark_mode, false, theme);
            assert!(contrast_ratio(fg, bg) >= 4.5);
        }
        let high_contrast = Theme {
            panel: 0x000000ff,
            card: 0x000000ff,
            input: 0x000000ff,
            text: 0xffff00ff,
            code: 0x000000ff,
            accent: 0x00ffffff,
        };
        let (bg, fg, border) = tooltip_colors(false, true, high_contrast);
        assert_eq!(bg, high_contrast.card);
        assert_eq!(fg, high_contrast.text);
        assert_eq!(border, high_contrast.text);
        assert!(contrast_ratio(fg, bg) >= 7.0);
    }
}
