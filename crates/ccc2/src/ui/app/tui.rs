//! TUI の画面（Main session・Epic Agent の claude の端末）を、キーボードで直接操作する。
//!
//! - 画面を押すとフォーカスが入り（枠の色が変わる）、画面の外を押すと外れる
//! - フォーカス中のキーは、人間の打鍵として claude の端末へ送る（`typer.rs` → 実行基盤の `terminal.type`）
//!   - Enter・Backspace・Tab・Esc・矢印・Home/End・PageUp/PageDown・Ctrl+文字などは「キーの名前」で送り、
//!     端末のバイト列への変換は実行基盤（ghostty）が claude のキーボードのモードに合わせて行う
//!   - 文字は日本語入力（IME）を通す（`EntityInputHandler`）。確定した文字だけを送り、変換中の文字は
//!     端末のカーソルの位置に下線付きで重ねて描く。変換の候補の窓もそこに出す（`bounds_for_range`）
//! - 端末のカーソルを、端末の状態（位置・見える/見えない）に従って描く。フォーカス中は塗りつぶしのブロック、
//!   外れているときは枠だけ。点滅はしない
//! - ⌘ の付くキーは ccc2 の側に残す: ⌘C は画面で選んだ文字のコピー、⌘A は全部を選ぶ、⌘V は端末への貼り付け
//!   （claude が求めていればブラケットペーストになる）。ほかの ⌘ の操作（ウィンドウなど）は今まで通り
//! - マウスのホイールで画面（と履歴）をスクロールできる

use super::*;
use crate::ui::markdown::Rich;
use crate::ui::selectable::{CopySelection, SelectAllText};
use ccc2_rt::{ScreenCursor, Typed};
use gpui::{
    BorderStyle, Bounds, ClipboardItem, CursorStyle, ElementInputHandler, EntityInputHandler,
    FocusHandle, Font, KeyDownEvent, Keystroke, MouseMoveEvent, MouseUpEvent, ShapedLine,
    TextAlign, TextRun, UTF16Selection, UnderlineStyle,
};
use std::ops::Range;
use unicode_width::UnicodeWidthChar;

/// 画面に出す行数（画面と履歴の末尾）。
const TUI_LINES: usize = 300;
/// 画面の 1 行の高さ。
const LINE_H: Pixels = px(16.);
/// カーソルが文字の下の空いた行にあるとき、足してよい空の行の数（端末の高さより多くは要らない）。
const MAX_PAD_ROWS: usize = 200;

/// 画面に出す行と、カーソルを描く場所（`place`）。
#[derive(Debug, PartialEq)]
pub(crate) struct Placed {
    /// 出す行の、読んだ文字の中での最初の行
    pub start: usize,
    pub rows: Vec<String>,
    pub cursor: Option<CursorSpot>,
}

/// カーソルを描く場所。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CursorSpot {
    /// 何行目か（`Placed::rows` の中）
    pub row: usize,
    /// カーソルより左の文字（行が短いときは空白で埋める）。この幅がカーソルの左の端になる
    pub before: String,
    /// カーソルの下の文字（無ければ空白）
    pub under: String,
    /// claude が端末のカーソルを隠していれば false
    pub visible: bool,
}

/// 画面の文字（履歴を含む）の末尾 `n` 行と、その中のカーソルの場所を決める。
/// 行の選び方は `tail_lines` と同じ（末尾の空の行は除く）。カーソルが末尾の空の行にあれば、そこまで空の行を足す。
pub(crate) fn place(screen: &str, n: usize, cursor: Option<ScreenCursor>) -> Placed {
    let lines: Vec<&str> = screen.lines().collect();
    let end = lines
        .iter()
        .rposition(|l| !l.trim().is_empty())
        .map(|i| i + 1)
        .unwrap_or(0);
    let start = end.saturating_sub(n);
    let mut rows: Vec<String> = lines[start..end].iter().map(|l| l.to_string()).collect();
    let spot = cursor.and_then(|c| {
        let row = c.line.checked_sub(start)?;
        if row >= rows.len() + MAX_PAD_ROWS {
            return None;
        }
        while rows.len() <= row {
            rows.push(String::new());
        }
        let (before, under) = split_at_cell(&rows[row], c.col);
        Some(CursorSpot {
            row,
            before,
            under,
            visible: c.visible,
        })
    });
    Placed {
        start,
        rows,
        cursor: spot,
    }
}

