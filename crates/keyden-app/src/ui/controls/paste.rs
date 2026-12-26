// 多行粘贴区：保留原始多行文本，仅统一换行；单实体自绘可见行，不为每行创建实体。
// 参考 gpui 0.3.0 examples/input.rs 的 EntityInputHandler / ElementInputHandler 用法。

use std::ops::Range;

use gpui::{
    actions, div, fill, point, prelude::*, px, relative, rgba, size, App, Bounds, ClipboardItem,
    ContentMask, Context, CursorStyle, Element, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Render, ScrollEvent,
    ShapedLine, SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
};
use unicode_segmentation::UnicodeSegmentation;

use super::selection::{bytes_to_utf16, utf16_to_bytes};
use crate::ui::theme::{InteractionGuard, TEXT_FONT_FAMILY};

actions!(
    keyden_paste,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        Paste,
        Enter,
    ]
);

/// 键盘上下文：与单行输入框隔离。
const KEY_CONTEXT: &str = "KeydenPaste";
/// 文本上限：1 MiB（规范化后的 UTF-8 字节数）。
const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// 字体族：统一引用主题的微软雅黑常量。
const TEXT_FONT: &str = TEXT_FONT_FAMILY;
/// 字号（逻辑像素）。
const FONT_SIZE: f32 = 12.;
/// 行高（逻辑像素）。
const LINE_HEIGHT: f32 = 20.;
/// 100% 字号时初始约三行半，剩余空间优先留给入口、说明和固定操作栏。
const MIN_HEIGHT: f32 = 96.;
const OTHER_CONTROLS_HEIGHT: f32 = 422.;
/// 内边距（逻辑像素）。
const PADDING: f32 = 10.;
/// 圆角（逻辑像素）。
const CORNER_RADIUS: f32 = 10.;
/// 边框宽度（逻辑像素）。
const BORDER_WIDTH: f32 = 1.;
const INSET: f32 = 2. * (PADDING + BORDER_WIDTH);
/// 光标宽度（逻辑像素）。
const CURSOR_WIDTH: f32 = 1.;
/// 占位文字透明度。
const PLACEHOLDER_ALPHA: u32 = 0x99;
/// 选区透明度。
const SELECTION_ALPHA: u32 = 0x44;
/// 中文空态文案。
const PLACEHOLDER_ZH: &str = "每行一条，可批量添加";
/// 英文空态文案。
const PLACEHOLDER_EN: &str = "One key or link per line";
/// 中文超限提示（固定文案，不包含输入内容）。
const LIMIT_HINT_ZH: &str = "输入超过 1 MiB 上限，本次修改未生效";
/// 英文超限提示（固定文案，不包含输入内容）。
const LIMIT_HINT_EN: &str = "Input exceeds the 1 MiB limit; change rejected";

/// 绑定多行粘贴区按键；使用独立上下文避免影响单行输入框。
pub fn bind_keys(cx: &mut gpui::App) {
    let context = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("shift-home", SelectHome, context),
        KeyBinding::new("shift-end", SelectEnd, context),
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("ctrl-v", Paste, context),
        KeyBinding::new("enter", Enter, context),
    ]);
}

/// 可见行布局快照：仅保存当前视口内已绘制的行。
struct LineLayoutInfo {
    line_index: usize,
    /// 行内容在原文中的 UTF-8 字节范围（不含换行符）。
    range: Range<usize>,
    shape: Option<ShapedLine>,
    /// 该行当前横向滚动量。
    scroll_x: Pixels,
}

/// 纯编辑结果：新文本与插入范围（规范化后的字节范围）。
struct EditResult {
    content: String,
    inserted: Range<usize>,
}

/// 纯编辑失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditError {
    InvalidRange,
    TooLarge,
}

/// 编辑提交状态。
enum EditStatus {
    Applied(Range<usize>),
    TooLarge,
    Invalid,
}

/// 多行粘贴区实体。
pub struct PasteBox {
    focus_handle: FocusHandle,
    content: String,
    revision: u64,
    zh: bool,
    theme: crate::ui::theme::Theme,
    dark: bool,
    scale: f32,
    /// 规范化后的逻辑行数，空文本为 1 行。
    line_count: usize,
    /// UTF-8 字节范围，始终位于字符边界。
    selected_range: Range<usize>,
    selection_reversed: bool,
    /// 输入法组合区域（UTF-8 字节范围）。
    marked_range: Option<Range<usize>>,
    /// 垂直滚动量（像素，向下为正）。
    scroll_y: f32,
    /// 插入点所在行的横向滚动量（像素）。
    scroll_x: f32,
    scroll_x_line: usize,
    /// 是否需要在本帧把插入点滚入视口。
    reveal_cursor: bool,
    /// 最近一次变更是否因超过 1 MiB 被整次拒绝。
    limit_exceeded: bool,
    is_selecting: bool,
    last_bounds: Option<Bounds<Pixels>>,
    last_scroll_y: f32,
    last_viewport_height: f32,
    visible_lines: Vec<LineLayoutInfo>,
}

