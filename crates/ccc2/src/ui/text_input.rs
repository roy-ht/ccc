//! 入力欄。GPUI の examples/input.rs（Apache-2.0）をもとに、
//! 送信（`Submitted` イベント）と配色を加えたもの。日本語入力（IME）の変換中は送信しない。
//! `multiline()` を付けると複数行を受け付ける（Enter で改行・Shift+Enter で送信、貼り付けた改行も残す）。
//! 1 行の欄は Enter で送信する。

use super::theme;
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    ScrollWheelEvent, ShapedLine, SharedString, Style, TextRun, UTF16Selection, UnderlineStyle,
    Window, actions, div, fill, point, prelude::*, px, relative, size,
};
use std::ops::Range;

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
        EnterKey,
        Clear,
        Newline,
        Up,
        Down,
        SelectUp,
        SelectDown
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(key_bindings());
}

/// 入力欄のキーの割り当て（`TextInput` の中だけで効く）。
fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("TextInput");
    vec![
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
        // 複数行の欄は Enter で改行・Shift+Enter で送信（日本語の入力に合わせる）。1 行の欄は Enter でも送信
        KeyBinding::new("enter", EnterKey, ctx),
        KeyBinding::new("shift-enter", Submit, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("escape", Clear, ctx),
    ]
}

#[cfg(test)]
mod key_tests {
    use super::*;
    use gpui::{Action, KeyContext, Keymap, Keystroke};

    /// `TextInput` の中で `key` を押したときに選ばれる動作。
    fn action_for(key: &str) -> Box<dyn Action> {
        let keymap = Keymap::new(key_bindings());
        let ctx = [KeyContext::parse("TextInput").unwrap()];
        let (found, _) = keymap.bindings_for_input(&[Keystroke::parse(key).unwrap()], &ctx);
        found.first().expect(key).action().boxed_clone()
    }

    #[test]
    fn key_hint_follows_the_enter_rule() {
        // 1 行の欄: 動詞を付けたときだけ「↩」
        assert_eq!(key_hint_for(false, false, None), None);
        assert_eq!(
            key_hint_for(false, false, Some("追加")).as_deref(),
            Some("↩ 追加")
        );
        // 複数行の欄（Shift+Enter で確定・Enter で改行）: 欄の幅を食うので出さない
        assert_eq!(key_hint_for(true, false, Some("送信")), None);
        // 確定しない欄（動詞を付けない）は出さない
        assert_eq!(key_hint_for(true, false, None), None);
        // 1 行で Shift+Enter だけの欄
        assert_eq!(
            key_hint_for(false, true, Some("答える")).as_deref(),
            Some("⇧↩ 答える")
        );
    }

    #[test]
    fn enter_is_newline_key_and_shift_enter_submits() {
        // Enter は EnterKey（複数行の欄では改行・1 行の欄では送信）、Shift+Enter は送信
        assert!(action_for("enter").partial_eq(&EnterKey));
        assert!(action_for("shift-enter").partial_eq(&Submit));
        // 折り返した行の間を上下で動ける
        assert!(action_for("up").partial_eq(&Up));
        assert!(action_for("shift-down").partial_eq(&SelectDown));
    }
}

/// 送信された文字列（複数行の欄は Shift+Enter、1 行の欄は Enter）。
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
    /// 前回描いたときの行数（折り返しを含む）
    visual_rows: usize,
    /// 前回描いたときのカーソルの位置（表示上）。動いたときだけ、カーソルが見えるように送る
    /// （ホイールで送った位置を、カーソルが動くまで保つため）
    last_cursor: Option<usize>,
    /// ホイールで送った量のうち、まだ 1 行に満たない分
    wheel_rest: Pixels,
    is_selecting: bool,
    /// 伏せ字で表示する（secret の値）。コピー・切り取りはしない
    masked: bool,
    /// 複数行を受け付ける
    multiline: bool,
    /// 複数行のとき、欄を広げる上限の行数（既定 MAX_ROWS）
    max_rows: usize,
    /// 複数行のとき、欄を広げる上限をウィンドウの高さの割合で決める（会話の入力欄。`max_rows` より優先）
    max_height_frac: Option<f32>,
    /// 送信（`Submitted`）の後も文を残す（受け取った側が送れなかったときに書き直させないため）
    keep_after_submit: bool,
    /// 1 行の欄でも Enter では送らず、Shift+Enter だけで送る（書きかけで送ってしまわないため）
    shift_enter_only: bool,
    /// 確定のキーで何もしない（受け取る側がいない欄。フォームの自由欄など。送ったことにして文を消さないため）
    no_submit: bool,
    /// `max_height_frac` から求めた、今のウィンドウでの上限の行数（描くたびに求め直す）
    window_rows: Option<usize>,
    /// 前回描いたときに見えていた行数（窓が小さくなって欄が縮んだら、カーソルが見えるように送り直す）
    last_visible: usize,
    /// 選んでいるときに右下に出す、確定のキーの案内の動詞（「送信」「保存」など）。付けた 1 行の欄だけに出す
    submit_label: Option<SharedString>,
}