/// SGR の飾りの付いた 1 行を、文字と飾り（反転・太字）にする。色はまだ使わない（画面の色の決まりに合わせる）。
/// 色を除くほかのエスケープ（リンクなど）は読み飛ばす。行末の飾りの無い空白は除く（反転の空白は残す。claude の自前のカーソル）。
pub(crate) fn sgr_line(line: &str) -> Rich {
    let mut out = Rich::default();
    let mut st = crate::ui::markdown::Style::default();
    let mut chars = line.chars().peekable();
    let mut plain = String::new();
    let flush = |out: &mut Rich, plain: &mut String, st| {
        out.push(plain, st);
        plain.clear();
    };
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            plain.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                let mut params = String::new();
                let mut fin = None;
                for d in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&d) {
                        fin = Some(d);
                        break;
                    }
                    params.push(d);
                }
                if fin != Some('m') {
                    continue;
                }
                flush(&mut out, &mut plain, st);
                let mut ps = params.split(';').peekable();
                if params.is_empty() {
                    st.bold = false;
                    st.inverse = false;
                }
                while let Some(p) = ps.next() {
                    match p {
                        "" | "0" => {
                            st.bold = false;
                            st.inverse = false;
                        }
                        "1" => st.bold = true,
                        "22" => st.bold = false,
                        "7" => st.inverse = true,
                        "27" => st.inverse = false,
                        // 色（38;5;n / 38;2;r;g;b）は引数ごと読み飛ばす
                        "38" | "48" | "58" => match ps.next() {
                            Some("5") => {
                                ps.next();
                            }
                            Some("2") => {
                                for _ in 0..3 {
                                    ps.next();
                                }
                            }
                            _ => {}
                        },
                        _ => {}
                    }
                }
            }
            // OSC（リンクなど）: BEL か ESC \ まで
            Some(']') => {
                while let Some(d) = chars.next() {
                    if d == '\x07' {
                        break;
                    }
                    if d == '\x1b' {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    flush(&mut out, &mut plain, st);
    // 行末の、飾りの無い空白を除く
    while let Some((n, last)) = out.runs.last_mut() {
        let tail = &out.text[out.text.len() - *n..];
        let kept = tail.trim_end_matches(' ').len();
        if last.inverse || kept == tail.len() {
            break;
        }
        let cut = *n - kept;
        out.text.truncate(out.text.len() - cut);
        *n = kept;
        if *n == 0 {
            out.runs.pop();
        } else {
            break;
        }
    }
    out
}

/// 行を、端末の升目で `col` 番目のところで分ける（左の文字・その升の文字）。全角は 2 升。
fn split_at_cell(line: &str, col: usize) -> (String, String) {
    let mut cells = 0;
    for (i, ch) in line.char_indices() {
        if cells >= col {
            return (line[..i].to_string(), ch.to_string());
        }
        cells += ch.width().unwrap_or(0);
    }
    let mut before = line.to_string();
    before.extend(std::iter::repeat_n(' ', col.saturating_sub(cells)));
    (before, " ".to_string())
}

/// 変換中の文字を描いた場所（変換の候補の窓を合わせる）。
#[derive(Clone)]
struct ImeSpot {
    /// 変換中の文字の左上（ウィンドウの座標）
    origin: Point<Pixels>,
    font: Font,
    font_size: Pixels,
}

/// フォーカス中のキーをどう扱うか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyAction {
    /// キーの名前で端末へ送る（`enter` / `shift+tab` / `ctrl+c` など）
    Key(String),
    /// クリップボードの中身を端末へ貼り付ける（⌘V）
    Paste,
    /// 端末へは送らない。文字なら日本語入力の受け口（`replace_text_in_range`）に届く。⌘ の操作は ccc2 が扱う
    Pass,
}

/// 名前で送るキー（文字にならないもの）。gpui のキーの名前 → 実行基盤のキーの名前。
fn special(key: &str) -> Option<&'static str> {
    Some(match key {
        "enter" => "enter",
        "backspace" => "backspace",
        "tab" => "tab",
        "escape" => "esc",
        "up" => "up",
        "down" => "down",
        "left" => "left",
        "right" => "right",
        "home" => "home",
        "end" => "end",
        "pageup" => "pageup",
        "pagedown" => "pagedown",
        "delete" => "delete",
        "insert" => "insert",
        "f1" => "f1",
        "f2" => "f2",
        "f3" => "f3",
        "f4" => "f4",
        "f5" => "f5",
        "f6" => "f6",
        "f7" => "f7",
        "f8" => "f8",
        "f9" => "f9",
        "f10" => "f10",
        "f11" => "f11",
        "f12" => "f12",
        _ => return None,
    })
}