impl PasteBox {
    /// 创建空的多行粘贴区。
    pub fn new(
        zh: bool,
        theme: crate::ui::theme::Theme,
        dark: bool,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
            content: String::new(),
            revision: 0,
            zh,
            theme,
            dark,
            scale,
            line_count: 1,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            scroll_y: 0.,
            scroll_x: 0.,
            scroll_x_line: 0,
            reveal_cursor: false,
            limit_exceeded: false,
            is_selecting: false,
            last_bounds: None,
            last_scroll_y: 0.,
            last_viewport_height: MIN_HEIGHT * scale - INSET,
            visible_lines: Vec::new(),
        }
    }

    /// 返回当前规范化后的多行文本。
    pub fn text(&self) -> &str {
        &self.content
    }

    /// 仅实际编辑变更修订号，移动光标和滚动不影响在途解析。
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// 是否处于输入法组合态。
    pub fn composing(&self) -> bool {
        self.marked_range.is_some()
    }

    /// 是否正在拖选文本或存在非空选区。
    pub fn selecting(&self) -> bool {
        self.is_selecting || !self.selected_range.is_empty()
    }

    /// 是否处于编辑保护态：持有焦点且已有输入或选区。
    pub fn editing(&self, window: &Window) -> bool {
        editing_active(
            self.focus_handle.is_focused(window),
            !self.content.is_empty(),
            self.selecting(),
        )
    }

    /// 读取粘贴区的页内交互保护条件。
    pub fn interaction_guard(&self, window: &Window) -> InteractionGuard {
        InteractionGuard {
            dragging: self.is_selecting,
            editing: self.editing(window),
            composing: self.composing(),
            ..InteractionGuard::default()
        }
    }

    /// 清空文本、选区、组合态、滚动位置与超限提示。
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        let already_empty = self.content.is_empty()
            && self.selected_range.is_empty()
            && self.marked_range.is_none()
            && self.scroll_y == 0.
            && self.scroll_x == 0.
            && self.scroll_x_line == 0
            && !self.reveal_cursor
            && !self.limit_exceeded
            && !self.is_selecting;
        if !self.content.is_empty() {
            self.revision = self.revision.wrapping_add(1);
            self.content.clear();
        }
        self.line_count = 1;
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_y = 0.;
        self.scroll_x = 0.;
        self.scroll_x_line = 0;
        self.reveal_cursor = false;
        self.limit_exceeded = false;
        self.is_selecting = false;
        self.last_bounds = None;
        self.last_scroll_y = 0.;
        self.visible_lines.clear();
        if !already_empty {
            cx.notify();
        }
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(index, _)| (index < offset).then_some(index))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(index, _)| (index > offset).then_some(index))
            .unwrap_or(self.content.len())
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.reveal_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.reveal_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        self.reveal_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let range = line_bounds_at(&self.content, self.cursor_offset());
        self.move_to(range.start, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let range = line_bounds_at(&self.content, self.cursor_offset());
        self.move_to(range.end, window, cx);
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        let range = line_bounds_at(&self.content, self.cursor_offset());
        self.select_to(range.start, window, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        let range = line_bounds_at(&self.content, self.cursor_offset());
        self.select_to(range.end, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        let range = if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            let previous = self.previous_boundary(cursor);
            if previous == cursor {
                window.play_system_bell();
                return;
            }
            previous..cursor
        } else {
            self.selected_range.clone()
        };
        self.replace_bytes(range, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        let range = if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            let next = self.next_boundary(cursor);
            if next == cursor {
                window.play_system_bell();
                return;
            }
            cursor..next
        } else {
            self.selected_range.clone()
        };
        self.replace_bytes(range, "", window, cx);
    }

    fn enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if self.composing() {
            return;
        }
        let target = replacement_range(self.marked_range.as_ref(), &self.selected_range);
        self.replace_bytes(target, "\n", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(&text, window, cx);
        }
    }

    fn paste_text(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = replacement_range(self.marked_range.as_ref(), &self.selected_range);
        self.replace_bytes(target, raw, window, cx);
    }

    /// 提交一次编辑：规范化换行并检查 1 MiB 上限；超限时保持原状态不变。
    fn commit_edit(&mut self, range: Range<usize>, raw: &str) -> EditStatus {
        match compute_edit(&self.content, range, raw) {
            Ok(result) => {
                self.content = result.content;
                self.revision = self.revision.wrapping_add(1);
                self.line_count = count_lines(&self.content);
                self.limit_exceeded = false;
                self.reveal_cursor = true;
                EditStatus::Applied(result.inserted)
            }
            Err(EditError::TooLarge) => {
                self.limit_exceeded = true;
                EditStatus::TooLarge
            }
            Err(EditError::InvalidRange) => EditStatus::Invalid,
        }
    }

    /// 用文本替换指定范围并清除组合态；拒绝时只更新固定提示。
    fn replace_bytes(
        &mut self,
        range: Range<usize>,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.commit_edit(range, raw) {
            EditStatus::Applied(inserted) => {
                let end = inserted.end;
                self.selected_range = end..end;
                self.selection_reversed = false;
                self.marked_range = None;
                window.notify_text_input_changed(&self.focus_handle);
                window.notify_text_selection_changed(&self.focus_handle);
                cx.notify();
            }
            EditStatus::TooLarge => cx.notify(),
            EditStatus::Invalid => {}
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.is_selecting = true;
        window.request_virtual_keyboard();
        let offset = self.index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.select_to(offset, window, cx);
        } else {
            self.move_to(offset, window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            let offset = self.index_for_mouse_position(event.position);
            self.select_to(offset, window, cx);
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let line_height = LINE_HEIGHT * self.scale;
        let delta = event.delta.pixel_delta(px(line_height));
        let max_scroll = (self.line_count as f32 * line_height - self.last_viewport_height).max(0.);
        let next = (self.scroll_y - delta.y.as_f32()).clamp(0., max_scroll);
        if (next - self.scroll_y).abs() > f32::EPSILON {
            self.scroll_y = next;
            self.reveal_cursor = false;
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// 按窗口坐标计算鼠标落点对应的 UTF-8 字节位置。
    fn index_for_mouse_position(&self, position: gpui::Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let Some(bounds) = self.last_bounds.as_ref() else {
            return self.cursor_offset();
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        let local_y = (position.y - bounds.top()).as_f32() + self.last_scroll_y;
        let line_index = ((local_y / (LINE_HEIGHT * self.scale)).floor().max(0.) as usize)
            .min(self.line_count.saturating_sub(1));
        if let Some(line) = self.find_visible_line(line_index) {
            let local_x = position.x - bounds.left() + line.scroll_x;
            let local_byte = match line.shape.as_ref() {
                Some(shape) => shape.closest_index_for_x(local_x),
                None => 0,
            };
            let line_len = line.range.end - line.range.start;
            let clamped = local_byte.min(line_len);
            if self.content.is_char_boundary(line.range.start + clamped) {
                return line.range.start + clamped;
            }
        }
        let line_start = line_start_offset(&self.content, line_index);
        if position.x < bounds.left() {
            line_start
        } else {
            line_end_offset(&self.content, line_start)
        }
    }

    /// 查找当前可见且仍与文本一致的行布局。
    fn find_visible_line(&self, line_index: usize) -> Option<&LineLayoutInfo> {
        self.visible_lines
            .iter()
            .find(|line| line.line_index == line_index && self.line_layout_matches(line))
    }

    fn line_layout_matches(&self, line: &LineLayoutInfo) -> bool {
        let Some(slice) = self.content.get(line.range.clone()) else {
            return false;
        };
        match line.shape.as_ref() {
            Some(shape) => shape.text.as_str() == slice,
            None => slice.is_empty(),
        }
    }

    /// 为窗口坐标输入法查询返回内容 UTF-8 字节位置。
    fn content_index_for_window_point(&self, position: gpui::Point<Pixels>) -> Option<usize> {
        let local = self.last_bounds?.localize(&position)?;
        if self.content.is_empty() {
            return Some(0);
        }
        let local_y = local.y.as_f32() + self.last_scroll_y;
        let line_index = ((local_y / (LINE_HEIGHT * self.scale)).floor().max(0.) as usize)
            .min(self.line_count.saturating_sub(1));
        let line = self.find_visible_line(line_index)?;
        let local_x = local.x + line.scroll_x;
        let local_byte = match line.shape.as_ref() {
            Some(shape) => shape.closest_index_for_x(local_x),
            None => 0,
        };
        let line_len = line.range.end - line.range.start;
        let clamped = local_byte.min(line_len);
        let byte = line.range.start + clamped;
        self.content.is_char_boundary(byte).then_some(byte)
    }

    /// 将内容字节范围映射为当前视口内的窗口矩形列表；逐行返回。
    fn range_rects(
        &self,
        range: Range<usize>,
        element_bounds: Bounds<Pixels>,
    ) -> Vec<Bounds<Pixels>> {
        let line_height = LINE_HEIGHT * self.scale;
        if self.content.is_empty() {
            if range.start == 0 && range.end == 0 {
                return vec![Bounds::from_corners(
                    point(element_bounds.left(), element_bounds.top()),
                    point(
                        element_bounds.left(),
                        element_bounds.top() + px(line_height),
                    ),
                )];
            }
            return Vec::new();
        }
        let mut rects = Vec::new();
        for line in &self.visible_lines {
            if !self.line_layout_matches(line) {
                continue;
            }
            if range.end < line.range.start || range.start > line.range.end {
                continue;
            }
            let start = range.start.max(line.range.start).min(line.range.end);
            let end = range.end.max(line.range.start).min(line.range.end);
            let line_len = line.range.end - line.range.start;
            let local_start = (start - line.range.start).min(line_len);
            let local_end = (end - line.range.start).min(line_len);
            let (x_start, x_end) = match line.shape.as_ref() {
                Some(shape) => (shape.x_for_index(local_start), shape.x_for_index(local_end)),
                None => (px(0.), px(0.)),
            };
            let top = element_bounds.top()
                + px(line.line_index as f32 * line_height - self.last_scroll_y);
            let bottom = top + px(line_height);
            rects.push(Bounds::from_corners(
                point(element_bounds.left() + x_start - line.scroll_x, top),
                point(element_bounds.left() + x_end - line.scroll_x, bottom),
            ));
        }
        rects
    }
}

impl EntityInputHandler for PasteBox {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = utf16_to_bytes(&self.content, range_utf16)?;
        *adjusted_range = bytes_to_utf16(&self.content, range.clone());
        self.content.get(range).map(str::to_owned)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let range = bytes_to_utf16(&self.content, self.selected_range.clone())?;
        Some(UTF16Selection {
            range,
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let range = self.marked_range.clone()?;
        bytes_to_utf16(&self.content, range)
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.take().is_some() {
            window.notify_text_input_changed(&self.focus_handle);
            cx.notify();
        }
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.paste_text(&text, window, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = match range_utf16 {
            Some(range) => match utf16_to_bytes(&self.content, range) {
                Some(range) => range,
                None => return,
            },
            None => self
                .marked_range
                .clone()
                .unwrap_or_else(|| self.selected_range.clone()),
        };
        self.replace_bytes(range, new_text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = match range_utf16 {
            Some(range) => match utf16_to_bytes(&self.content, range) {
                Some(range) => range,
                None => return,
            },
            None => self
                .marked_range
                .clone()
                .unwrap_or_else(|| self.selected_range.clone()),
        };
        match self.commit_edit(range, new_text) {
            EditStatus::Applied(inserted) => {
                self.marked_range = if inserted.is_empty() {
                    None
                } else {
                    Some(inserted.clone())
                };
                let selected = {
                    let inserted_text = &self.content[inserted.clone()];
                    let inserted_len_utf16 = inserted_text.encode_utf16().count();
                    new_selected_range_utf16.and_then(|selected| {
                        let start = selected.start.min(inserted_len_utf16);
                        let end = selected.end.min(inserted_len_utf16);
                        utf16_to_bytes(inserted_text, start..end).map(|relative| {
                            inserted.start + relative.start..inserted.start + relative.end
                        })
                    })
                };
                let end = inserted.end;
                self.selected_range = selected.unwrap_or(end..end);
                self.selection_reversed = false;
                window.notify_text_input_changed(&self.focus_handle);
                cx.notify();
            }
            EditStatus::TooLarge => cx.notify(),
            EditStatus::Invalid => {}
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = utf16_to_bytes(&self.content, range_utf16)?;
        let rects = self.range_rects(range, element_bounds);
        let first = rects.first()?;
        let mut left = first.left();
        let mut top = first.top();
        let mut right = first.right();
        let mut bottom = first.bottom();
        for rect in rects.iter().skip(1) {
            left = left.min(rect.left());
            top = top.min(rect.top());
            right = right.max(rect.right());
            bottom = bottom.max(rect.bottom());
        }
        Some(Bounds::from_corners(point(left, top), point(right, bottom)))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        let Some(range) = utf16_to_bytes(&self.content, range_utf16) else {
            return Vec::new();
        };
        self.range_rects(range, element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        position: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let byte = self.content_index_for_window_point(position)?;
        bytes_to_utf16(&self.content, byte..byte).map(|range| range.start)
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(range) = utf16_to_bytes(&self.content, range_utf16) else {
            return;
        };
        self.selected_range = range;
        self.selection_reversed = false;
        self.reveal_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }
}

impl Focusable for PasteBox {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

struct PasteElement {
    input: Entity<PasteBox>,
}

struct PrepaintState {
    lines: Vec<LineLayoutInfo>,
    selection: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
    scroll_y: f32,
    scroll_x: f32,
    scroll_x_line: usize,
}

impl Element for PasteElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        style.flex_grow = 1.;
        style.flex_shrink = 1.;
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let viewport_height = bounds.size.height.as_f32().max(1.);
        let line_count = input.line_count.max(1);
        let line_height = LINE_HEIGHT * input.scale;
        let max_scroll_y = (line_count as f32 * line_height - viewport_height).max(0.);
        let mut scroll_y = input.scroll_y.clamp(0., max_scroll_y);
        let cursor_offset = input.cursor_offset();
        let cursor_line =
            line_index_at(&input.content, cursor_offset).min(line_count.saturating_sub(1));

        if input.reveal_cursor {
            let cursor_top = cursor_line as f32 * line_height;
            let cursor_bottom = cursor_top + line_height;
            if cursor_top < scroll_y {
                scroll_y = cursor_top;
            } else if cursor_bottom > scroll_y + viewport_height {
                let needed = cursor_bottom - viewport_height;
                scroll_y = (needed / line_height).ceil() * line_height;
            }
            scroll_y = scroll_y.clamp(0., max_scroll_y);
        }

        let first_line =
            ((scroll_y / line_height).floor().max(0.) as usize).min(line_count.saturating_sub(1));
        let last_line = (((scroll_y + viewport_height) / line_height).ceil() as usize)
            .max(first_line + 1)
            .min(line_count);

        let theme = input.theme;
        let text_color: gpui::Hsla = rgba(theme.text).into();
        let placeholder_color: gpui::Hsla = rgba(if theme.high_contrast() {
            theme.text
        } else {
            with_alpha(theme.text, PLACEHOLDER_ALPHA)
        })
        .into();
        let style = window.text_style();
        let mut font = style.font();
        font.family = TEXT_FONT.into();
        let available_width = bounds.size.width;

        let mut scroll_x = input.scroll_x;
        let mut scroll_x_line = input.scroll_x_line;
        let mut lines = Vec::with_capacity(last_line.saturating_sub(first_line));
        let mut selection_quads = Vec::new();
        let mut cursor_quad = None;
        let focused = input.focus_handle.is_focused(window);

        let mut line_start = line_start_offset(&input.content, first_line);
        for line_index in first_line..last_line {
            let line_end = line_end_offset(&input.content, line_start);
            let line_slice = &input.content[line_start..line_end];
            let is_placeholder = input.content.is_empty() && line_index == 0;
            let (display_text, display_color): (SharedString, gpui::Hsla) = if is_placeholder {
                let placeholder = if input.zh {
                    PLACEHOLDER_ZH
                } else {
                    PLACEHOLDER_EN
                };
                (placeholder.into(), placeholder_color)
            } else {
                (line_slice.into(), text_color)
            };

            let shape = if display_text.is_empty() {
                None
            } else {
                let run = TextRun {
                    len: display_text.len(),
                    font: font.clone(),
                    color: display_color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let marked_local = input.marked_range.as_ref().and_then(|marked| {
                    if is_placeholder || marked.end <= line_start || marked.start >= line_end {
                        return None;
                    }
                    let start = marked.start.max(line_start) - line_start;
                    let end = marked.end.min(line_end) - line_start;
                    (start < end).then_some(start..end)
                });
                let runs: Vec<TextRun> = match marked_local {
                    Some(marked) => vec![
                        TextRun {
                            len: marked.start,
                            ..run.clone()
                        },
                        TextRun {
                            len: marked.end - marked.start,
                            underline: Some(UnderlineStyle {
                                color: Some(display_color),
                                thickness: px(1.),
                                wavy: false,
                            }),
                            ..run.clone()
                        },
                        TextRun {
                            len: display_text.len() - marked.end,
                            ..run
                        },
                    ]
                    .into_iter()
                    .filter(|run| run.len > 0)
                    .collect(),
                    None => vec![run],
                };
                Some(window.text_system().shape_line(
                    display_text,
                    px(FONT_SIZE * input.scale),
                    &runs,
                    None,
                ))
            };

            let mut line_scroll_x = px(0.);
            if line_index == cursor_line {
                let base_scroll = if input.scroll_x_line == cursor_line {
                    input.scroll_x
                } else {
                    0.
                };
                let base_width = shape.as_ref().map_or(px(0.), |shape| shape.width());
                let max_scroll_x = (base_width + px(CURSOR_WIDTH) - available_width).max(px(0.));
                let mut x = px(base_scroll).max(px(0.)).min(max_scroll_x);
                if let Some(shape) = shape.as_ref() {
                    if available_width > px(0.) {
                        let line_len = line_end - line_start;
                        let local_cursor = cursor_offset.saturating_sub(line_start).min(line_len);
                        if input.content.is_char_boundary(line_start + local_cursor) {
                            let caret_x = shape.x_for_index(local_cursor);
                            let caret_right = caret_x + px(CURSOR_WIDTH);
                            if caret_x < x {
                                x = caret_x;
                            } else if caret_right > x + available_width {
                                x = caret_right - available_width;
                            }
                            x = x.max(px(0.)).min(max_scroll_x);
                        }
                    }
                }
                line_scroll_x = x;
                scroll_x = x.as_f32();
                scroll_x_line = line_index;
            }

            if focused && !input.selected_range.is_empty() {
                if let Some(shape) = shape.as_ref() {
                    let line_len = line_end - line_start;
                    if input.selected_range.end >= line_start
                        && input.selected_range.start <= line_end
                    {
                        let start =
                            input.selected_range.start.max(line_start).min(line_end) - line_start;
                        let end =
                            input.selected_range.end.max(line_start).min(line_end) - line_start;
                        if start <= line_len && end <= line_len && start < end {
                            let start_x = shape.x_for_index(start) - line_scroll_x;
                            let end_x = shape.x_for_index(end) - line_scroll_x;
                            if end_x > start_x {
                                let top =
                                    bounds.top() + px(line_index as f32 * line_height - scroll_y);
                                selection_quads.push(fill(
                                    Bounds::from_corners(
                                        point(bounds.left() + start_x, top),
                                        point(bounds.left() + end_x, top + px(line_height)),
                                    ),
                                    rgba(with_alpha(theme.accent, SELECTION_ALPHA)),
                                ));
                            }
                        }
                    }
                }
            }

            if focused
                && input.selected_range.is_empty()
                && line_index == cursor_line
                && cursor_quad.is_none()
            {
                let line_len = line_end - line_start;
                let local_cursor = cursor_offset.saturating_sub(line_start).min(line_len);
                let caret_x = match shape.as_ref() {
                    Some(shape) if input.content.is_char_boundary(line_start + local_cursor) => {
                        shape.x_for_index(local_cursor)
                    }
                    Some(_) => px(0.),
                    None => px(0.),
                };
                let top = bounds.top() + px(line_index as f32 * line_height - scroll_y);
                cursor_quad = Some(fill(
                    Bounds::new(
                        point(bounds.left() + caret_x - line_scroll_x, top),
                        size(px(CURSOR_WIDTH), px(line_height)),
                    ),
                    rgba(theme.accent),
                ));
            }

            lines.push(LineLayoutInfo {
                line_index,
                range: line_start..line_end,
                shape,
                scroll_x: line_scroll_x,
            });

            if line_index + 1 >= line_count {
                break;
            }
            line_start = line_end + 1;
        }

        PrepaintState {
            lines,
            selection: selection_quads,
            cursor: cursor_quad,
            scroll_y,
            scroll_x,
            scroll_x_line,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        let line_height = LINE_HEIGHT * self.input.read(cx).scale;
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let scroll_y = prepaint.scroll_y;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for selection in prepaint.selection.drain(..) {
                window.paint_quad(selection);
            }
            for line in &prepaint.lines {
                let Some(shape) = line.shape.as_ref() else {
                    continue;
                };
                let top = bounds.top() + px(line.line_index as f32 * line_height - scroll_y);
                let origin = point(bounds.left() - line.scroll_x, top);
                if shape
                    .paint(origin, px(line_height), TextAlign::Left, None, window, cx)
                    .is_err()
                {
                    eprintln!("keyden: 多行输入绘制失败");
                    break;
                }
            }
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        });

        let lines = std::mem::take(&mut prepaint.lines);
        let scroll_x = prepaint.scroll_x;
        let scroll_x_line = prepaint.scroll_x_line;
        let viewport_height = bounds.size.height.as_f32();
        self.input.update(cx, |input, _cx| {
            input.visible_lines = lines;
            input.last_bounds = Some(bounds);
            input.last_scroll_y = scroll_y;
            input.last_viewport_height = viewport_height;
            input.scroll_y = scroll_y;
            input.scroll_x = scroll_x;
            input.scroll_x_line = scroll_x_line;
            input.reveal_cursor = false;
        });
    }
}

/// 编辑保护判定：仅聚焦状态下的非空内容或选区成立。
fn editing_active(focused: bool, has_content: bool, selecting: bool) -> bool {
    focused && (has_content || selecting)
}

pub(crate) fn short_viewport(viewport: f32, scale: f32) -> bool {
    viewport < (OTHER_CONTROLS_HEIGHT + MIN_HEIGHT) * scale
}

fn paste_height(lines: usize, scale: f32, viewport: f32) -> f32 {
    let min = MIN_HEIGHT * scale;
    let reserve = if short_viewport(viewport, scale) {
        320.
    } else {
        OTHER_CONTROLS_HEIGHT
    };
    let max = (viewport - reserve * scale).max(min);
    (lines as f32 * LINE_HEIGHT * scale + INSET).clamp(min, max)
}

impl Render for PasteBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        // 失焦时清理残留的选区拖动标记，避免保护状态悬挂。
        if self.is_selecting && !focused {
            self.is_selecting = false;
        }
        let theme = self.theme;
        let border_color = if focused {
            theme.accent
        } else if theme.high_contrast() {
            theme.text
        } else {
            crate::ui::theme::button_border_color(self.dark)
        };
        let mut view = div()
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .h(px(paste_height(
                self.line_count,
                self.scale,
                window.viewport_size().height.as_f32(),
            )))
            .p(px(PADDING))
            .rounded(px(CORNER_RADIUS))
            .overflow_hidden()
            .bg(rgba(theme.input))
            .border_1()
            .border_color(rgba(border_color))
            .font_family(TEXT_FONT)
            .text_size(px(FONT_SIZE * self.scale))
            .line_height(px(LINE_HEIGHT * self.scale))
            .text_color(rgba(theme.text))
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .tab_index(0)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::enter))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(PasteElement { input: cx.entity() });
        if self.limit_exceeded {
            let hint = if self.zh {
                LIMIT_HINT_ZH
            } else {
                LIMIT_HINT_EN
            };
            view = view.child(
                div()
                    .absolute()
                    .bottom(px(2.))
                    .right(px(6.))
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .bg(rgba(theme.input))
                    .text_size(px(11. * self.scale))
                    .line_height(px(14. * self.scale))
                    .text_color(rgba(theme.accent))
                    .child(hint),
            );
        }
        view
    }
}

/// 将 0xRRGGBBAA 颜色的 alpha 替换为指定值。
fn with_alpha(color: u32, alpha: u32) -> u32 {
    (color & 0xffff_ff00) | (alpha & 0xff)
}

/// 将 CRLF、CR 统一为 LF，其余字符（含制表符与尾随空格）原样保留。
fn normalize_newlines(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            other => out.push(other),
        }
    }
    out
}

/// 规范化换行并在输出超过 `max_bytes` 时立即失败，避免超大输入整份分配。
fn normalize_newlines_bounded(raw: &str, max_bytes: usize) -> Result<String, EditError> {
    if raw.len() <= max_bytes {
        return Ok(normalize_newlines(raw));
    }
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        let normalized = match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                '\n'
            }
            other => other,
        };
        if out.len() + normalized.len_utf8() > max_bytes {
            return Err(EditError::TooLarge);
        }
        out.push(normalized);
    }
    Ok(out)
}

