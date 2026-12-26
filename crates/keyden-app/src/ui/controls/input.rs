// 参考来源：gpui 0.3.0 examples/input.rs（Apache-2.0，https://github.com/zed-industries/gpui），
// 按其 EntityInputHandler / Element / FocusHandle / KeyBinding 用法改写为单行输入控件。

use std::ops::Range;

use gpui::{
    actions, div, fill, point, prelude::*, px, relative, rgba, size, App, Bounds, ClipboardItem,
    ContentMask, Context, CursorStyle, Element, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, Hsla, KeyBinding, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Render,
    ShapedLine, SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
};
use unicode_segmentation::UnicodeSegmentation;

use super::selection::{bytes_to_utf16, utf16_to_bytes};
use crate::ui::theme::{InteractionGuard, TEXT_FONT_FAMILY};

actions!(
    keyden_text_input,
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
        Cut,
        Copy,
        Undo,
    ]
);

/// 字体族：统一引用主题的微软雅黑常量。
const TEXT_FONT: &str = TEXT_FONT_FAMILY;
/// 字号（逻辑像素）。
const FONT_SIZE: f32 = 13.;
/// 行高（逻辑像素）。
const LINE_HEIGHT: f32 = 22.;
/// 光标宽度（逻辑像素）。
const CURSOR_WIDTH: f32 = 1.;
/// 撤销栈上限。
const UNDO_LIMIT: usize = 32;
/// 输入框按键上下文。
const KEY_CONTEXT: &str = "KeydenInput";
/// 浅色主题占位色 #646579FF。
const LIGHT_PLACEHOLDER_COLOR: u32 = 0x6465_79ff;
/// 浅色主题光标色 #5856D6FF。
const LIGHT_CURSOR_COLOR: u32 = 0x5856_d6ff;
/// 浅色主题选区色 #5856D642。
const LIGHT_SELECTION_COLOR: u32 = 0x5856_d642;
/// 深色主题占位色 #A8AABDFF。
const DARK_PLACEHOLDER_COLOR: u32 = 0xa8aa_bdff;
/// 深色主题光标色 #A4A2FFFF。
const DARK_CURSOR_COLOR: u32 = 0xa4a2_ffff;
/// 深色主题选区色 #A4A2FF42。
const DARK_SELECTION_COLOR: u32 = 0xa4a2_ff42;

/// 绑定输入框按键；Enter 与 Tab 不在此注册，交由父层处理。
pub fn bind_keys(cx: &mut App) {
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
        KeyBinding::new("ctrl-c", Copy, context),
        KeyBinding::new("ctrl-x", Cut, context),
        KeyBinding::new("ctrl-v", Paste, context),
        KeyBinding::new("ctrl-z", Undo, context),
    ]);
}

/// 撤销快照，保存编辑前的内容与选区。
struct Snapshot {
    content: String,
    selected_range: Range<usize>,
    selection_reversed: bool,
}

/// 单行文本输入控件。
pub struct Input {
    focus_handle: FocusHandle,
    font_size: f32,
    content: String,
    /// 敏感模式：布局与文本 API 仅暴露掩码，禁止复制、剪切与撤销存储。
    sensitive: bool,
    placeholder: SharedString,
    placeholder_color: u32,
    cursor_color: u32,
    selection_color: u32,
    /// UTF-8 字节范围，始终位于字符边界。
    selected_range: Range<usize>,
    selection_reversed: bool,
    /// 输入法组合区域（UTF-8 字节范围）。
    marked_range: Option<Range<usize>>,
    undo_stack: Vec<Snapshot>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    scroll_x: Pixels,
    is_selecting: bool,
}