/// キーの扱いを決める（画面のフォーカス中に押されたキー）。
pub(crate) fn key_action(k: &Keystroke) -> KeyAction {
    let m = &k.modifiers;
    if m.platform {
        return if k.key == "v" && !m.control && !m.alt {
            KeyAction::Paste
        } else {
            KeyAction::Pass
        };
    }
    let mods = |shift: bool| {
        let mut s = String::new();
        if m.control {
            s.push_str("ctrl+");
        }
        if m.alt {
            s.push_str("alt+");
        }
        if shift {
            s.push_str("shift+");
        }
        s
    };
    if let Some(name) = special(&k.key) {
        return KeyAction::Key(format!("{}{name}", mods(m.shift)));
    }
    if m.control {
        // Ctrl+文字。Shift で大文字になったキーは元のキーで送る（実行基盤のキーの名前は小文字）
        let key = k.key.to_lowercase();
        let key = if key == " " { "space".to_string() } else { key };
        return KeyAction::Key(format!("{}{key}", mods(m.shift)));
    }
    // 文字（Shift・Option で変わる文字を含む）は日本語入力の受け口から届く
    KeyAction::Pass
}

/// TUI の画面のキーの受け口（フォーカスと日本語入力）。表示中のエージェントへ送る。
pub struct TermKeys {
    pub focus: FocusHandle,
    /// 送り先（表示しているエージェント。描くたびに合わせる）
    pub agent: String,
    /// 日本語入力で変換中の文字（確定するまで送らない）
    pub marked: String,
    /// 前回描いた画面の位置（カーソルの位置がわからないときに、変換の候補の窓を出す場所）
    bounds: Option<Bounds<Pixels>>,
    /// 前回描いたカーソルの位置（変換中の文字の左上。変換の候補の窓を出す場所）
    ime: Option<ImeSpot>,
    /// TUI の画面のスクロール（打ったら下の端へ送り、打っている位置を見せる）
    scroll: ScrollHandle,
    shared: SharedRef,
}

impl TermKeys {
    pub fn new(shared: SharedRef, scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        TermKeys {
            focus: cx.focus_handle(),
            agent: String::new(),
            marked: String::new(),
            bounds: None,
            ime: None,
            scroll,
            shared,
        }
    }

    /// 打っている位置（claude の入力欄・カーソル）を見せる。画面いっぱいの claude は入力欄が画面の下の端にあり、
    /// 欄が端末より低いと、上を見ている間は打っても見えない。端末と同じく、打ったら下の端へ送る
    fn follow_input(&self) {
        self.scroll.scroll_to_bottom();
    }

    fn send(&self, input: Vec<Typed>) {
        if self.agent.is_empty() || input.is_empty() {
            return;
        }
        self.follow_input();
        let typer = self.shared.lock().unwrap().typer.clone();
        if let Some(t) = typer {
            t.send(&self.agent, input);
        }
    }

    fn key_down(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) {
        match key_action(&e.keystroke) {
            KeyAction::Key(name) => {
                self.send(vec![Typed::Key(name)]);
                cx.stop_propagation();
                cx.notify();
            }
            KeyAction::Paste => {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text())
                    && !text.is_empty()
                {
                    self.send(vec![Typed::Paste(text)]);
                }
                cx.stop_propagation();
            }
            KeyAction::Pass => {}
        }
    }

    fn marked_utf16(&self) -> usize {
        self.marked.encode_utf16().count()
    }
}