/// 计算替换后的完整文本并检查范围合法性与 1 MiB 上限（UTF-8 字节）。
fn compute_edit(content: &str, range: Range<usize>, raw: &str) -> Result<EditResult, EditError> {
    if range.start > range.end
        || range.end > content.len()
        || !content.is_char_boundary(range.start)
        || !content.is_char_boundary(range.end)
    {
        return Err(EditError::InvalidRange);
    }
    let base_len = content.len() - (range.end - range.start);
    let budget = MAX_TEXT_BYTES
        .checked_sub(base_len)
        .ok_or(EditError::TooLarge)?;
    let normalized = normalize_newlines_bounded(raw, budget)?;
    let mut new_content = String::with_capacity(base_len + normalized.len());
    new_content.push_str(&content[..range.start]);
    new_content.push_str(&normalized);
    new_content.push_str(&content[range.end..]);
    let inserted_end = range.start + normalized.len();
    Ok(EditResult {
        content: new_content,
        inserted: range.start..inserted_end,
    })
}

/// 组合区间优先于普通选区，均为 UTF-8 字节范围。
fn replacement_range(marked: Option<&Range<usize>>, selected: &Range<usize>) -> Range<usize> {
    marked.cloned().unwrap_or_else(|| selected.clone())
}

/// 逻辑行数（空文本为 1 行）。
fn count_lines(text: &str) -> usize {
    text.bytes().filter(|&byte| byte == b'\n').count() + 1
}

