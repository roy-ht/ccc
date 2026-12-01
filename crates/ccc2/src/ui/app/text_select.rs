//! 右の詳細の欄（Epic・Task・Change・Bundle）と、左のパネルの「最近の動き」「ccc2 の記録」
//! 「アカウント連携」と、真ん中の欄（ボードの Epic の行・ブランチの画面）の文字を、
//! マウスで選んでコピーできるようにする。
//!
//! gpui の文字（`div().child("…")`）や `InteractiveText` には選ぶ仕組みが無いので、
//! 会話の欄と同じ `selectable::Selection` を使う。
//! - 文字は、描く順の通し番号を鍵にして欄ごとの `Selection` に登録する（`Selection::auto`）
//! - 番号のリンク（#45 など）は文字の飾りとして持ち、押したとき（なぞらずに離したとき）に開く。
//!   コピーした文字は見えているとおり（`#45` のまま）
//! - ボタンは押しても選択を始めない（`components::button` が押したことを親へ伝えない）。
//!   入力欄を押したときは、入力欄のフォーカスを奪わない
//! - ⌘C・⌘A のほか、右クリックのメニュー（コピー・すべて選択）でも写せる

use super::*;
use crate::ui::markdown::Rich;
use crate::ui::refs;
use crate::ui::selectable::{CopySelection, SelText, SelectAllText, Selection};
use gpui::{ClipboardItem, CursorStyle, Div, MouseMoveEvent, MouseUpEvent, Stateful};

/// 前のまとまりとの間に入れる文字: 別の行・同じ行の続き。
pub(super) const LINE: &str = "\n";
pub(super) const CELL: &str = "\t";

/// 文字を選べる欄。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TextArea {
    /// 右の詳細の欄
    Detail,
    /// 左のパネルの「最近の動き」「ccc2 の記録」「アカウント連携」
    Side,
    /// 真ん中の欄（ボード・サマリー・履歴・ブランチの画面）
    Main,
    /// 会話の欄（Main session・Epic Agent）。右クリックのメニューは、エージェントの応答の文を選んで
    /// その上を右クリックしたときだけ出し、「返答する」を加える（chat.rs の `chat_reply_menu`）
    Chat,
}

/// 番号のリンク付きの文（エージェントが書いた文。docs/ccc2-ref-links.md）。
fn linked(s: &str, known: &dyn Fn(refs::Ref) -> bool) -> Rich {
    let mut rich = Rich::plain(s);
    refs::linkify(&mut rich, known);
    rich
}

impl BoardApp {
    pub(super) fn selection_of(&self, area: TextArea) -> &Selection {
        match area {
            TextArea::Detail => &self.detail_select,
            TextArea::Side => &self.side_select,
            TextArea::Main => &self.main_select,
            TextArea::Chat => &self.chat_select,
        }
    }

    /// 見えている所だけを描く欄（会話の欄）では、見えていない所の文字も選べる文字の一覧に足す
    /// （すべて選ぶ・コピーの前に呼ぶ）。
    pub(super) fn declare_hidden(&self, area: TextArea, cx: &mut Context<Self>) {
        if area == TextArea::Chat {
            self.chat_declare_all(cx);
        }
    }

    fn focus_of(&self, area: TextArea) -> &gpui::FocusHandle {
        match area {
            TextArea::Detail => &self.detail_focus,
            TextArea::Side => &self.side_focus,
            TextArea::Main => &self.main_focus,
            TextArea::Chat => &self.chat_focus,
        }
    }

    /// 詳細の欄の、選べる文字（前のまとまりとは別の行）。
    pub(super) fn sel_text(&self, s: impl AsRef<str>) -> SelText {
        self.detail_select.auto(&Rich::plain(s.as_ref()), LINE)
    }

    /// 詳細の欄の、選べる文字（前のまとまりと同じ行。コピーではタブでつなぐ）。
    pub(super) fn sel_cell(&self, s: impl AsRef<str>) -> SelText {
        self.detail_select.auto(&Rich::plain(s.as_ref()), CELL)
    }

    /// 詳細の欄の、番号のリンク付きの選べる文字。
    pub(super) fn sel_ref(&self, s: &str, sep: &'static str) -> SelText {
        self.detail_select.auto(&linked(s, &self.ref_known()), sep)
    }

    /// 左のパネルの、選べる文字。`link` なら番号のリンクを付ける。
    pub(super) fn side_text(&self, s: impl AsRef<str>, sep: &'static str, link: bool) -> SelText {
        let rich = if link {
            linked(s.as_ref(), &self.ref_known())
        } else {
            Rich::plain(s.as_ref())
        };
        self.side_select.auto(&rich, sep)
    }