struct LaidLine {
    start: usize,
    line: ShapedLine,
    /// 欄の幅で折り返した行（末尾が改行ではなく、次の行へそのまま続く）
    wrapped: bool,
}

const MASK: char = '•';

/// 確定のキーの案内の文（`TextInput::key_hint` の中身。テストのため分けてある）。
fn key_hint_for(multiline: bool, shift_only: bool, label: Option<&str>) -> Option<String> {
    // 複数行の欄（Shift+Enter で確定・Enter で改行）は出さない（入力欄の幅を食うため。Epic #272）
    if multiline {
        return None;
    }
    let verb = label?;
    Some(if shift_only {
        format!("⇧↩ {verb}")
    } else {
        format!("↩ {verb}")
    })
}
/// 複数行の欄の右端に、スクロールバーのために空けておく幅
const SCROLLBAR_ROOM: Pixels = px(8.);
/// 複数行のとき、欄を広げる上限の行数（超えた分はスクロール）
const MAX_ROWS: usize = 6;
/// 1 行の高さ（px）
const LINE_HEIGHT: f32 = 20.;

/// 表示上の位置 `idx` を含む行の番号。
fn row_of(lines: &[LaidLine], idx: usize) -> usize {
    lines.iter().rposition(|l| l.start <= idx).unwrap_or(0)
}

impl EventEmitter<Submitted> for TextInput {}

/// 1 行の入力欄を作る。
pub fn input<V: 'static>(
    cx: &mut Context<V>,
    placeholder: impl Into<SharedString>,
) -> Entity<TextInput> {
    let placeholder = placeholder.into();
    cx.new(|cx| TextInput::new(cx, placeholder))
}

/// 複数行の入力欄を作る。
pub fn multiline_input<V: 'static>(
    cx: &mut Context<V>,
    placeholder: impl Into<SharedString>,
) -> Entity<TextInput> {
    let placeholder = placeholder.into();
    cx.new(|cx| TextInput::new(cx, placeholder).multiline())
}

/// 1 行の入力欄で、Enter で `verb`（「追加」など）する欄を作る（選んでいるときに「↩ 追加」を出す）。
pub fn input_to<V: 'static>(
    cx: &mut Context<V>,
    placeholder: impl Into<SharedString>,
    verb: &'static str,
) -> Entity<TextInput> {
    let placeholder = placeholder.into();
    cx.new(|cx| TextInput::new(cx, placeholder).submit_label(verb))
}

