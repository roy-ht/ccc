//! 入力欄。GPUI の examples/input.rs（Apache-2.0）をもとに、
//! Enter での送信（`Submitted` イベント）と配色を加えたもの。日本語入力（IME）の変換中は送信しない。
//! `multiline()` を付けると複数行を受け付ける（Shift+Enter で改行、貼り付けた改行も残す）。

use super::theme;
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    ShapedLine, SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window, actions, div,
    fill, point, prelude::*, px, relative, size,
};
use std::ops::Range;
use unicode_segmentation::*;

actions!(
    text_input,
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
        Paste,
        Cut,
        Copy,
        Submit,
        Clear,
        Newline,
        Up,
        Down,
        SelectUp,
        SelectDown
    ]
);

pub fn bind_keys(cx: &mut App) {
    let ctx = Some("TextInput");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("cmd-a", SelectAll, ctx),
        KeyBinding::new("cmd-v", Paste, ctx),
        KeyBinding::new("cmd-c", Copy, ctx),
        KeyBinding::new("cmd-x", Cut, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("cmd-left", Home, ctx),
        KeyBinding::new("cmd-right", End, ctx),
        KeyBinding::new("enter", Submit, ctx),
        KeyBinding::new("shift-enter", Newline, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("escape", Clear, ctx),
    ]);
}

/// Enter で確定された文字列。
pub struct Submitted(pub String);

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    /// 前回描いた各行（表示上の位置で何文字目から始まるか、と形を整えた行）
    last_lines: Vec<LaidLine>,
    /// 前回描いた文字の左上（スクロール分ずらした位置）と大きさ
    last_bounds: Option<Bounds<Pixels>>,
    last_line_height: Pixels,
    /// 複数行のとき、欄の一番上に見えている行
    scroll_row: usize,
    is_selecting: bool,
    /// 伏せ字で表示する（secret の値）。コピー・切り取りはしない
    masked: bool,
    /// 複数行を受け付ける
    multiline: bool,
}

struct LaidLine {
    start: usize,
    line: ShapedLine,
}

const MASK: char = '•';
/// 複数行のとき、欄を広げる上限の行数（超えた分はスクロール）
const MAX_ROWS: usize = 6;

/// 表示上の位置 `idx` を含む行の番号。
fn row_of(lines: &[LaidLine], idx: usize) -> usize {
    lines.iter().rposition(|l| l.start <= idx).unwrap_or(0)
}

impl EventEmitter<Submitted> for TextInput {}

impl TextInput {
    pub fn new(cx: &mut Context<Self>, placeholder: impl Into<SharedString>) -> Self {
        TextInput {
            focus_handle: cx.focus_handle(),
            content: "".into(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_lines: vec![],
            last_bounds: None,
            last_line_height: px(20.),
            scroll_row: 0,
            is_selecting: false,
            masked: false,
            multiline: false,
        }
    }

    pub fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }

    /// 入力中の文字列（確定前）。
    pub fn text(&self) -> String {
        self.content.to_string()
    }

    /// 画面に出す文字列（伏せ字なら改行以外の 1 文字を MASK 1 つにする）。
    fn display_text(&self) -> String {
        if self.masked {
            self.content
                .chars()
                .map(|c| if c == '\n' { '\n' } else { MASK })
                .collect()
        } else {
            self.content.to_string()
        }
    }

    fn display_len(c: char) -> usize {
        if c == '\n' { 1 } else { MASK.len_utf8() }
    }

    /// 表示上の位置（伏せ字なら 1 文字が MASK 1 つ）。
    fn to_display(&self, offset: usize) -> usize {
        if self.masked {
            self.content[..offset.min(self.content.len())]
                .chars()
                .map(Self::display_len)
                .sum()
        } else {
            offset
        }
    }

    fn content_offset(&self, idx: usize) -> usize {
        if !self.masked {
            return idx;
        }
        let mut d = 0;
        for (i, c) in self.content.char_indices() {
            if d >= idx {
                return i;
            }
            d += Self::display_len(c);
        }
        self.content.len()
    }

    /// 欄の高さに使う行数。
    fn rows(&self) -> usize {
        if self.multiline {
            (self.content.matches('\n').count() + 1).min(MAX_ROWS)
        } else {
            1
        }
    }