impl Input {
    /// 创建空输入框。
    pub fn new(placeholder: &str, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
            font_size: FONT_SIZE,
            content: String::new(),
            sensitive: false,
            placeholder: normalize_single_line(placeholder).into(),
            placeholder_color: LIGHT_PLACEHOLDER_COLOR,
            cursor_color: LIGHT_CURSOR_COLOR,
            selection_color: LIGHT_SELECTION_COLOR,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            undo_stack: Vec::new(),
            last_layout: None,
            last_bounds: None,
            scroll_x: px(0.),
            is_selecting: false,
        }
    }

    /// 以指定初始值创建输入框；`sensitive` 为真时仅显示掩码并禁用敏感副作用。
    pub fn with_value(
        placeholder: &str,
        value: &str,
        sensitive: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut input = Self::new(placeholder, cx);
        input.content = normalize_single_line(value);
        input.sensitive = sensitive;
        let end = input.content.len();
        input.selected_range = end..end;
        input.undo_stack.clear();
        input
    }

    pub fn set_font_size(&mut self, size: u32) {
        if self.font_size != size as f32 {
            self.font_size = size as f32;
            self.last_layout = None;
            self.last_bounds = None;
        }
    }

    fn line_height(&self) -> Pixels {
        px((LINE_HEIGHT * self.font_size / FONT_SIZE).round())
    }

    pub fn select_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select_all(&SelectAll, window, cx);
    }

    /// 设置配色，高对比模式传入（系统正文色，系统强调色）。
    pub fn set_colors(&mut self, dark: bool, high_contrast: Option<(u32, u32)>) {
        let (placeholder_color, cursor_color, selection_color) =
            resolve_colors(dark, high_contrast);
        self.placeholder_color = placeholder_color;
        self.cursor_color = cursor_color;
        self.selection_color = selection_color;
    }

    pub fn set_placeholder(&mut self, label: &str, cx: &mut Context<Self>) {
        self.placeholder = label.to_owned().into();
        cx.notify();
    }

    /// 返回当前文本（包含输入法组合中的文本）。
    pub fn text(&self) -> &str {
        &self.content
    }

    /// 清空文本、选区、组合态与撤销历史。
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        let already_empty = self.content.is_empty()
            && self.selected_range.is_empty()
            && self.marked_range.is_none()
            && self.undo_stack.is_empty()
            && !self.is_selecting
            && self.scroll_x == px(0.);
        self.content.clear();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.undo_stack.clear();
        self.last_layout = None;
        self.last_bounds = None;
        self.scroll_x = px(0.);
        self.is_selecting = false;
        if !already_empty {
            cx.notify();
        }
    }

    /// 是否处于输入法组合态。
    pub fn composing(&self) -> bool {
        self.marked_range.is_some()
    }

    /// 是否正在拖选文本或存在非空选区。
    pub fn selecting(&self) -> bool {
        self.is_selecting || !self.selected_range.is_empty()
    }

    /// 是否处于编辑保护态：持有焦点且已有输入或选区；自动聚焦空输入框不构成保护。
    pub fn editing(&self, window: &Window) -> bool {
        editing_active(
            self.focus_handle.is_focused(window),
            !self.content.is_empty(),
            self.selecting(),
        )
    }

    /// 读取输入框的页内交互保护条件。
    pub fn interaction_guard(&self, window: &Window) -> InteractionGuard {
        InteractionGuard {
            dragging: self.is_selecting,
            editing: self.editing(window),
            composing: self.composing(),
            ..InteractionGuard::default()
        }
    }

    fn push_undo(&mut self) {
        if self.sensitive {
            return;
        }
        if self.undo_stack.len() == UNDO_LIMIT {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(Snapshot {
            content: self.content.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        });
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
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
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
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, window, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), window, cx);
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

    fn copy(&mut self, _: &Copy, _window: &mut Window, cx: &mut Context<Self>) {
        if self.sensitive {
            return;
        }
        if let Some(selected) = self.content.get(self.selected_range.clone()) {
            if !selected.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
            }
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.sensitive {
            return;
        }
        let Some(selected) = self
            .content
            .get(self.selected_range.clone())
            .map(|text| text.to_owned())
        else {
            return;
        };
        if selected.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(selected));
        let range = self.selected_range.clone();
        self.replace_bytes(range, "", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(&text, window, cx);
        }
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.sensitive {
            return;
        }
        let Some(snapshot) = self.undo_stack.pop() else {
            return;
        };
        self.content = snapshot.content;
        self.selected_range = snapshot.selected_range;
        self.selection_reversed = snapshot.selection_reversed;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    /// 粘贴文本：换行替换为空格后写入当前组合区或选区。
    fn paste_text(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = normalize_single_line(raw);
        let range = self
            .marked_range
            .clone()
            .unwrap_or_else(|| self.selected_range.clone());
        self.replace_bytes(range, &text, window, cx);
    }

    /// 用已规范化的单行文本替换指定 UTF-8 字节范围。
    fn replace_bytes(
        &mut self,
        range: Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(existing) = self.content.get(range.clone()) else {
            return;
        };
        let changed = existing != text;
        if changed && self.marked_range.is_none() {
            self.push_undo();
        }
        let insertion_end = range.start + text.len();
        if changed {
            self.content.replace_range(range, text);
        }
        self.selected_range = insertion_end..insertion_end;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if !layout_matches_text(line.text.as_str(), &self.content, self.sensitive) {
            return self.cursor_offset();
        }
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        let display_index = line.closest_index_for_x(position.x - bounds.left() + self.scroll_x);
        display_byte_to_content_byte(&self.content, display_index, self.sensitive)
            .unwrap_or_else(|| self.cursor_offset())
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
}