/// 複数行の入力欄で、Shift+Enter で `verb` する欄を作る（案内は出さない。`verb` は欄の約束として持つ）。
pub fn multiline_to<V: 'static>(
    cx: &mut Context<V>,
    placeholder: impl Into<SharedString>,
    verb: &'static str,
) -> Entity<TextInput> {
    let placeholder = placeholder.into();
    cx.new(|cx| {
        TextInput::new(cx, placeholder)
            .multiline()
            .submit_label(verb)
    })
}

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
            visual_rows: 1,
            last_cursor: None,
            wheel_rest: px(0.),
            is_selecting: false,
            masked: false,
            multiline: false,
            max_rows: MAX_ROWS,
            max_height_frac: None,
            keep_after_submit: false,
            shift_enter_only: false,
            no_submit: false,
            window_rows: None,
            last_visible: 0,
            submit_label: None,
        }
    }

    /// 確定のキーを押したときと同じように送る（送信のアイコンなど、外から送るとき）。
    pub fn submit_now(&mut self, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            return; // 変換中
        }
        let Some((text, clear)) = edit::submit_plan(
            &self.content,
            self.masked,
            self.no_submit,
            self.keep_after_submit,
        ) else {
            return;
        };
        cx.emit(Submitted(text));
        if clear {
            self.clear(cx);
        }
    }

    /// 確定のキー（Enter・Shift+Enter）で送らない欄にする（受け取る側がいない欄）。文はそのまま残す。
    pub fn no_submit(mut self) -> Self {
        self.no_submit = true;
        self
    }

    /// 確定のキーの案内に出す動詞（例: 「送信」）。1 行の欄は「↩ 送信」を出す。複数行の欄は出さない（幅を食うため）。
    pub fn submit_label(mut self, label: impl Into<SharedString>) -> Self {
        self.submit_label = Some(label.into());
        self
    }

    /// 選んでいるときに出す、確定のキーの案内（決まり: 1 行の欄は Enter で確定。
    /// 複数行の欄は Shift+Enter で確定・Enter で改行だが、欄の幅を食うので案内は出さない）。出さないときは `None`。
    pub fn key_hint(&self) -> Option<String> {
        key_hint_for(
            self.multiline,
            self.shift_enter_only,
            self.submit_label.as_deref(),
        )
    }

    pub fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }

    /// 複数行の欄を広げる上限の行数を変える（長い文を書く欄）。
    pub fn max_rows(mut self, n: usize) -> Self {
        self.max_rows = n.max(1);
        self
    }

    /// 送信の後も文を残す（消すのは受け取った側）。
    pub fn keep_after_submit(mut self) -> Self {
        self.keep_after_submit = true;
        self
    }

    /// 1 行の欄でも Enter では何もせず（改行も入れない）、Shift+Enter で送る。
    pub fn shift_enter_only(mut self) -> Self {
        self.shift_enter_only = true;
        self
    }

    /// 複数行の欄を広げる上限を、ウィンドウの高さの割合（0.5 で半分）にする。ウィンドウの大きさに追従する。
    pub fn max_height_of_window(mut self, frac: f32) -> Self {
        self.max_height_frac = Some(frac);
        self
    }

    /// 今の上限の行数。
    fn row_cap(&self) -> usize {
        self.window_rows.unwrap_or(self.max_rows)
    }

    /// 入力中の文字列（確定前）。
    pub fn text(&self) -> String {
        self.content.to_string()
    }

    fn display_text(&self) -> String {
        edit::display_text(&self.content, self.masked)
    }

    fn to_display(&self, offset: usize) -> usize {
        edit::to_display(&self.content, self.masked, offset)
    }

    fn content_offset(&self, idx: usize) -> usize {
        edit::content_offset(&self.content, self.masked, idx)
    }

    fn rows(&self) -> usize {
        let cap = self.row_cap();
        let rows = edit::rows(&self.content, self.multiline).min(cap);
        if self.multiline {
            // 折り返した行も数える（前回描いたときの行数。変わったら描き直す）
            rows.max(self.visual_rows.min(cap))
        } else {
            rows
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
        self.visual_rows = 1;
        self.last_cursor = None;
        cx.notify();
    }

    /// Enter: 複数行の欄なら改行、1 行の欄なら送信。
    fn enter_key(&mut self, _: &EnterKey, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.newline(&Newline, window, cx);
        } else if !self.shift_enter_only {
            self.submit(&Submit, window, cx);
        }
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

    fn line_bounds(&self) -> (usize, usize) {
        edit::line_bounds(&self.content, self.cursor_offset(), self.multiline)
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        self.submit_now(cx);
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
            let text = edit::pasted(&text, self.multiline);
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
        edit::offset_from_utf16(&self.content, offset)
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        edit::offset_to_utf16(&self.content, offset)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        edit::previous_boundary(&self.content, offset)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        edit::next_boundary(&self.content, offset)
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
        let range = edit::clamp_range(&self.content, self.range_from_utf16(&range_utf16));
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
        self.selected_range = edit::clamp_range(&self.content, self.selected_range.clone());
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 日本語入力から来る範囲・覚えている範囲がずれていても落ちないよう、文字列の中に収めてから使う
        // （ここで panic すると OS との境目を越えられずにアプリごと落ちる）
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let range = edit::clamp_range(&self.content, range);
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
        let range = edit::clamp_range(&self.content, range);
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.marked_range = if new_text.is_empty() {
            None
        } else {
            Some(range.start..range.start + new_text.len())
        };
        // 変換中の選択は new_text の中の位置（UTF-16）。置き換えた範囲の「始まり」からの位置にする
        // （元にした gpui の例は終わりを end に足しており、カーソルが文字列の外を指して後で落ちていた）
        let selected = edit::marked_selection(range.start, new_text, new_selected_range_utf16);
        self.selected_range = edit::clamp_range(&self.content, selected);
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
        // OS（日本語入力の切り替え表示など）から呼ばれる。ここで panic すると OS との境目を越えられずに
        // アプリごと落ちるので、前回描いた行（last_lines）より中身が伸びていても行の中に収める
        let range = self.range_from_utf16(&range_utf16);
        let (a, z) = (self.to_display(range.start), self.to_display(range.end));
        let (s, e) = (a.min(z), a.max(z));
        let row = row_of(&self.last_lines, s);
        let l = &self.last_lines[row];
        let line_end = l.start + l.line.len;
        let s = s.clamp(l.start, line_end);
        let end = e.clamp(s, line_end);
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
    /// カーソルの位置（表示上）
    cursor_at: usize,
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

        // 改行ごとに 1 行として形を整える。複数行の欄では、欄の幅で折り返して別の行にする
        let wrap_width = (input.multiline && bounds.size.width > px(24.))
            .then(|| f32::from(bounds.size.width - px(4.) - SCROLLBAR_ROOM));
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
            let shape = |a: usize, b: usize| {
                window.text_system().shape_line(
                    SharedString::from(seg[a..b].to_string()),
                    font_size,
                    &edit::slice_runs(&runs, a, b),
                    None,
                )
            };
            let full = shape(0, seg.len());
            let starts = match wrap_width {
                Some(w) if f32::from(full.width) > w => {
                    edit::wrap_starts(seg, w, |i| f32::from(full.x_for_index(i)))
                }
                _ => vec![0],
            };
            if starts.len() == 1 {
                lines.push(LaidLine {
                    start,
                    line: full,
                    wrapped: false,
                });
            } else {
                for (k, a) in starts.iter().enumerate() {
                    let b = starts.get(k + 1).copied().unwrap_or(seg.len());
                    lines.push(LaidLine {
                        start: start + a,
                        line: shape(*a, b),
                        wrapped: k + 1 < starts.len(),
                    });
                }
            }
            start = end + 1;
        }

        // カーソルが見えるように、横と縦（複数行のとき）にずらす
        let row = row_of(&lines, cursor);
        let cursor_x = lines[row].line.x_for_index(cursor - lines[row].start);
        let width = bounds.size.width;
        let scroll_x = if !input.multiline && cursor_x > width - px(8.) {
            cursor_x - width + px(8.)
        } else {
            px(0.)
        };
        let visible = input.rows().max(1);
        let mut scroll_row = input.scroll_row.min(lines.len().saturating_sub(visible));
        if input.last_cursor != Some(cursor) || input.last_visible != visible {
            if row < scroll_row {
                scroll_row = row;
            } else if row >= scroll_row + visible {
                scroll_row = row + 1 - visible;
            }
        }
        let origin = point(
            bounds.left() - scroll_x,
            bounds.top() - line_height * scroll_row as f32,
        );

        let cursor_at = cursor;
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
                if selected.end > end && !l.wrapped {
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
            cursor_at,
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
        // 上限を超えて隠れている行があれば、右端にスクロールバーを描く（ホイールで送れる）
        let visible = self.input.read(cx).rows().max(1);
        if let Some((top, h)) = edit::scrollbar(
            lines.len(),
            visible,
            prepaint.scroll_row,
            f32::from(bounds.size.height),
        ) {
            let x = bounds.right() - px(4.);
            window.paint_quad(
                fill(
                    Bounds::new(point(x, bounds.top()), size(px(4.), bounds.size.height)),
                    theme::card(),
                )
                .corner_radii(px(2.)),
            );
            window.paint_quad(
                fill(
                    Bounds::new(point(x, bounds.top() + px(top)), size(px(4.), px(h))),
                    theme::muted(),
                )
                .corner_radii(px(2.)),
            );
        }
        let width = lines
            .iter()
            .map(|l| l.line.width)
            .fold(bounds.size.width, |a, b| a.max(b));
        let text_bounds = Bounds::new(origin, size(width, line_height * lines.len() as f32));
        let scroll_row = prepaint.scroll_row;
        let cursor_at = prepaint.cursor_at;
        let shown_rows = self.input.read(cx).rows().max(1);
        self.input.update(cx, |input, cx| {
            if input.visual_rows != lines.len() {
                // 折り返しで行数が変わったら、欄の高さを合わせて描き直す
                input.visual_rows = lines.len();
                cx.notify();
            }
            input.last_lines = lines;
            input.last_bounds = Some(text_bounds);
            input.last_line_height = line_height;
            input.scroll_row = scroll_row;
            input.last_cursor = Some(cursor_at);
            input.last_visible = shown_rows;
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        if let Some(frac) = self.max_height_frac {
            let h = f32::from(window.viewport_size().height) * frac;
            self.window_rows = Some(edit::rows_for_height(h, LINE_HEIGHT, self.max_rows));
        }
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
            .on_action(cx.listener(Self::enter_key))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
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
            .line_height(px(LINE_HEIGHT))
            .text_size(px(13.))
            .overflow_hidden()
            .child(TextElement { input: cx.entity() })
            // 確定のキーの案内（選んでいるときだけ。文の邪魔にならないよう右下に小さく）
            .when_some(focused.then(|| self.key_hint()).flatten(), |d, h| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .self_end()
                        .pl_2()
                        .text_size(px(11.))
                        .text_color(theme::muted())
                        .child(h),
                )
            })
    }
}