    /// 真ん中の欄（ボード・サマリー・履歴・ブランチの画面）の、選べる文字。
    pub(super) fn main_text(&self, s: impl AsRef<str>, sep: &'static str) -> SelText {
        self.main_select.auto(&Rich::plain(s.as_ref()), sep)
    }

    /// 真ん中の欄の、選べる文字の札（`components::chip` と同じ見た目。前のまとまりと同じ行）。
    pub(super) fn main_chip(&self, label: impl AsRef<str>, color: Rgba) -> Div {
        let mut bg = color;
        bg.a = 0.16;
        div()
            .flex_shrink_0()
            .px(px(6.))
            .py(px(1.))
            .rounded_md()
            .text_xs()
            .bg(bg)
            .text_color(color)
            .child(self.main_text(label, CELL))
    }

    /// 詳細の欄の見出し（`components::section_title` と同じ見た目で、選べる）。
    pub(super) fn sel_title(&self, s: &str) -> Div {
        div()
            .mt_1()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::dim())
            .child(self.sel_text(s))
    }

    /// 詳細の項目の 1 行（左に項目名、右に値）。どちらも選べる。
    pub(super) fn meta_row(&self, label: &str, value: String) -> Div {
        div()
            .flex()
            .gap_2()
            .text_xs()
            .child(
                div()
                    .w(px(70.))
                    .flex_shrink_0()
                    .text_color(theme::dim())
                    .child(self.sel_text(label)),
            )
            .child(div().flex_1().min_w_0().child(self.sel_cell(value)))
    }

    /// その欄で、なぞって文字を選んだか・押した位置が番号のリンクか
    /// （行を押すと開く所で、そのときは行を開かない）。
    pub(super) fn press_taken(&self, area: TextArea, at: Point<Pixels>) -> bool {
        let s = self.selection_of(area);
        s.dragged() || s.link_at(at).is_some()
    }

    /// スクロールする枠に、文字を選ぶ・コピーする・リンクを開く操作を付ける。
    pub(super) fn selectable_frame(
        &self,
        area: TextArea,
        d: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        d.track_focus(self.focus_of(area))
            .key_context("Selectable")
            .cursor(CursorStyle::IBeam)
            .on_action(
                cx.listener(move |this, _: &CopySelection, _, cx| this.copy_selection(area, cx)),
            )
            .on_action(cx.listener(move |this, _: &SelectAllText, _, cx| {
                this.declare_hidden(area, cx);
                this.selection_of(area).select_all();
                cx.notify();
            }))
            // 押す前のフォーカスを覚えておく（入力欄が押されてフォーカスを取ったかを、後で見分ける）
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                this.focus_before_press = window.focused(cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.text_menu = None;
                    if window.focused(cx) != this.focus_before_press {
                        // 入力欄などが押されてフォーカスを取った: 選択は始めず、フォーカスもそのまま
                        this.selection_of(area).clear();
                        cx.notify();
                        return;
                    }
                    window.focus(this.focus_of(area), cx);
                    this.selection_of(area)
                        .mouse_down(e.position, e.modifiers.shift);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    // Task の行などが自分のメニューを開いたときは、そちらを出す
                    if this.menu.is_some() {
                        return;
                    }
                    window.focus(this.focus_of(area), cx);
                    this.text_menu = Some((area, e.position));
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                if this.selection_of(area).mouse_move(e.position) {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseUpEvent, _, cx| {
                    if let Some(url) = this.selection_of(area).mouse_up(e.position) {
                        this.follow_link(&url, cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseUpEvent, _, _| {
                    this.selection_of(area).mouse_up(e.position);
                }),
            )
    }

    /// 欄で選んでいる文字をクリップボードへ写す。
    pub(super) fn copy_selection(&mut self, area: TextArea, cx: &mut Context<Self>) {
        self.text_menu = None;
        self.declare_hidden(area, cx);
        if let Some(t) = self.selection_of(area).selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(t));
            self.flash("コピーしました");
        }
        cx.notify();
    }

    /// 文字の右クリックのメニュー（コピー・すべて選択。会話の欄では先頭に「返答する」）。
    pub(super) fn text_menu_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (area, at) = self.text_menu?;
        let has = self.selection_of(area).has_selection();
        Some(
            menu_panel(px(180.))
                .absolute()
                .left(at.x)
                .top(at.y)
                .when(area == TextArea::Chat, |d| {
                    d.child(
                        menu_item("text-menu-reply", "返答する", has).when(has, |d| {
                            d.on_click(
                                cx.listener(|this, _, window, cx| this.reply_to_chat(window, cx)),
                            )
                        }),
                    )
                })
                .child(
                    menu_item("text-menu-copy", "コピー（⌘C）", has).when(has, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| this.copy_selection(area, cx)))
                    }),
                )
                .child(
                    menu_item("text-menu-all", "すべて選択（⌘A）", true).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.text_menu = None;
                            this.declare_hidden(area, cx);
                            this.selection_of(area).select_all();
                            cx.notify();
                        },
                    )),
                )
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.text_menu = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