/// 指定字符边界所在的逻辑行号（从 0 开始）。
fn line_index_at(text: &str, byte_offset: usize) -> usize {
    let offset = byte_offset.min(text.len());
    text.as_bytes()[..offset]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count()
}

/// 指定逻辑行的起始字节偏移；越界行返回文本末尾。
fn line_start_offset(text: &str, line_index: usize) -> usize {
    if line_index == 0 {
        return 0;
    }
    let mut seen = 0usize;
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            seen += 1;
            if seen == line_index {
                return index + 1;
            }
        }
    }
    text.len()
}

/// 指定逻辑行起始偏移后的换行位置或文本末尾。
fn line_end_offset(text: &str, line_start: usize) -> usize {
    text[line_start..]
        .find('\n')
        .map(|offset| line_start + offset)
        .unwrap_or(text.len())
}

/// 光标所在逻辑行的内容范围（不含换行符）。
fn line_bounds_at(text: &str, byte_offset: usize) -> Range<usize> {
    let offset = byte_offset.min(text.len());
    let start = text[..offset]
        .rfind('\n')
        .map(|index| index + 1)
        .unwrap_or(0);
    let end = text[offset..]
        .find('\n')
        .map(|index| offset + index)
        .unwrap_or(text.len());
    start..end
}

#[cfg(test)]
mod tests {
    use super::super::selection::{bytes_to_utf16, utf16_to_bytes};
    use super::{
        compute_edit, count_lines, editing_active, line_bounds_at, normalize_newlines,
        normalize_newlines_bounded, paste_height, replacement_range, EditError, MAX_TEXT_BYTES,
    };