impl EntityInputHandler for Input {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = utf16_to_bytes(&self.content, range_utf16)?;
        *adjusted_range = bytes_to_utf16(&self.content, range.clone());
        self.content
            .get(range)
            .map(|text| display_text_for(text, self.sensitive))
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
        // 直接输入不接受换行与制表符：Enter / Tab 由父层处理；粘贴走 paste_text。
        if new_text
            .bytes()
            .any(|byte| matches!(byte, b'\r' | b'\n' | b'\t'))
        {
            return;
        }
        self.replace_bytes(range, new_text, window, cx);
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.paste_text(&text, window, cx);
        }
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
        let Some(existing) = self.content.get(range.clone()) else {
            return;
        };
        let text = normalize_single_line(new_text);
        let changed = existing != text.as_str();
        if changed && self.marked_range.is_none() {
            self.push_undo();
        }
        let insertion_start = range.start;
        let insertion_end = insertion_start + text.len();
        if changed {
            self.content.replace_range(range, &text);
        }
        self.marked_range = if text.is_empty() {
            None
        } else {
            Some(insertion_start..insertion_end)
        };
        let inserted_len_utf16 = text.encode_utf16().count();
        let selected_range = new_selected_range_utf16.and_then(|selected| {
            let start = selected.start.min(inserted_len_utf16);
            let end = selected.end.min(inserted_len_utf16);
            utf16_to_bytes(&text, start..end)
                .map(|relative| insertion_start + relative.start..insertion_start + relative.end)
        });
        self.selected_range = selected_range.unwrap_or(insertion_end..insertion_end);
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        if !layout_matches_text(last_layout.text.as_str(), &self.content, self.sensitive) {
            return None;
        }
        let range = utf16_to_bytes(&self.content, range_utf16)?;
        let start = content_byte_to_display_byte(&self.content, range.start, self.sensitive)?;
        let end = content_byte_to_display_byte(&self.content, range.end, self.sensitive)?;
        let scroll_x = self.scroll_x;
        Some(Bounds::from_corners(
            point(
                bounds.left() + last_layout.x_for_index(start) - scroll_x,
                bounds.top(),
            ),
            point(
                bounds.left() + last_layout.x_for_index(end) - scroll_x,
                bounds.bottom(),
            ),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&position)?;
        let last_layout = self.last_layout.as_ref()?;
        if !layout_matches_text(last_layout.text.as_str(), &self.content, self.sensitive) {
            return None;
        }
        let display_index = last_layout.closest_index_for_x(line_point.x + self.scroll_x);
        let byte_index =
            display_byte_to_content_byte(&self.content, display_index, self.sensitive)?;
        bytes_to_utf16(&self.content, byte_index..byte_index).map(|range| range.start)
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

impl Focusable for Input {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

struct TextElement {
    input: Entity<Input>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
    selection: Option<PaintQuad>,
    cursor: Option<PaintQuad>,
    scroll_x: Pixels,
}

impl Element for TextElement {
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
        style.size.height = self.input.read(cx).line_height().into();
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
        let has_content = !input.content.is_empty();
        let display_text: SharedString = if has_content {
            display_text_for(&input.content, input.sensitive).into()
        } else {
            input.placeholder.clone()
        };
        let style = window.text_style();
        let display_color: Hsla = if has_content {
            style.color
        } else {
            rgba(input.placeholder_color).into()
        };
        let mut font = style.font();
        font.family = TEXT_FONT.into();
        let run = TextRun {
            len: display_text.len(),
            font,
            color: display_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // 组合下划线范围由内容字节映射到布局字节，映射失败时不绘制下划线以避免越界。
        let marked_display = input.marked_range.as_ref().and_then(|marked| {
            if marked.start >= marked.end {
                return None;
            }
            let start =
                content_byte_to_display_byte(&input.content, marked.start, input.sensitive)?;
            let end = content_byte_to_display_byte(&input.content, marked.end, input.sensitive)?;
            (start < end && end <= display_text.len()).then_some(start..end)
        });
        let runs: Vec<TextRun> = if has_content {
            match marked_display {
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
            }
        } else {
            vec![run]
        };
        let line = window
            .text_system()
            .shape_line(display_text, px(input.font_size), &runs, None);

        let available_width = bounds.size.width;
        let content_width = if has_content { line.width() } else { px(0.) };
        let max_scroll = (content_width + px(CURSOR_WIDTH) - available_width).max(px(0.));
        let mut scroll_x = input.scroll_x.max(px(0.)).min(max_scroll);
        // 光标与选区偏移由内容字节转换为布局字节后再交给文本布局。
        let cursor_byte =
            content_byte_to_display_byte(&input.content, input.cursor_offset(), input.sensitive);
        if has_content && available_width > px(0.) {
            if let Some(cursor_byte) = cursor_byte {
                let caret_x = line.x_for_index(cursor_byte);
                let caret_right = caret_x + px(CURSOR_WIDTH);
                if caret_x < scroll_x {
                    scroll_x = caret_x;
                } else if caret_right > scroll_x + available_width {
                    scroll_x = caret_right - available_width;
                }
                scroll_x = scroll_x.max(px(0.)).min(max_scroll);
            }
        }

        let focused = input.focus_handle.is_focused(window);
        let selected_range = input.selected_range.clone();
        let (selection, cursor) = if !focused {
            (None, None)
        } else if selected_range.is_empty() {
            match cursor_byte {
                Some(cursor_byte) => {
                    let caret_x = line.x_for_index(cursor_byte) - scroll_x;
                    (
                        None,
                        Some(fill(
                            Bounds::new(
                                point(bounds.left() + caret_x, bounds.top()),
                                size(px(CURSOR_WIDTH), bounds.size.height),
                            ),
                            rgba(input.cursor_color),
                        )),
                    )
                }
                None => (None, None),
            }
        } else {
            let start =
                content_byte_to_display_byte(&input.content, selected_range.start, input.sensitive);
            let end =
                content_byte_to_display_byte(&input.content, selected_range.end, input.sensitive);
            match start.zip(end) {
                Some((start, end)) => {
                    let start_x = line.x_for_index(start) - scroll_x;
                    let end_x = line.x_for_index(end) - scroll_x;
                    (
                        Some(fill(
                            Bounds::from_corners(
                                point(bounds.left() + start_x, bounds.top()),
                                point(bounds.left() + end_x, bounds.bottom()),
                            ),
                            rgba(input.selection_color),
                        )),
                        None,
                    )
                }
                None => (None, None),
            }
        };

        PrepaintState {
            line: Some(line),
            selection,
            cursor,
            scroll_x,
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
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(selection) = prepaint.selection.take() {
                window.paint_quad(selection);
            }
            if let Some(line) = prepaint.line.as_ref() {
                let origin = point(bounds.left() - prepaint.scroll_x, bounds.top());
                if line
                    .paint(
                        origin,
                        bounds.size.height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .is_err()
                {
                    eprintln!("keyden: 搜索框文字绘制失败");
                }
            }
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        });
        let scroll_x = prepaint.scroll_x;
        let line = prepaint.line.take();
        self.input.update(cx, |input, _cx| {
            input.last_layout = line;
            input.last_bounds = Some(bounds);
            input.scroll_x = scroll_x;
        });
    }
}

/// 编辑保护判定：仅聚焦状态下的非空内容或选区成立。
fn editing_active(focused: bool, has_content: bool, selecting: bool) -> bool {
    focused && (has_content || selecting)
}

impl Render for Input {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 失焦时清理残留的选区拖动标记，避免保护状态悬挂。
        if self.is_selecting && !self.focus_handle.is_focused(window) {
            self.is_selecting = false;
        }
        div()
            .flex()
            .w_full()
            .h(self.line_height())
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .tab_index(0)
            .cursor(CursorStyle::IBeam)
            .font_family(TEXT_FONT)
            .text_size(px(self.font_size))
            .line_height(self.line_height())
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
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextElement { input: cx.entity() })
    }
}

