//! TUI の画面（Main session・Epic Agent の claude の端末）を、キーボードで直接操作する。
//!
//! - 画面を押すとフォーカスが入り（枠の色が変わる）、画面の外を押すと外れる
//! - フォーカス中のキーは、人間の打鍵として claude の端末へ送る（`typer.rs` → 実行基盤の `terminal.type`）
//!   - Enter・Backspace・Tab・Esc・矢印・Home/End・PageUp/PageDown・Ctrl+文字などは「キーの名前」で送り、
//!     端末のバイト列への変換は実行基盤（ghostty）が claude のキーボードのモードに合わせて行う
//!   - 文字は日本語入力（IME）を通す（`EntityInputHandler`）。確定した文字だけを送り、変換中の文字は画面の下に出す
//! - ⌘ の付くキーは ccc2 の側に残す: ⌘C は画面で選んだ文字のコピー、⌘A は全部を選ぶ、⌘V は端末への貼り付け
//!   （claude が求めていればブラケットペーストになる）。ほかの ⌘ の操作（ウィンドウなど）は今まで通り
//! - マウスのホイールで画面（と履歴）をスクロールできる

use super::*;
use crate::ui::markdown::Rich;
use crate::ui::selectable::{CopySelection, SelectAllText};
use ccc2_rt::Typed;
use gpui::{
    Bounds, ClipboardItem, CursorStyle, ElementInputHandler, EntityInputHandler, FocusHandle,
    KeyDownEvent, Keystroke, MouseMoveEvent, MouseUpEvent, UTF16Selection,
};
use std::ops::Range;

/// 画面に出す行数（画面と履歴の末尾）。
const TUI_LINES: usize = 300;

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
    /// 前回描いた画面の位置（変換の候補の窓を出す場所）
    bounds: Option<Bounds<Pixels>>,
    shared: SharedRef,
}

impl TermKeys {
    pub fn new(shared: SharedRef, cx: &mut Context<Self>) -> Self {
        TermKeys {
            focus: cx.focus_handle(),
            agent: String::new(),
            marked: String::new(),
            bounds: None,
            shared,
        }
    }

    fn send(&self, input: Vec<Typed>) {
        if self.agent.is_empty() || input.is_empty() {
            return;
        }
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
        self.marked = new_text.to_string();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // 変換の候補の窓は、画面の左下（変換中の文字を出す行）のあたりに出す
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
        let body = crate::ui::tail_lines(screen, TUI_LINES);
        let rows: Vec<AnyElement> = body
            .lines()
            .enumerate()
            .map(|(i, l)| {
                div()
                    .h(px(16.))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(sel.text((0, i as u32), &Rich::plain(l), "\n", ""))
                    .into_any_element()
            })
            .collect();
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
                    .child(div().flex().flex_col().children(rows)),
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
                    .when(!marked.is_empty(), |d| {
                        d.child(div().text_color(theme::muted()).child("変換中:"))
                            .child(
                                div()
                                    .text_color(theme::text())
                                    .underline()
                                    .child(marked.clone()),
                            )
                    })
                    .when(marked.is_empty(), |d| {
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
            return;
        }
        let Some(agent) = self.side_agent() else {
            return;
        };
        let every = if self.tui_focused {
            Duration::from_millis(200)
        } else {
            Duration::from_millis(1000)
        };
        self.request_read(&agent, every);
        let (screen, at) = {
            let s = self.shared.lock().unwrap();
            match s.agents.get(&agent) {
                Some(a) => (a.screen.clone(), a.screen_at),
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
        if at_bottom && !self.tui_select.is_dragging() {
            self.tui_scroll.scroll_to_bottom();
        }
        cx.notify();
    }
}

impl BoardApp {
    /// 画面確認用の操作のうち、ウィンドウが要るもの（TUI の画面のフォーカス・キー）。扱ったら true。
    /// - `tui-focus` / `tui-blur`: 画面を押した・外を押したことにする
    /// - `tui-key ctrl-c enter …`: キーを押したことにする（gpui の表記。本物のキーと同じ道筋で配る）
    /// - `tui-commit 文字`: 日本語入力で確定したことにする / `tui-mark 文字`: 変換中にする
    pub fn dev_window_command(
        &mut self,
        line: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (cmd, arg) = line.split_once(' ').unwrap_or((line, ""));
        let focus = self.term.read(cx).focus.clone();
        match cmd {
            "tui-focus" => window.focus(&focus, cx),
            "tui-blur" => window.blur(cx),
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
            _ => return false,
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
}