    #[test]
    fn grows_with_line_count_then_scrolls_inside_the_available_height() {
        assert_eq!(paste_height(1, 1., 560.), 96.);
        assert_eq!(paste_height(5, 1., 560.), 122.);
        assert_eq!(paste_height(4096, 1., 560.), 138.);
        for scale in [11. / 13., 1., 17. / 13.] {
            assert_eq!(paste_height(4096, scale, 400. * scale), 96. * scale);
        }
    }

    #[test]
    fn normalizes_crlf_and_cr_to_lf_only() {
        assert_eq!(normalize_newlines(""), "");
        assert_eq!(normalize_newlines("abc"), "abc");
        assert_eq!(normalize_newlines("a\r\nb\rc\nd\r\n\r\n"), "a\nb\nc\nd\n\n");
        assert_eq!(normalize_newlines("\r\r\n\n"), "\n\n\n");
        // 制表符、尾随空格与 Unicode 原文保留。
        assert_eq!(
            normalize_newlines("秘钥\t甲 \r\n 乙\rc😀"),
            "秘钥\t甲 \n 乙\nc😀"
        );
    }

    #[test]
    fn edit_normalizes_inserted_text_and_keeps_existing_lines() {
        let result = compute_edit("第一行\n第二行", 0..0, "甲\r\n乙\r").expect("合法替换");
        assert_eq!(result.content, "甲\n乙\n第一行\n第二行");
        assert_eq!(result.inserted, 0..8);

        let appended = compute_edit("a", 1..1, "\r\nb\r").expect("合法追加");
        assert_eq!(appended.content, "a\nb\n");
        assert_eq!(appended.inserted, 1..4);
    }