/// 按主题与高对比设置计算（占位色、光标色、选区色）。
fn resolve_colors(dark: bool, high_contrast: Option<(u32, u32)>) -> (u32, u32, u32) {
    if let Some((text, accent)) = high_contrast {
        return (text, text, (accent & 0xffff_ff00) | 0x55);
    }
    if dark {
        (
            DARK_PLACEHOLDER_COLOR,
            DARK_CURSOR_COLOR,
            DARK_SELECTION_COLOR,
        )
    } else {
        (
            LIGHT_PLACEHOLDER_COLOR,
            LIGHT_CURSOR_COLOR,
            LIGHT_SELECTION_COLOR,
        )
    }
}

/// 将换行（CRLF、CR、LF）统一替换为单个空格，保证单行文本。
fn normalize_single_line(text: &str) -> String {
    if !text.bytes().any(|byte| byte == b'\r' || byte == b'\n') {
        return text.to_owned();
    }
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                result.push(' ');
            }
            '\n' => result.push(' '),
            _ => result.push(ch),
        }
    }
    result
}

/// 生成用于布局与文本 API 的显示文本：敏感模式按 UTF-16 码元数量返回 `*` 掩码。
fn display_text_for(content: &str, sensitive: bool) -> String {
    if sensitive {
        "*".repeat(content.encode_utf16().count())
    } else {
        content.to_owned()
    }
}