    /// 中身を置き換える（編集の欄に今の値を入れるときなど）。
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.clear(cx);
        self.content = text.to_string().into();
        self.selected_range = self.content.len()..self.content.len();
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_row = 0;
        cx.notify();
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        if self.marked_range.is_none() {
            self.replace_text_in_range(None, "\n", window, cx);
        }
    }

    /// カーソルを上下の行に動かした先。前回描いた行の形から、同じ横位置に近い文字を選ぶ。
    fn vertical_target(&self, delta: isize) -> usize {
        let lines = &self.last_lines;
        if self.content.is_empty() || lines.is_empty() {
            return 0;
        }
        let idx = self.to_display(self.cursor_offset());
        let row = row_of(lines, idx);
        let target = row as isize + delta;
        if target < 0 {
            return 0;
        }
        let Some(t) = lines.get(target as usize) else {
            return self.content.len();
        };
        let x = lines[row].line.x_for_index(idx - lines[row].start);
        self.content_offset(t.start + t.line.closest_index_for_x(x))
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            return cx.propagate();
        }
        self.move_to(self.vertical_target(-1), cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            return cx.propagate();
        }
        self.move_to(self.vertical_target(1), cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            return cx.propagate();
        }
        self.select_to(self.vertical_target(-1), cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            return cx.propagate();
        }
        self.select_to(self.vertical_target(1), cx);
    }

    /// カーソルのある行の先頭と末尾（複数行でなければ全体の先頭と末尾）。
    fn line_bounds(&self) -> (usize, usize) {
        let cur = self.cursor_offset();
        if !self.multiline {
            return (0, self.content.len());
        }
        let start = self.content[..cur].rfind('\n').map_or(0, |i| i + 1);
        let end = self.content[cur..]
            .find('\n')
            .map_or(self.content.len(), |i| cur + i);
        (start, end)
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            return; // 変換中
        }
        let text = if self.masked {
            self.content.to_string()
        } else {
            self.content.trim().to_string()
        };
        if text.is_empty() {
            return;
        }
        cx.emit(Submitted(text));
        self.clear(cx);
    }

    fn on_clear(&mut self, _: &Clear, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_none() {
            self.clear(cx);
        }
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_bounds().0, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_bounds().1, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                return;
            }
            self.select_to(prev, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                return;
            }
            self.select_to(next, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.is_selecting = true;
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            let text = if self.multiline {
                text
            } else {
                text.replace('\n', " ")
            };
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() || self.last_lines.is_empty() {
            return 0;
        }
        let Some(bounds) = self.last_bounds.as_ref() else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        let row =
            (f32::from(position.y - bounds.top()) / f32::from(self.last_line_height)) as usize;
        let l = &self.last_lines[row.min(self.last_lines.len() - 1)];
        self.content_offset(l.start + l.line.closest_index_for_x(position.x - bounds.left()))
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.marked_range.take();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.marked_range = if new_text.is_empty() {
            None
        } else {
            Some(range.start..range.start + new_text.len())
        };
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .map(|new_range| new_range.start + range.start..new_range.end + range.end)
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let b = self.last_bounds?;
        if self.last_lines.is_empty() {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        let (s, e) = (self.to_display(range.start), self.to_display(range.end));
        let row = row_of(&self.last_lines, s);
        let l = &self.last_lines[row];
        let end = e.clamp(s, l.start + l.line.len);
        let top = b.top() + self.last_line_height * row as f32;
        Some(Bounds::from_corners(
            point(b.left() + l.line.x_for_index(s - l.start), top),
            point(
                b.left() + l.line.x_for_index(end - l.start),
                top + self.last_line_height,
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let b = self.last_bounds?;
        if !b.contains(&point) || self.last_lines.is_empty() {
            return None;
        }
        let row = (f32::from(point.y - b.top()) / f32::from(self.last_line_height)) as usize;
        let l = self.last_lines.get(row)?;
        let utf8_index = self.content_offset(l.start + l.line.index_for_x(point.x - b.left())?);
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Vec<LaidLine>,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
    /// 文字を描く左上（スクロール分ずらした位置）
    origin: Point<Pixels>,
    scroll_row: usize,
}

impl IntoElement for TextElement {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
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
        let rows = self.input.read(cx).rows();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (window.line_height() * rows as f32).into();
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
        let empty = input.content.is_empty();
        let style = window.text_style();
        let (text, text_color) = if empty {
            (input.placeholder.to_string(), theme::muted())
        } else {
            (input.display_text(), style.color)
        };
        let selected = input.to_display(input.selected_range.start)
            ..input.to_display(input.selected_range.end);
        let cursor = input.to_display(input.cursor_offset());
        // 変換中の範囲（伏せ字のときは下線を引かない）
        let marked = input
            .marked_range
            .clone()
            .filter(|_| !input.masked && !empty);
        let base = TextRun {
            len: 0,
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();

        // 改行ごとに 1 行として形を整える
        let mut lines = vec![];
        let mut start = 0;
        for seg in text.split('\n') {
            let end = start + seg.len();
            let mut runs = vec![];
            match marked.as_ref() {
                Some(m) if m.start < end && m.end > start => {
                    let (ms, me) = (m.start.max(start) - start, m.end.min(end) - start);
                    runs.push(TextRun {
                        len: ms,
                        ..base.clone()
                    });
                    runs.push(TextRun {
                        len: me - ms,
                        underline: Some(UnderlineStyle {
                            color: Some(text_color),
                            thickness: px(1.0),
                            wavy: false,
                        }),
                        ..base.clone()
                    });
                    runs.push(TextRun {
                        len: seg.len() - me,
                        ..base.clone()
                    });
                    runs.retain(|r| r.len > 0);
                }
                _ => runs.push(TextRun {
                    len: seg.len(),
                    ..base.clone()
                }),
            }
            let line = window.text_system().shape_line(
                SharedString::from(seg.to_string()),
                font_size,
                &runs,
                None,
            );
            lines.push(LaidLine { start, line });
            start = end + 1;
        }

        // カーソルが見えるように、横と縦（複数行のとき）にずらす
        let row = row_of(&lines, cursor);
        let cursor_x = lines[row].line.x_for_index(cursor - lines[row].start);
        let width = bounds.size.width;
        let scroll_x = if cursor_x > width - px(8.) {
            cursor_x - width + px(8.)
        } else {
            px(0.)
        };
        let visible = input.rows().max(1);
        let mut scroll_row = input.scroll_row.min(lines.len().saturating_sub(visible));
        if row < scroll_row {
            scroll_row = row;
        } else if row >= scroll_row + visible {
            scroll_row = row + 1 - visible;
        }
        let origin = point(
            bounds.left() - scroll_x,
            bounds.top() - line_height * scroll_row as f32,
        );

        let mut selections = vec![];
        if !selected.is_empty() {
            for (i, l) in lines.iter().enumerate() {
                let end = l.start + l.line.len;
                if selected.end < l.start || selected.start > end {
                    continue;
                }
                let a = selected.start.max(l.start) - l.start;
                let b = selected.end.min(end) - l.start;
                let mut x1 = l.line.x_for_index(b);
                // 改行まで選んでいるときは少し伸ばして分かるようにする
                if selected.end > end {
                    x1 += px(6.);
                }
                let top = origin.y + line_height * i as f32;
                selections.push(fill(
                    Bounds::from_corners(
                        point(origin.x + l.line.x_for_index(a), top),
                        point(origin.x + x1, top + line_height),
                    ),
                    theme::selection(),
                ));
            }
        }
        let cursor = selected.is_empty().then(|| {
            fill(
                Bounds::new(
                    point(origin.x + cursor_x, origin.y + line_height * row as f32),
                    size(px(2.), line_height),
                ),
                theme::accent(),
            )
        });
        PrepaintState {
            lines,
            cursor,
            selections,
            origin,
            scroll_row,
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
        let line_height = window.line_height();
        let origin = prepaint.origin;
        let focused = focus_handle.is_focused(window);
        let lines = std::mem::take(&mut prepaint.lines);
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for q in prepaint.selections.drain(..) {
                window.paint_quad(q);
            }
            for (i, l) in lines.iter().enumerate() {
                l.line
                    .paint(
                        point(origin.x, origin.y + line_height * i as f32),
                        line_height,
                        gpui::TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .ok();
            }
            if focused && let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        });
        let width = lines
            .iter()
            .map(|l| l.line.width)
            .fold(bounds.size.width, |a, b| a.max(b));
        let text_bounds = Bounds::new(origin, size(width, line_height * lines.len() as f32));
        let scroll_row = prepaint.scroll_row;
        self.input.update(cx, |input, _cx| {
            input.last_lines = lines;
            input.last_bounds = Some(text_bounds);
            input.last_line_height = line_height;
            input.scroll_row = scroll_row;
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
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
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::on_clear))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(if focused {
                theme::accent()
            } else {
                theme::border()
            })
            .bg(theme::input_bg())
            .text_color(theme::text())
            .line_height(px(20.))
            .text_size(px(13.))
            .overflow_hidden()
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