    #[test]
    fn utf16_selection_and_replacement_use_multiline_content() {
        let text = "第一行\n😀second\n尾";
        // UTF-16 码元：第一行=3，\n=1，😀=2，second=6，\n=1，尾=1。
        assert_eq!(bytes_to_utf16(text, 10..20), Some(4..12));
        assert_eq!(utf16_to_bytes(text, 4..12), Some(10..20));
        // 落在代理对中间或越界位置返回失败。
        assert_eq!(utf16_to_bytes(text, 5..12), None);
        assert_eq!(utf16_to_bytes(text, 4..6), Some(10..14));
        assert_eq!(utf16_to_bytes(text, 10..20), None);

        let range = utf16_to_bytes(text, 4..12).expect("emoji 与 second 选区");
        assert_eq!(&text[range.clone()], "😀second");
        let result = compute_edit(text, range, "替换\r\n").expect("替换选区");
        assert_eq!(result.content, "第一行\n替换\n\n尾");
        assert_eq!(result.inserted, 10..17);
        assert_eq!(bytes_to_utf16(&result.content, 10..17), Some(4..7));
    }

    #[test]
    fn selection_replacement_prefers_marked_range() {
        let text = "one\ntwo\nthree";
        let selected = 4..7;
        let marked = 0..3;
        assert_eq!(replacement_range(None, &selected), selected);
        assert_eq!(replacement_range(Some(&marked), &selected), marked);

        let result = compute_edit(text, selected, "TWO").expect("替换第二行");
        assert_eq!(result.content, "one\nTWO\nthree");
        assert_eq!(result.inserted, 4..7);

        let across = compute_edit("ab\ncd", 1..4, "X\r\nY").expect("跨行替换");
        assert_eq!(across.content, "aX\nYd");
        assert_eq!(across.inserted, 1..4);

        let deleted = compute_edit("abc", 1..3, "").expect("删除选区");
        assert_eq!(deleted.content, "a");
        assert_eq!(deleted.inserted, 1..1);
    }