/// 将内容 UTF-8 字节边界映射为布局字节偏移；非敏感模式恒等，敏感模式为掩码字节（UTF-16 码元）偏移。
fn content_byte_to_display_byte(
    content: &str,
    byte_index: usize,
    sensitive: bool,
) -> Option<usize> {
    if !content.is_char_boundary(byte_index) {
        return None;
    }
    if sensitive {
        Some(content[..byte_index].encode_utf16().count())
    } else {
        Some(byte_index)
    }
}

/// 将布局字节偏移映射回内容 UTF-8 字节边界；非敏感模式恒等，
/// 敏感模式按 UTF-16 码元定位，落在代理对中间时定位到该字符前缘。
fn display_byte_to_content_byte(
    content: &str,
    display_byte: usize,
    sensitive: bool,
) -> Option<usize> {
    if !sensitive {
        return content
            .is_char_boundary(display_byte)
            .then_some(display_byte);
    }
    if display_byte > content.encode_utf16().count() {
        return None;
    }
    let mut utf16 = 0usize;
    for (byte, ch) in content.char_indices() {
        let next = utf16 + ch.len_utf16();
        if display_byte < next {
            return Some(byte);
        }
        utf16 = next;
    }
    Some(content.len())
}

/// 判断文本布局内容是否与当前内容一致：敏感模式要求布局为等长全 `*` 掩码。
fn layout_matches_text(layout_text: &str, content: &str, sensitive: bool) -> bool {
    if sensitive {
        layout_text.len() == content.encode_utf16().count()
            && layout_text.bytes().all(|byte| byte == b'*')
    } else {
        layout_text == content
    }
}