impl TextInput {
    /// 複数行の欄で、上限を超えて隠れている行をホイールで送る。
    /// 端まで送ってそれ以上動かないときは、外（欄を並べたスクロールの枠）へ回す。
    fn on_scroll_wheel(&mut self, e: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let total = self.last_lines.len();
        let visible = self.rows().max(1);
        if !self.multiline || total <= visible {
            return;
        }
        let lh = self.last_line_height.max(px(1.));
        // 下へ送る（中身を上へ動かす）と y は負
        let dy = -e.delta.pixel_delta(lh).y;
        let dir = if dy > px(0.) { 1 } else { -1 };
        if dy == px(0.)
            || edit::scrolled_row(self.scroll_row, dir, total, visible) == self.scroll_row
        {
            // 端に着いている: 外の枠に送らせる
            self.wheel_rest = px(0.);
            return;
        }
        cx.stop_propagation();
        self.wheel_rest += dy;
        let step = (f32::from(self.wheel_rest) / f32::from(lh)).trunc() as isize;
        if step == 0 {
            return;
        }
        self.wheel_rest -= lh * step as f32;
        let next = edit::scrolled_row(self.scroll_row, step, total, visible);
        self.scroll_row = next;
        cx.stop_propagation();
        cx.notify();
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// 入力欄の編集の計算（描画に依存しない部分。テストできるように分けてある）。
/// 位置はすべて `content` の中のバイト位置。表示上の位置は、伏せ字なら 1 文字が MASK 1 つ（改行はそのまま）。
mod edit {
    use super::MASK;
    use gpui::TextRun;
    use unicode_segmentation::UnicodeSegmentation;

    fn display_len(c: char) -> usize {
        if c == '\n' { 1 } else { MASK.len_utf8() }
    }

    /// 画面に出す文字列（伏せ字なら改行以外の 1 文字を MASK 1 つにする）。
    pub fn display_text(content: &str, masked: bool) -> String {
        if masked {
            content
                .chars()
                .map(|c| if c == '\n' { '\n' } else { MASK })
                .collect()
        } else {
            content.to_string()
        }
    }

    /// 中身の位置 → 表示上の位置。
    pub fn to_display(content: &str, masked: bool, offset: usize) -> usize {
        if masked {
            content[..offset.min(content.len())]
                .chars()
                .map(display_len)
                .sum()
        } else {
            offset
        }
    }

    /// 表示上の位置 → 中身の位置。
    pub fn content_offset(content: &str, masked: bool, idx: usize) -> usize {
        if !masked {
            return idx;
        }
        let mut d = 0;
        for (i, c) in content.char_indices() {
            if d >= idx {
                return i;
            }
            d += display_len(c);
        }
        content.len()
    }

    /// `runs` のうち、`a..b`（バイト）にかかる部分を切り出す。
    pub fn slice_runs(runs: &[TextRun], a: usize, b: usize) -> Vec<TextRun> {
        let mut out = vec![];
        let mut at = 0;
        for r in runs {
            let (s, e) = (at.max(a), (at + r.len).min(b));
            if s < e {
                out.push(TextRun {
                    len: e - s,
                    ..r.clone()
                });
            }
            at += r.len;
        }
        out
    }

    /// 欄の幅 `width` で折り返したときの各行の始まり（先頭の 0 を含む）。
    /// `x_of(i)` は先頭から i バイト目までの幅。空白があればその後ろで、無ければ文字の間で折る。
    /// 一番上に見えている行 `row` を `step` 行送ったときの行（`total` 行のうち `visible` 行が見える）。
    pub fn scrolled_row(row: usize, step: isize, total: usize, visible: usize) -> usize {
        let max = total.saturating_sub(visible);
        row.saturating_add_signed(step).min(max)
    }

    pub fn wrap_starts(text: &str, width: f32, x_of: impl Fn(usize) -> f32) -> Vec<usize> {
        let mut starts = vec![0];
        let mut row = 0;
        let mut row_x = 0.0;
        let mut space: Option<usize> = None;
        for (i, c) in text.char_indices() {
            let end = i + c.len_utf8();
            if i > row && x_of(end) - row_x > width {
                let br = space.filter(|s| *s > row && *s <= i).unwrap_or(i);
                starts.push(br);
                row = br;
                row_x = x_of(br);
                space = None;
            }
            if c == ' ' || c == '\t' {
                space = Some(end);
            }
        }
        starts
    }

    /// 欄の高さに使う行数（複数行なら、改行の数 + 1。上限は呼び出し側で決める）。
    /// 高さ `h`（px）に入る行数。少なくとも `min` 行（窓が小さくても今までの上限は保つ）。
    pub fn rows_for_height(h: f32, line_height: f32, min: usize) -> usize {
        ((h / line_height).floor() as usize).max(min)
    }

    /// スクロールバーのつまみの位置と高さ（px）。全部見えているときは None。
    pub fn scrollbar(
        total: usize,
        visible: usize,
        scroll_row: usize,
        height: f32,
    ) -> Option<(f32, f32)> {
        if total <= visible || total == 0 {
            return None;
        }
        let h = (height * visible as f32 / total as f32).max(12.0_f32.min(height));
        let top = (height - h) * scroll_row.min(total - visible) as f32 / (total - visible) as f32;
        Some((top, h))
    }

    pub fn rows(content: &str, multiline: bool) -> usize {
        if multiline {
            content.matches('\n').count() + 1
        } else {
            1
        }
    }

    /// カーソルのある行の先頭と末尾（複数行でなければ全体の先頭と末尾）。
    pub fn line_bounds(content: &str, cur: usize, multiline: bool) -> (usize, usize) {
        if !multiline {
            return (0, content.len());
        }
        let start = content[..cur].rfind('\n').map_or(0, |i| i + 1);
        let end = content[cur..].find('\n').map_or(content.len(), |i| cur + i);
        (start, end)
    }

    /// 貼り付ける文字列（改行は LF にそろえる。1 行の欄では空白にする）。
    pub fn pasted(text: &str, multiline: bool) -> String {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if multiline {
            text
        } else {
            text.replace('\n', " ")
        }
    }

    /// 送信する文字列。伏せ字（secret の値）は前後の空白も含めてそのまま。空なら None。
    pub fn submitted(content: &str, masked: bool) -> Option<String> {
        let text = if masked { content } else { content.trim() };
        (!text.is_empty()).then(|| text.to_string())
    }

    /// 確定のキーを押したときに送る文と、送った後に欄を空けるか。送らない欄（`no_submit`）と空の欄は None
    /// （受け取る側がいない欄で送ったことにして文を消すと、書いた文が消える。Epic #272 のフォームの不具合）。
    pub fn submit_plan(
        content: &str,
        masked: bool,
        no_submit: bool,
        keep: bool,
    ) -> Option<(String, bool)> {
        if no_submit {
            return None;
        }
        submitted(content, masked).map(|t| (t, !keep))
    }

    /// 変換中の文字を `start` に置いたときの選択（`sel_utf16` は変換中の文字の中の位置。無ければ末尾）。
    pub fn marked_selection(
        start: usize,
        new_text: &str,
        sel_utf16: Option<std::ops::Range<usize>>,
    ) -> std::ops::Range<usize> {
        match sel_utf16 {
            Some(r) => {
                start + offset_from_utf16(new_text, r.start)
                    ..start + offset_from_utf16(new_text, r.end)
            }
            None => start + new_text.len()..start + new_text.len(),
        }
    }

    /// 範囲を、文字列の中・文字の区切りに収める（始まりが終わりより後ろなら入れ替える）。
    pub fn clamp_range(content: &str, r: std::ops::Range<usize>) -> std::ops::Range<usize> {
        let fit = |mut i: usize| {
            i = i.min(content.len());
            while !content.is_char_boundary(i) {
                i -= 1;
            }
            i
        };
        let (a, b) = (fit(r.start), fit(r.end));
        a.min(b)..a.max(b)
    }

    pub fn offset_from_utf16(content: &str, offset: usize) -> usize {
        let mut utf8 = 0;
        let mut utf16 = 0;
        for ch in content.chars() {
            if utf16 >= offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    pub fn offset_to_utf16(content: &str, offset: usize) -> usize {
        let mut utf16 = 0;
        let mut utf8 = 0;
        for ch in content.chars() {
            if utf8 >= offset {
                break;
            }
            utf8 += ch.len_utf8();
            utf16 += ch.len_utf16();
        }
        utf16
    }

    /// ひとつ前・ひとつ後の文字の区切り（絵文字の結合なども 1 文字として扱う）。
    pub fn previous_boundary(content: &str, offset: usize) -> usize {
        content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    pub fn next_boundary(content: &str, offset: usize) -> usize {
        content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(content.len())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn submit_plan_keeps_text_in_boxes_without_a_receiver() {
            // ふつうの欄: 送って空ける
            assert_eq!(
                submit_plan(" 書いた文 ", false, false, false),
                Some(("書いた文".into(), true))
            );
            // 送った後も残す欄
            assert_eq!(
                submit_plan("書いた文", false, false, true),
                Some(("書いた文".into(), false))
            );
            // 受け取る側がいない欄（フォームの自由欄・text の質問）: Enter・Shift+Enter で送らず、文も消さない
            assert_eq!(submit_plan("書いた文", false, true, false), None);
            // 空なら送らない
            assert_eq!(submit_plan("  ", false, false, false), None);
        }

        #[test]
        fn rows_follow_window_height() {
            // 窓の高さの半分（900px なら 450px）に入る行数。小さい窓でも今までの上限は保つ
            assert_eq!(rows_for_height(450., 20., 6), 22);
            assert_eq!(rows_for_height(80., 20., 6), 6);
        }

        #[test]
        fn scrollbar_thumb() {
            assert_eq!(scrollbar(5, 6, 0, 120.), None);
            assert_eq!(scrollbar(20, 10, 0, 200.), Some((0., 100.)));
            assert_eq!(scrollbar(20, 10, 10, 200.), Some((100., 100.)));
            // つまみは小さくなりすぎない
            let (_, h) = scrollbar(1000, 10, 0, 200.).unwrap();
            assert_eq!(h, 12.);
        }

        #[test]
        fn wheel_scroll_stays_inside_hidden_rows() {
            // 20 行のうち 10 行が見える: 一番上に来られるのは 0〜10 行目
            assert_eq!(scrolled_row(0, 3, 20, 10), 3);
            assert_eq!(scrolled_row(8, 5, 20, 10), 10, "下の端で止まる");
            assert_eq!(scrolled_row(2, -5, 20, 10), 0, "上の端で止まる");
            assert_eq!(scrolled_row(0, 4, 5, 10), 0, "隠れた行が無ければ動かない");
        }

        #[test]
        fn ranges_are_kept_inside_the_text() {
            let s = "あい"; // 6 バイト
            assert_eq!(clamp_range(s, 0..3), 0..3);
            assert_eq!(clamp_range(s, 6..9), 6..6, "末尾より後ろ");
            assert_eq!(clamp_range(s, 1..4), 0..3, "文字の途中は手前の区切りへ");
            assert_eq!(
                clamp_range(s, std::ops::Range { start: 6, end: 3 }),
                3..6,
                "逆向きは入れ替える"
            );
            assert_eq!(clamp_range("", 2..5), 0..0);
        }

        #[test]
        fn selection_while_composing_stays_inside_the_marked_text() {
            // 「x」の後ろで「あ」→「あい」と変換中。カーソルは変換中の文字の末尾（UTF-16 で 2）
            assert_eq!(marked_selection(1, "あい", Some(2..2)), 7..7);
            assert_eq!(marked_selection(1, "あい", Some(0..1)), 1..4);
            assert_eq!(marked_selection(1, "あい", None), 7..7);
        }

        #[test]
        fn composing_inside_wrapped_text() {
            // 折り返す長さの文の途中で日本語を変換する（replace_and_mark_text_in_range と同じ手順）
            let x = |i: usize| i as f32; // 1 バイトを幅 1 とする
            let before = "あいうえお かきくけこ さしすせそ";
            let at = clamp_range(before, 7..7).start; // 文字の途中は手前の区切りへ
            assert_eq!(at, 6);
            let marked = "たち";
            let content = format!("{}{marked}{}", &before[..at], &before[at..]);
            let range = at..at + marked.len();
            let sel = clamp_range(&content, marked_selection(at, marked, Some(1..1)));
            assert_eq!(sel, at + 3..at + 3, "変換中の 1 文字目の後ろ");
            // 折り返しの行の始まりはどれも文字の区切りで、変換中の範囲・カーソルは文の中にある
            let starts = wrap_starts(&content, 10.0, x);
            assert!(starts.len() > 2, "{starts:?}");
            assert!(starts.iter().all(|i| content.is_char_boundary(*i)));
            assert!(range.end <= content.len() && sel.end <= content.len());
            // 変換中の下線の範囲を、折り返した行ごとに切り分けても長さは変わらない
            let run = |len| TextRun {
                len,
                font: gpui::font("x"),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let runs = [
                run(range.start),
                run(marked.len()),
                run(content.len() - range.end),
            ];
            let mut total = 0;
            for (k, a) in starts.iter().enumerate() {
                let b = starts.get(k + 1).copied().unwrap_or(content.len());
                total += slice_runs(&runs, *a, b)
                    .iter()
                    .map(|r| r.len)
                    .sum::<usize>();
            }
            assert_eq!(total, content.len());
        }

        #[test]
        fn wrap_at_space_or_char() {
            // 1 文字 = 幅 1 として、幅 5 で折り返す
            let x = |i: usize| i as f32;
            assert_eq!(wrap_starts("abc def ghi", 5.0, x), vec![0, 4, 8]);
            assert_eq!(wrap_starts("abcdefghij", 4.0, x), vec![0, 4, 8]);
            assert_eq!(wrap_starts("abc", 5.0, x), vec![0]);
            // 全角（3 バイト）は文字の境目で折る
            let w = |i: usize| (i / 3) as f32;
            assert_eq!(wrap_starts("あいうえお", 2.0, w), vec![0, 6, 12]);
        }

        #[test]
        fn slice_runs_keeps_lengths() {
            let base = TextRun {
                len: 0,
                font: gpui::font("Menlo"),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let runs = vec![
                TextRun {
                    len: 3,
                    ..base.clone()
                },
                TextRun { len: 4, ..base },
            ];
            let lens: Vec<usize> = slice_runs(&runs, 2, 6).iter().map(|r| r.len).collect();
            assert_eq!(lens, vec![1, 3]);
        }

        #[test]
        fn masked_positions_round_trip() {
            let s = "aあ\nb";
            assert_eq!(display_text(s, true), "••\n•");
            assert_eq!(display_text(s, false), s);
            // 中身の各位置 → 表示 → 中身で元に戻る
            for (i, _) in s.char_indices().chain([(s.len(), ' ')]) {
                let d = to_display(s, true, i);
                assert_eq!(content_offset(s, true, d), i, "{i}");
            }
            assert_eq!(to_display(s, true, s.len()), display_text(s, true).len());
            assert_eq!(to_display(s, false, 3), 3);
        }

        #[test]
        fn lines_and_rows() {
            let s = "ab\ncd\nef";
            assert_eq!(line_bounds(s, 4, true), (3, 5));
            assert_eq!(line_bounds(s, 0, true), (0, 2));
            assert_eq!(line_bounds(s, s.len(), true), (6, 8));
            assert_eq!(line_bounds(s, 4, false), (0, s.len()));
            assert_eq!(rows(s, true), 3);
            assert_eq!(rows(s, false), 1);
            assert_eq!(rows(&"\n".repeat(20), true), 21);
        }

        #[test]
        fn paste_and_submit() {
            assert_eq!(pasted("a\r\nb\rc", true), "a\nb\nc");
            assert_eq!(pasted("a\r\nb", false), "a b");
            assert_eq!(submitted("  x \n", false).as_deref(), Some("x"));
            assert_eq!(submitted("  x \n", true).as_deref(), Some("  x \n"));
            assert_eq!(submitted("   ", false), None);
            assert_eq!(submitted("", true), None);
        }

        #[test]
        fn utf16_and_boundaries() {
            // 「👍🏽」は 2 つの code point（UTF-16 で 4）だが 1 文字
            let s = "a👍🏽b";
            let after = 1 + "👍🏽".len();
            assert_eq!(offset_to_utf16(s, after), 5);
            assert_eq!(offset_from_utf16(s, 5), after);
            assert_eq!(next_boundary(s, 1), after);
            assert_eq!(previous_boundary(s, after), 1);
            assert_eq!(previous_boundary(s, 0), 0);
            assert_eq!(next_boundary(s, s.len()), s.len());
        }
    }
}