    #[test]
    fn invalid_ranges_are_rejected_without_change() {
        assert_eq!(
            compute_edit("abc", 2..1, "x").err(),
            Some(EditError::InvalidRange)
        );
        assert_eq!(
            compute_edit("abc", 0..4, "x").err(),
            Some(EditError::InvalidRange)
        );
        assert_eq!(
            compute_edit("ab中", 0..3, "x").err(),
            Some(EditError::InvalidRange)
        );
        assert_eq!(
            compute_edit("ab中", 3..4, "x").err(),
            Some(EditError::InvalidRange)
        );
    }

    #[test]
    fn length_limit_accepts_exact_mib_and_rejects_one_more_byte() {
        let exact = "a".repeat(MAX_TEXT_BYTES);
        let accepted = compute_edit("", 0..0, &exact).expect("恰好 1 MiB 应接受");
        assert_eq!(accepted.content.len(), MAX_TEXT_BYTES);
        assert_eq!(accepted.inserted, 0..MAX_TEXT_BYTES);
        assert_eq!(accepted.content, exact);

        let mut over = exact;
        over.push('b');
        assert_eq!(
            compute_edit("", 0..0, &over).err(),
            Some(EditError::TooLarge)
        );

        // 多字节字符边界：先补 1 字节再追加 3 字节汉字即超限。
        let prefix = "中".repeat((MAX_TEXT_BYTES - 1) / 3);
        let cjk_exact = format!("{prefix}a");
        assert_eq!(cjk_exact.len(), MAX_TEXT_BYTES);
        assert!(compute_edit("", 0..0, &cjk_exact).is_ok());
        let cjk_over = format!("{cjk_exact}中");
        assert_eq!(
            compute_edit("", 0..0, &cjk_over).err(),
            Some(EditError::TooLarge)
        );
    }