#[cfg(test)]
mod tests {
    use super::{
        content_byte_to_display_byte, display_byte_to_content_byte, display_text_for,
        editing_active, layout_matches_text, resolve_colors,
    };

    #[test]
    fn light_colors_match_defaults() {
        assert_eq!(
            resolve_colors(false, None),
            (0x6465_79ff, 0x5856_d6ff, 0x5856_d642)
        );
    }

    #[test]
    fn dark_colors_match_spec() {
        assert_eq!(
            resolve_colors(true, None),
            (0xa8aa_bdff, 0xa4a2_ffff, 0xa4a2_ff42)
        );
    }

    #[test]
    fn high_contrast_uses_system_text_and_accent_with_alpha_55() {
        let text = 0x1122_33ff;
        let accent = 0x4455_66aa;
        assert_eq!(
            resolve_colors(false, Some((text, accent))),
            (text, text, 0x4455_6655)
        );
        assert_eq!(
            resolve_colors(true, Some((text, accent))),
            (text, text, 0x4455_6655)
        );
    }

    #[test]
    fn mask_text_counts_utf16_code_units() {
        assert_eq!(display_text_for("", true), "");
        assert_eq!(display_text_for("abc", true), "***");
        assert_eq!(display_text_for("中文a", true), "***");
        // 非BMP字符占两个 UTF-16 码元，绘制两个星号。
        assert_eq!(display_text_for("a\u{1F600}b", true), "****");
        // 组合字符按码元分别绘制。
        assert_eq!(display_text_for("e\u{0301}x", true), "***");
        // 非敏感模式保持原文。
        assert_eq!(display_text_for("a\u{1F600}b", false), "a\u{1F600}b");
    }

    #[test]
    fn ascii_mapping_normal_and_sensitive() {
        let text = "abc";
        for sensitive in [false, true] {
            for boundary in 0..=3 {
                assert_eq!(
                    content_byte_to_display_byte(text, boundary, sensitive),
                    Some(boundary)
                );
                assert_eq!(
                    display_byte_to_content_byte(text, boundary, sensitive),
                    Some(boundary)
                );
            }
            assert_eq!(content_byte_to_display_byte(text, 4, sensitive), None);
            assert_eq!(display_byte_to_content_byte(text, 4, sensitive), None);
            assert_eq!(
                content_byte_to_display_byte(text, usize::MAX, sensitive),
                None
            );
            assert_eq!(
                display_byte_to_content_byte(text, usize::MAX, sensitive),
                None
            );
        }
    }