impl BoardApp {
    /// 画面確認用: 本物のマウスの操作と同じ道筋（gpui の当たり判定）で、押す・なぞる。扱ったら true。
    /// - `mouse-click x y`: 左で押して離す（ボタン・リンク・行を押す）
    /// - `mouse-drag x1 y1 x2 y2`: 左で押したまま動かして離す（文字をなぞって選ぶ）
    /// - `mouse-right x y`: 右で押す（右クリックのメニュー）
    /// - `mouse-wheel x y dy`: その位置でホイールを回す（dy > 0 で上へ。ピクセル）
    ///
    /// 座標はウィンドウの左上からの論理ピクセル（`CCC2_SNAPSHOT` の画像は倍率の分だけ大きい）。
    pub(super) fn dev_mouse(
        &mut self,
        cmd: &str,
        arg: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use gpui::{Modifiers, PlatformInput};
        let v: Vec<f32> = arg
            .split_whitespace()
            .filter_map(|x| x.parse().ok())
            .collect();
        let at = |i: usize| gpui::point(px(v[i]), px(v[i + 1]));
        let down = |p, button| {
            PlatformInput::MouseDown(MouseDownEvent {
                button,
                position: p,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            })
        };
        let up = |p, button| {
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position: p,
                modifiers: Modifiers::default(),
                click_count: 1,
            })
        };
        let mv = |p, pressed_button| {
            PlatformInput::MouseMove(MouseMoveEvent {
                position: p,
                pressed_button,
                modifiers: Modifiers::default(),
            })
        };
        let events = match (cmd, v.len()) {
            ("mouse-click", 2) => vec![
                mv(at(0), None),
                down(at(0), MouseButton::Left),
                up(at(0), MouseButton::Left),
            ],
            ("mouse-drag", 4) => vec![
                mv(at(0), None),
                down(at(0), MouseButton::Left),
                mv(at(2), Some(MouseButton::Left)),
                up(at(2), MouseButton::Left),
            ],
            ("mouse-right", 2) => vec![
                mv(at(0), None),
                down(at(0), MouseButton::Right),
                up(at(0), MouseButton::Right),
            ],
            ("mouse-wheel", 3) => vec![
                mv(at(0), None),
                PlatformInput::ScrollWheel(gpui::ScrollWheelEvent {
                    position: at(0),
                    delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(v[2]))),
                    modifiers: Modifiers::default(),
                    touch_phase: gpui::TouchPhase::Moved,
                }),
            ],
            ("mouse-click" | "mouse-drag" | "mouse-right" | "mouse-wheel", _) => {
                eprintln!("ccc2: {cmd}: 座標が足りません: {arg}");
                return true;
            }
            _ => return false,
        };
        // 画面の更新の外で配る（配った先が BoardApp を更新する）
        window.defer(cx, move |window, cx| {
            for e in events {
                window.dispatch_event(e, cx);
            }
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::selectable::Selection;

    #[test]
    fn linked_text_copies_as_shown() {
        // 詳細の欄の文: #45 はリンクになるが、写す文字は元のまま
        let known = |r: refs::Ref| r == refs::Ref::Epic(45);
        let rich = linked("Epic #45 と #99 を見て", &known);
        assert_eq!(rich.text, "Epic #45 と #99 を見て");
        assert_eq!(rich.links.len(), 1);
        let (r, url) = &rich.links[0];
        assert_eq!(&rich.text[r.clone()], "#45");
        assert_eq!(refs::Ref::parse_url(url), Some(refs::Ref::Epic(45)));
        let s = Selection::default();
        s.begin();
        let _ = s.auto(&Rich::plain("目的"), LINE);
        let _ = s.auto(&rich, LINE);
        s.select_all();
        assert_eq!(
            s.selected_text().as_deref(),
            Some("目的\nEpic #45 と #99 を見て")
        );
    }
}