    #[test]
    fn length_limit_checks_post_edit_total_and_normalized_size() {
        let base = "a".repeat(MAX_TEXT_BYTES);
        // 选区释放 10 字节后可写入 10 字节，但不能写入 11 字节。
        assert!(compute_edit(&base, 0..10, "0123456789").is_ok());
        assert_eq!(
            compute_edit(&base, 0..10, "0123456789x").err(),
            Some(EditError::TooLarge)
        );
        // 删除始终允许，结果不超过上限。
        let shrunk = compute_edit(&base, 0..MAX_TEXT_BYTES, "").expect("全部删除");
        assert!(shrunk.content.is_empty());

        // 原始长度超过 1 MiB，但 CRLF 规范化后恰好 1 MiB，应接受。
        let raw_crlf = "a\r\n".repeat(MAX_TEXT_BYTES / 2);
        assert!(raw_crlf.len() > MAX_TEXT_BYTES);
        let normalized = compute_edit("", 0..0, &raw_crlf).expect("规范化后恰好上限");
        assert_eq!(normalized.content.len(), MAX_TEXT_BYTES);
        assert_eq!(normalized.content, "a\n".repeat(MAX_TEXT_BYTES / 2));

        // 规范化后超过 1 字节则整次拒绝。
        let raw_crlf_over = format!("{raw_crlf}a");
        assert_eq!(
            compute_edit("", 0..0, &raw_crlf_over).err(),
            Some(EditError::TooLarge)
        );
    }

    #[test]
    fn bounded_normalization_stops_at_limit() {
        assert_eq!(
            normalize_newlines_bounded("\r\n", 0).unwrap_err(),
            EditError::TooLarge
        );
        assert_eq!(normalize_newlines_bounded("\r\n", 1).unwrap(), "\n");
        assert_eq!(normalize_newlines_bounded("abc", 3).unwrap(), "abc");
        assert_eq!(
            normalize_newlines_bounded("abcd", 3).unwrap_err(),
            EditError::TooLarge
        );
        assert_eq!(
            normalize_newlines_bounded("中", 2).unwrap_err(),
            EditError::TooLarge
        );
        assert_eq!(normalize_newlines_bounded("中", 3).unwrap(), "中");
    }

    #[test]
    fn logical_line_helpers_cover_empty_and_trailing_newlines() {
        assert_eq!(count_lines(""), 1);
        assert_eq!(count_lines("a"), 1);
        assert_eq!(count_lines("a\n"), 2);
        assert_eq!(count_lines("a\n\nb"), 3);

        assert_eq!(line_bounds_at("ab\ncd", 0), 0..2);
        assert_eq!(line_bounds_at("ab\ncd", 2), 0..2);
        assert_eq!(line_bounds_at("ab\ncd", 3), 3..5);
        assert_eq!(line_bounds_at("ab\ncd", 5), 3..5);
        assert_eq!(line_bounds_at("ab\n", 3), 3..3);
        assert_eq!(line_bounds_at("😀\n中", 0), 0..4);
        assert_eq!(line_bounds_at("😀\n中", 5), 5..8);
    }

    #[test]
    fn editing_active_only_when_focused_with_content_or_selection() {
        assert!(!editing_active(false, false, false));
        assert!(!editing_active(true, false, false));
        assert!(editing_active(true, true, false));
        assert!(editing_active(true, false, true));
        assert!(!editing_active(false, true, false));
        assert!(!editing_active(false, false, true));
    }
}