    #[test]
    fn chinese_mapping_normal_and_sensitive() {
        // 字节边界 0,3,6,7；UTF-16 码元 0,1,2,3。
        let text = "中文a";
        // 非敏感模式：字节边界恒等映射，字符内部越界。
        assert_eq!(content_byte_to_display_byte(text, 0, false), Some(0));
        assert_eq!(content_byte_to_display_byte(text, 3, false), Some(3));
        assert_eq!(content_byte_to_display_byte(text, 6, false), Some(6));
        assert_eq!(content_byte_to_display_byte(text, 7, false), Some(7));
        assert_eq!(content_byte_to_display_byte(text, 1, false), None);
        assert_eq!(content_byte_to_display_byte(text, 2, false), None);
        assert_eq!(content_byte_to_display_byte(text, 4, false), None);
        assert_eq!(content_byte_to_display_byte(text, 8, false), None);
        assert_eq!(display_byte_to_content_byte(text, 0, false), Some(0));
        assert_eq!(display_byte_to_content_byte(text, 3, false), Some(3));
        assert_eq!(display_byte_to_content_byte(text, 7, false), Some(7));
        assert_eq!(display_byte_to_content_byte(text, 1, false), None);
        assert_eq!(display_byte_to_content_byte(text, 8, false), None);

        // 敏感模式：映射到掩码字节（UTF-16 码元）。
        assert_eq!(content_byte_to_display_byte(text, 0, true), Some(0));
        assert_eq!(content_byte_to_display_byte(text, 3, true), Some(1));
        assert_eq!(content_byte_to_display_byte(text, 6, true), Some(2));
        assert_eq!(content_byte_to_display_byte(text, 7, true), Some(3));
        assert_eq!(content_byte_to_display_byte(text, 1, true), None);
        assert_eq!(content_byte_to_display_byte(text, 2, true), None);
        assert_eq!(content_byte_to_display_byte(text, 8, true), None);
        assert_eq!(display_byte_to_content_byte(text, 0, true), Some(0));
        assert_eq!(display_byte_to_content_byte(text, 1, true), Some(3));
        assert_eq!(display_byte_to_content_byte(text, 2, true), Some(6));
        assert_eq!(display_byte_to_content_byte(text, 3, true), Some(7));
        assert_eq!(display_byte_to_content_byte(text, 4, true), None);
    }

    #[test]
    fn non_bmp_mapping_front_edge_and_out_of_bounds() {
        // 字节边界 0,1,5,6；UTF-16 码元 0,1,2,3；掩码 "****"。
        let text = "a\u{1F600}b";
        // 非敏感模式。
        assert_eq!(content_byte_to_display_byte(text, 1, false), Some(1));
        assert_eq!(content_byte_to_display_byte(text, 5, false), Some(5));
        assert_eq!(content_byte_to_display_byte(text, 2, false), None);
        assert_eq!(display_byte_to_content_byte(text, 2, false), None);
        assert_eq!(display_byte_to_content_byte(text, 6, false), Some(6));

        // 敏感模式：正向按码元计数。
        assert_eq!(content_byte_to_display_byte(text, 0, true), Some(0));
        assert_eq!(content_byte_to_display_byte(text, 1, true), Some(1));
        assert_eq!(content_byte_to_display_byte(text, 5, true), Some(3));
        assert_eq!(content_byte_to_display_byte(text, 6, true), Some(4));
        assert_eq!(content_byte_to_display_byte(text, 2, true), None);
        assert_eq!(content_byte_to_display_byte(text, 3, true), None);
        assert_eq!(content_byte_to_display_byte(text, 4, true), None);
        assert_eq!(content_byte_to_display_byte(text, 7, true), None);

        // 敏感模式：反向合法边界。
        assert_eq!(display_byte_to_content_byte(text, 0, true), Some(0));
        assert_eq!(display_byte_to_content_byte(text, 1, true), Some(1));
        assert_eq!(display_byte_to_content_byte(text, 3, true), Some(5));
        assert_eq!(display_byte_to_content_byte(text, 4, true), Some(6));
        // 反向半代理对（掩码字节 2 落在代理对中间）定位到该字符前缘。
        assert_eq!(display_byte_to_content_byte(text, 2, true), Some(1));
        // 越界。
        assert_eq!(display_byte_to_content_byte(text, 5, true), None);
        assert_eq!(display_byte_to_content_byte(text, 100, true), None);
    }