impl EntityInputHandler for TermKeys {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        // 外から来る範囲は変換中の文字の中に収めてから使う（OS から呼ばれる関数で panic させない）
        let units: Vec<u16> = self.marked.encode_utf16().collect();
        let end = range.end.min(units.len());
        let start = range.start.min(end);
        *adjusted = Some(start..end);
        String::from_utf16(&units[start..end]).ok()
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let n = self.marked_utf16();
        Some(UTF16Selection {
            range: n..n,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        (!self.marked.is_empty()).then(|| 0..self.marked_utf16())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked.clear();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 確定した文字（日本語入力を使わない文字もここに来る）
        self.marked.clear();
        if !text.is_empty() {
            self.send(vec![Typed::Text(text.to_string())]);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.marked.is_empty() && !new_text.is_empty() {
            // 変換を始めたら、変換中の文字を出す位置（カーソル）を見せる
            self.follow_input();
        }
        self.marked = new_text.to_string();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // 変換の候補の窓は、変換中の文字（カーソルの位置）の、聞かれた範囲の下に出す
        if let Some(ime) = &self.ime {
            let units: Vec<u16> = self.marked.encode_utf16().collect();
            let a = range_utf16.start.min(units.len());
            let b = range_utf16.end.clamp(a, units.len());
            let mut width = |u: &[u16]| {
                let t = String::from_utf16_lossy(u);
                shape(window, &t, &ime.font, ime.font_size, gpui::black(), None).width
            };
            let x = ime.origin.x + width(&units[..a]);
            let w = width(&units[a..b]).max(px(1.));
            return Some(Bounds::new(
                gpui::point(x, ime.origin.y),
                gpui::size(w, LINE_H),
            ));
        }
        // カーソルの位置がわからない（古い実行基盤）: 画面の左下（変換中の文字を出す行）のあたり
        let b = self.bounds.unwrap_or(element_bounds);
        Some(Bounds::new(
            gpui::point(b.left() + px(8.), b.bottom() - px(20.)),
            gpui::size(px(1.), px(16.)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl BoardApp {
    /// TUI の画面（キーボードで直接操作できる）。`agent` は表示しているエージェント。
    pub(super) fn tui_view(&self, agent: &str, screen: &str, cx: &mut Context<Self>) -> AnyElement {
        let keys = self.term.clone();
        if keys.read(cx).agent != agent {
            let agent = agent.to_string();
            keys.update(cx, |k, _| {
                k.agent = agent;
                k.marked.clear();
            });
        }
        let (focus, marked) = {
            let k = keys.read(cx);
            (k.focus.clone(), k.marked.clone())
        };
        let focused = self.tui_focused;
        let sel = &self.tui_select;
        sel.begin();
        let cursor = self.agents.get(agent).and_then(|a| a.cursor);
        let styled = self.agents.get(agent).and_then(|a| a.styled.as_deref());
        let styled: Vec<&str> = styled.map(|s| s.lines().collect()).unwrap_or_default();
        let placed = place(screen, TUI_LINES, cursor);
        let rows: Vec<AnyElement> = placed
            .rows
            .iter()
            .enumerate()
            .map(|(i, l)| {
                // 飾り（反転など）の付いた同じ行があれば、それで描く。文字が合わなければ飾りなしで
                let rich = styled
                    .get(placed.start + i)
                    .map(|s| sgr_line(s))
                    .filter(|r| r.text.trim_end() == l.trim_end())
                    .unwrap_or_else(|| Rich::plain(l));
                div()
                    .h(LINE_H)
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(sel.text((0, i as u32), &rich, "\n", ""))
                    .into_any_element()
            })
            .collect();
        let spot = placed.cursor;
        // カーソルの位置がわからない（古い実行基盤）ときだけ、変換中の文字を画面の下に出す
        let marked_below = spot.is_none() && !marked.is_empty();
        if spot.is_none() {
            keys.update(cx, |k, _| k.ime = None);
        }
        let cursor_layer = spot.map(|spot| {
            let keys = keys.clone();
            let marked = marked.clone();
            gpui::canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    paint_cursor(bounds, &spot, &marked, focused, &keys, window, cx)
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        });
        let input_keys = keys.clone();
        let input_focus = focus.clone();
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h(px(60.))
            .rounded_md()
            .bg(theme::input_bg())
            .border_1()
            .border_color(if focused {
                theme::accent()
            } else {
                theme::border()
            })
            .child(
                div()
                    .id(SharedString::from(format!("tui-{agent}")))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .overflow_y_scroll()
                    .track_scroll(&self.tui_scroll)
                    .track_focus(&focus)
                    // ⌘C・⌘A は選んだ文字のコピー・全部を選ぶ（会話の欄と同じ）
                    .key_context("Selectable")
                    .cursor(CursorStyle::IBeam)
                    .font_family(theme::mono())
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(theme::dim())
                    .on_key_down({
                        let keys = keys.clone();
                        move |e: &KeyDownEvent, _window, cx| {
                            keys.update(cx, |k, cx| k.key_down(e, cx));
                        }
                    })
                    .on_action(cx.listener(|this, _: &CopySelection, _, cx| {
                        if let Some(t) = this.tui_select.selected_text() {
                            cx.write_to_clipboard(ClipboardItem::new_string(t));
                            this.flash("コピーしました");
                            cx.notify();
                        }
                    }))
                    .on_action(cx.listener(|this, _: &SelectAllText, _, cx| {
                        this.tui_select.select_all();
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                            let f = this.term.read(cx).focus.clone();
                            window.focus(&f, cx);
                            this.tui_select.mouse_down(e.position, e.modifiers.shift);
                            cx.notify();
                        }),
                    )
                    .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                        // 画面の外を押したら外す（ほかの入力欄を押したときは、そちらにフォーカスが移る）
                        let f = this.term.read(cx).focus.clone();
                        if f.is_focused(window) {
                            window.blur(cx);
                            cx.notify();
                        }
                    }))
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        if this.tui_select.mouse_move(e.position) {
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseUpEvent, _, _| {
                            this.tui_select.mouse_up(e.position);
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseUpEvent, _, _| {
                            this.tui_select.mouse_up(e.position);
                        }),
                    )
                    // 日本語入力の受け口（フォーカス中だけ有効）
                    .child(
                        gpui::canvas(
                            |_, _, _| (),
                            move |bounds, _, window, cx| {
                                input_keys.update(cx, |k, _| k.bounds = Some(bounds));
                                window.handle_input(
                                    &input_focus,
                                    ElementInputHandler::new(bounds, input_keys.clone()),
                                    cx,
                                );
                            },
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .children(rows)
                            // カーソルと変換中の文字は、行の上に重ねて描く（行と一緒にスクロールする）
                            .children(cursor_layer),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(2.))
                    .border_t_1()
                    .border_color(theme::border())
                    .text_xs()
                    .when(marked_below, |d| {
                        d.child(div().text_color(theme::muted()).child("変換中:"))
                            .child(
                                div()
                                    .text_color(theme::text())
                                    .underline()
                                    .child(marked.clone()),
                            )
                    })
                    .when(!marked_below, |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(if focused {
                                    gpui::Hsla::from(theme::accent())
                                } else {
                                    theme::muted()
                                })
                                .child(if focused {
                                    "キー入力中（外を押すと解除・⌘V 貼り付け・⌘C コピー）"
                                } else {
                                    "画面を押すと、キーボードで直接操作できます"
                                }),
                        )
                    }),
            )
            .into_any_element()
    }

    /// TUI の画面を開いているときの読み直し（短い間隔で呼ぶ）。
    /// フォーカス中は打った結果が早く見えるよう、画面を頻繁に読み直して描き直す。
    pub(super) fn tui_tick(&mut self, cx: &mut Context<Self>) {
        if !self.show_tui {
            self.tui_opened = None;
            return;
        }
        let Some(agent) = self.side_agent() else {
            return;
        };
        if self.tui_opened.as_deref() != Some(agent.as_str()) {
            // 開いた・切り替えたときは下の端（入力欄）から見せる
            self.tui_opened = Some(agent.clone());
            self.tui_scroll.scroll_to_bottom();
            cx.notify();
        }
        let every = if self.tui_focused {
            Duration::from_millis(200)
        } else {
            Duration::from_millis(1000)
        };
        self.request_read(&agent, every);
        let (screen, at, cursor, styled) = {
            let s = self.shared.lock().unwrap();
            match s.agents.get(&agent) {
                Some(a) => (a.screen.clone(), a.screen_at, a.cursor, a.styled.clone()),
                None => return,
            }
        };
        let Some(view) = self.agents.get_mut(&agent) else {
            return;
        };
        if view.screen_at == at {
            return;
        }
        // 下の端を見ていれば、新しい行が出たときも下の端に付いていく（上へ戻して読んでいるときは動かさない）
        let max = self.tui_scroll.max_offset().y;
        let at_bottom = -self.tui_scroll.offset().y >= max - px(4.);
        view.screen = screen;
        view.screen_at = at;
        view.cursor = cursor;
        view.styled = styled;
        if at_bottom && !self.tui_select.is_dragging() {
            self.tui_scroll.scroll_to_bottom();
        }
        cx.notify();
    }
}

/// 1 行の文字を、画面と同じ字体で組む。
fn shape(
    window: &mut Window,
    text: &str,
    font: &Font,
    font_size: Pixels,
    color: gpui::Hsla,
    underline: Option<UnderlineStyle>,
) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline,
        strikethrough: None,
    };
    window.text_system().shape_line(
        SharedString::from(text.to_string()),
        font_size,
        &[run],
        None,
    )
}

/// カーソルと変換中の文字を描く（`bounds` は行を並べた欄。行の上に重ねる）。
fn paint_cursor(
    bounds: Bounds<Pixels>,
    spot: &CursorSpot,
    marked: &str,
    focused: bool,
    keys: &Entity<TermKeys>,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let style = window.text_style();
    let font = style.font();
    let font_size = style.font_size.to_pixels(window.rem_size());
    let fg: gpui::Hsla = theme::text().into();
    let bg: gpui::Hsla = theme::input_bg().into();
    let left = shape(window, &spot.before, &font, font_size, fg, None).width;
    let y = bounds.top() + LINE_H * spot.row as f32;
    let mut origin = gpui::point(bounds.left() + left, y);
    if !marked.is_empty() {
        // 変換中の文字: カーソルの位置に、下にある文字を隠して下線付きで重ねる。行の右の端を越えるなら左へずらす
        // （欄の幅より長ければ、打っている末尾が見えるよう右の端に合わせる。頭は欄の左で切れる）
        let underline = UnderlineStyle {
            thickness: px(1.),
            color: Some(fg),
            wavy: false,
        };
        let line = shape(window, marked, &font, font_size, fg, Some(underline));
        let w = line.width;
        if origin.x + w > bounds.right() {
            origin.x = bounds.right() - w;
        }
        window.paint_quad(gpui::fill(Bounds::new(origin, gpui::size(w, LINE_H)), bg));
        let _ = line.paint(origin, LINE_H, TextAlign::Left, None, window, cx);
        // 変換中の文字の後ろに、細い縦線のカーソル
        window.paint_quad(gpui::fill(
            Bounds::new(gpui::point(origin.x + w, y), gpui::size(px(1.5), LINE_H)),
            fg,
        ));
    } else if spot.visible {
        let under = shape(window, &spot.under, &font, font_size, bg, None);
        let w = if under.width > px(0.) {
            under.width
        } else {
            shape(window, " ", &font, font_size, bg, None).width
        };
        let cell = Bounds::new(origin, gpui::size(w, LINE_H));
        if focused {
            // フォーカス中: 塗りつぶしのブロック。下の文字は地の色で描き直す
            window.paint_quad(gpui::fill(cell, fg));
            let _ = under.paint(origin, LINE_H, TextAlign::Left, None, window, cx);
        } else {
            // フォーカスが外れているとき: 枠だけ
            window.paint_quad(gpui::outline(cell, fg, BorderStyle::Solid));
        }
    }
    let ime = ImeSpot {
        origin,
        font,
        font_size,
    };
    keys.update(cx, |k, _| k.ime = Some(ime));
}

impl BoardApp {
    /// 画面確認用の操作のうち、ウィンドウが要るもの（TUI の画面のフォーカス・キー）。扱ったら true。
    /// - `tui-focus` / `tui-blur`: 画面を押した・外を押したことにする
    /// - `tui-key ctrl-c enter …`: キーを押したことにする（gpui の表記。本物のキーと同じ道筋で配る）
    /// - `tui-commit 文字`: 日本語入力で確定したことにする / `tui-mark 文字`: 変換中にする
    /// - `answer-tui main`: 答える欄の「TUI で答える」を押したことにする
    /// - `tui-ime-rect`: 変換の候補の窓を出す場所（IME へ返す矩形）を標準エラーに出す
    /// - `clear-recall`: 「直近の会話の記憶を消す」の確認の窓を開く
    pub fn dev_window_command(
        &mut self,
        line: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (cmd, arg) = line.split_once(' ').unwrap_or((line, ""));
        let focus = self.term.read(cx).focus.clone();
        match cmd {
            // 「直近の会話の記憶を消す」の確認の窓を開く（窓にキーの向き先を移す。`tui-key enter` で本物のキーを試せる）
            "clear-recall" if arg.is_empty() => self.open_clear_recall(window, cx),
            "tui-focus" => window.focus(&focus, cx),
            // focus-main: Main session の入力欄を選ぶ（確定のキーの案内を確かめる）
            "focus-main" => {
                let h = self.main_input.read(cx).focus_handle(cx);
                window.focus(&h, cx);
                cx.notify();
            }
            // window-size 900 480: 窓の大きさを変える（狭い窓での見た目を確かめる）
            "window-size" => {
                let mut it = arg.split_whitespace().filter_map(|n| n.parse::<f32>().ok());
                if let (Some(w), Some(h)) = (it.next(), it.next()) {
                    window.resize(gpui::size(px(w), px(h)));
                }
            }
            "tui-blur" => window.blur(cx),
            // ブランチの画面の「使い方」を開く・たたむ
            "stack-help" => {
                self.stack_help_open = !self.stack_help_open;
                cx.notify();
            }
            // answer-other main 0 文字 / answer-other-mark main 0 にほんご / answer-other main 0（今の文字を出す）:
            // 答える欄の自由入力（answer.rs の dev_other）
            "answer-other" | "answer-other-mark" => {
                let mut it = arg.splitn(3, ' ');
                let (a, k, t) = (
                    it.next().unwrap_or(""),
                    it.next().and_then(|k| k.parse().ok()).unwrap_or(0),
                    it.next().unwrap_or(""),
                );
                self.dev_other(a, k, t, cmd == "answer-other-mark", window, cx);
            }
            "tui-key" => {
                for k in arg.split_whitespace() {
                    match Keystroke::parse(k) {
                        // 画面の更新の外で配る（配った先が BoardApp を更新することがある）
                        Ok(k) => window.defer(cx, move |window, cx| {
                            window.dispatch_keystroke(k, cx);
                        }),
                        Err(e) => eprintln!("ccc2: tui-key {k}: {e}"),
                    }
                }
            }
            "tui-commit" => {
                let t = arg.to_string();
                self.term
                    .update(cx, |k, cx| k.replace_text_in_range(None, &t, window, cx));
            }
            "tui-mark" => {
                let t = arg.to_string();
                self.term.update(cx, |k, cx| {
                    k.replace_and_mark_text_in_range(None, &t, None, window, cx)
                });
            }
            "answer-tui" => {
                // 答える欄の「TUI で答える」を押したことにする（引数はエージェントの名前）
                self.answer_in_tui(arg.trim(), window, cx);
            }
            "tui-ime-rect" => {
                // 変換の候補の窓を出す場所（IME へ返す矩形）を標準エラーに出す
                let rect = self.term.update(cx, |k, cx| {
                    let n = k.marked_utf16();
                    let b = Bounds::default();
                    k.bounds_for_range(0..n, b, window, cx)
                });
                eprintln!("ccc2: tui-ime-rect {rect:?}");
            }
            // mouse-click / mouse-drag / mouse-right（text_select.rs の dev_mouse）
            _ => return self.dev_mouse(cmd, arg, window, cx),
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(s: &str) -> Keystroke {
        Keystroke::parse(s).unwrap()
    }

    #[test]
    fn keys_become_names_the_terminal_encodes() {
        let cases = [
            ("enter", "enter"),
            ("backspace", "backspace"),
            ("tab", "tab"),
            ("shift-tab", "shift+tab"),
            ("escape", "esc"),
            ("up", "up"),
            ("down", "down"),
            ("left", "left"),
            ("right", "right"),
            ("home", "home"),
            ("end", "end"),
            ("pageup", "pageup"),
            ("pagedown", "pagedown"),
            ("delete", "delete"),
            ("shift-enter", "shift+enter"),
            ("ctrl-c", "ctrl+c"),
            ("ctrl-d", "ctrl+d"),
            ("ctrl-r", "ctrl+r"),
            ("ctrl-shift-a", "ctrl+shift+a"),
            ("alt-left", "alt+left"),
            ("ctrl-space", "ctrl+space"),
        ];
        for (gpui_key, name) in cases {
            assert_eq!(
                key_action(&ks(gpui_key)),
                KeyAction::Key(name.into()),
                "{gpui_key}"
            );
        }
    }

    #[test]
    fn letters_go_through_the_input_method_and_cmd_stays_with_ccc2() {
        // 文字は日本語入力の受け口から（確定した文字として）届く
        for k in ["a", "shift-a", "1", "space", "alt-e"] {
            assert_eq!(key_action(&ks(k)), KeyAction::Pass, "{k}");
        }
        assert_eq!(key_action(&ks("cmd-v")), KeyAction::Paste);
        for k in ["cmd-c", "cmd-a", "cmd-w", "cmd-q", "cmd-n", "cmd-,"] {
            assert_eq!(key_action(&ks(k)), KeyAction::Pass, "{k}");
        }
    }

    fn at(line: usize, col: usize, visible: bool) -> Option<ScreenCursor> {
        Some(ScreenCursor { line, col, visible })
    }

    #[test]
    fn the_cursor_is_placed_on_the_shown_rows() {
        // 末尾の空の行は除いて末尾 2 行を出す。カーソルは 4 行目（0 から 3）の 5 升目
        let p = place("a\nb\n> hello\n\n", 2, at(2, 4, true));
        assert_eq!(p.rows, ["b", "> hello"]);
        assert_eq!(
            p.cursor,
            Some(CursorSpot {
                row: 1,
                before: "> he".into(),
                under: "l".into(),
                visible: true
            })
        );
        // 文字の下の空いた行にいれば、そこまで空の行を足す。行より右なら空白で埋める
        let p = place("> hi\n", 10, at(2, 3, false));
        assert_eq!(p.rows, ["> hi", "", ""]);
        let c = p.cursor.unwrap();
        assert_eq!(
            (c.row, c.before.as_str(), c.under.as_str()),
            (2, "   ", " ")
        );
        assert!(!c.visible);
        // 出していない行（履歴の上の方）にいれば描かない。位置がわからなければ描かない
        assert_eq!(place("a\nb\nc", 1, at(0, 0, true)).cursor, None);
        assert_eq!(place("a", 10, None).cursor, None);
        assert_eq!(place("a\nb\nc", 2, None).start, 1);
    }

    #[test]
    fn wide_characters_take_two_cells() {
        assert_eq!(split_at_cell("> 日本語", 4), ("> 日".into(), "本".into()));
        assert_eq!(
            split_at_cell("> 日本語", 8),
            ("> 日本語".into(), " ".into())
        );
        assert_eq!(split_at_cell("ab", 4), ("ab  ".into(), " ".into()));
    }

    #[test]
    fn inverse_video_is_kept_from_the_styled_line() {
        // claude の自前のカーソル（反転の 1 文字）と、行末の反転の空白
        let r = sgr_line("> ab\x1b[0m\x1b[7mc\x1b[0md  ");
        assert_eq!(r.text, "> abcd");
        let inv: Vec<bool> = r.runs.iter().map(|(_, s)| s.inverse).collect();
        assert_eq!(inv, [false, true, false]);
        let r = sgr_line("> hi\x1b[7m \x1b[0m   ");
        assert_eq!(r.text, "> hi ");
        assert!(r.runs.last().unwrap().1.inverse);
        // 色・太字・リンクは文字に混ざらない
        let r = sgr_line("\x1b[38;2;1;2;3m\x1b[1mA\x1b[22m\x1b]8;;http://x\x1b\\B\x1b]8;;\x1b\\");
        assert_eq!(r.text, "AB");
        assert!(r.runs[0].1.bold && !r.runs[1].1.bold);
    }
}