    #[test]
    fn combining_character_mapping() {
        // 字节边界 0,1,3,4；UTF-16 码元 0,1,2,3；掩码 "***"。
        let text = "e\u{0301}x";
        // 非敏感模式。
        assert_eq!(content_byte_to_display_byte(text, 1, false), Some(1));
        assert_eq!(content_byte_to_display_byte(text, 3, false), Some(3));
        assert_eq!(content_byte_to_display_byte(text, 2, false), None);
        assert_eq!(display_byte_to_content_byte(text, 2, false), None);

        // 敏感模式：组合字符每个码元一个星号。
        assert_eq!(content_byte_to_display_byte(text, 0, true), Some(0));
        assert_eq!(content_byte_to_display_byte(text, 1, true), Some(1));
        assert_eq!(content_byte_to_display_byte(text, 3, true), Some(2));
        assert_eq!(content_byte_to_display_byte(text, 4, true), Some(3));
        assert_eq!(content_byte_to_display_byte(text, 2, true), None);
        assert_eq!(content_byte_to_display_byte(text, 5, true), None);
        assert_eq!(display_byte_to_content_byte(text, 0, true), Some(0));
        assert_eq!(display_byte_to_content_byte(text, 1, true), Some(1));
        assert_eq!(display_byte_to_content_byte(text, 2, true), Some(3));
        assert_eq!(display_byte_to_content_byte(text, 3, true), Some(4));
        assert_eq!(display_byte_to_content_byte(text, 4, true), None);
    }

    #[test]
    fn empty_content_mapping_and_out_of_bounds() {
        let text = "";
        assert_eq!(display_text_for(text, true), "");
        assert_eq!(display_text_for(text, false), "");
        for sensitive in [false, true] {
            assert_eq!(content_byte_to_display_byte(text, 0, sensitive), Some(0));
            assert_eq!(content_byte_to_display_byte(text, 1, sensitive), None);
            assert_eq!(display_byte_to_content_byte(text, 0, sensitive), Some(0));
            assert_eq!(display_byte_to_content_byte(text, 1, sensitive), None);
            assert_eq!(
                content_byte_to_display_byte(text, usize::MAX, sensitive),
                None
            );
            assert_eq!(
                display_byte_to_content_byte(text, usize::MAX, sensitive),
                None
            );
        }
    }

    #[test]
    fn layout_text_matching_for_both_modes() {
        let text = "中文\u{1F600}";
        assert!(layout_matches_text(text, text, false));
        assert!(!layout_matches_text("*", text, false));
        let mask = display_text_for(text, true);
        assert_eq!(mask, "****");
        assert!(layout_matches_text(&mask, text, true));
        // 掩码长度不符或含非星号都不一致。
        assert!(!layout_matches_text("***", text, true));
        assert!(!layout_matches_text("*a**", text, true));
        // 敏感模式不得用原文匹配。
        assert!(!layout_matches_text(text, text, true));
        assert!(layout_matches_text("", "", true));
        assert!(layout_matches_text("", "", false));
    }

    #[test]
    fn sensitive_boundaries_roundtrip_across_samples() {
        for text in ["abc", "中文a", "a\u{1F600}b", "e\u{0301}x", ""] {
            let mask = display_text_for(text, true);
            let mut boundaries = vec![(0usize, 0usize)];
            let mut byte = 0usize;
            let mut display = 0usize;
            for ch in text.chars() {
                byte += ch.len_utf8();
                display += ch.len_utf16();
                boundaries.push((byte, display));
            }
            assert_eq!(mask.len(), display);
            for &(byte, display) in &boundaries {
                assert_eq!(
                    content_byte_to_display_byte(text, byte, true),
                    Some(display)
                );
                assert_eq!(
                    display_byte_to_content_byte(text, display, true),
                    Some(byte)
                );
            }
            assert_eq!(
                content_byte_to_display_byte(text, text.len() + 1, true),
                None
            );
            assert_eq!(display_byte_to_content_byte(text, display + 1, true), None);
        }
    }

    #[test]
    fn editing_active_only_when_focused_with_content_or_selection() {
        assert!(!editing_active(false, false, false));
        assert!(!editing_active(true, false, false));
        assert!(editing_active(true, true, false));
        assert!(editing_active(true, false, true));
        // 失焦后即使内容/选区仍在也不再承担编辑保护。
        assert!(!editing_active(false, true, false));
        assert!(!editing_active(false, false, true));
    }
}
