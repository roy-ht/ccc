//! 画面の部品（アカウントの画面・設定・アカウントを選ぶ画面で共有する）。

use super::{tail_lines, theme};
use gpui::{
    AnyElement, App, Div, FontWeight, MouseButton, Pixels, Rgba, SharedString, Window, div,
    prelude::*, px,
};
use std::time::{Duration, Instant};

/// 一時の知らせ（右下に出し、決まった時間が過ぎたら消す）。
#[derive(Default)]
pub(crate) struct Flash(Option<(Instant, String)>);

impl Flash {
    pub(crate) fn set(&mut self, s: impl Into<String>) {
        self.0 = Some((Instant::now(), s.into()));
    }

    /// 今出す文。`ttl` が過ぎていれば消して `None`。
    pub(crate) fn current(&mut self, ttl: Duration) -> Option<String> {
        if self.0.as_ref().is_some_and(|(at, _)| at.elapsed() > ttl) {
            self.0 = None;
        }
        self.0.as_ref().map(|(_, s)| s.clone())
    }
}

/// 一時の知らせの枠（親は `relative()` にする）。`bottom` は下の端からの距離。
pub(crate) fn toast(text: String, bottom: Pixels) -> Div {
    div()
        .absolute()
        .bottom(bottom)
        .right(px(16.))
        // パスを含む長い知らせでも窓の幅を超えないよう、幅を限って折り返す
        .max_w(px(560.))
        .px_3()
        .py_2()
        .rounded_md()
        .bg(theme::card_selected())
        .border_1()
        .border_color(theme::accent())
        .child(text)
}

pub(crate) fn chip(label: &str, color: Rgba) -> impl IntoElement {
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
        .child(label.to_string())
}

pub(crate) fn section_title(s: &str) -> impl IntoElement {
    div()
        .mt_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::dim())
        .child(s.to_string())
}

pub(crate) fn button(
    id: &str,
    label: &str,
    color: Rgba,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let mut bg = color;
    bg.a = 0.14;
    div()
        .id(SharedString::from(id.to_string()))
        .flex_shrink_0()
        .px_2()
        .py(px(3.))
        .rounded_md()
        .text_xs()
        .border_1()
        .border_color(color)
        .text_color(color)
        .cursor_pointer()
        .hover(move |d| d.bg(bg))
        .child(label.to_string())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
}

/// ON/OFF のトグルスイッチ（ラベルの右にスイッチ）。行全体を押すと切り替わる。
/// ON は塗りつぶし（ok の色）でつまみが右、OFF は灰色でつまみが左。
pub(crate) fn toggle(
    id: &str,
    label: &str,
    on: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(SharedString::from(id.to_string()))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .when(!label.is_empty(), |d| {
            d.child(div().text_xs().child(label.to_string()))
        })
        .child(switch(on))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
}

/// トグルスイッチの見た目だけ（押したときの動きは親に付ける）。
pub(crate) fn switch(on: bool) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .when(on, |d| d.justify_end())
        .w(px(28.))
        .h(px(16.))
        .px(px(2.))
        .rounded_full()
        .bg(if on { theme::ok() } else { theme::border() })
        .child(
            div()
                .w(px(12.))
                .h(px(12.))
                .rounded_full()
                .bg(theme::bg())
                .shadow_sm(),
        )
}

/// 説明の文を、最初の 1 文と残りに分ける（括弧の中の「。」では切らない）。残りが無ければ `None`。
pub(crate) fn split_help(text: &str) -> (&str, Option<&str>) {
    let mut depth = 0i32;
    for (i, c) in text.char_indices() {
        match c {
            '（' | '(' => depth += 1,
            '）' | ')' => depth -= 1,
            '。' if depth <= 0 => {
                let end = i + c.len_utf8();
                let rest = text[end..].trim();
                return if rest.is_empty() {
                    (text, None)
                } else {
                    (&text[..end], Some(rest))
                };
            }
            _ => {}
        }
    }
    (text, None)
}

/// 長い説明の文。最初の 1 文だけを出し、続きは右の「?」に置いて、マウスを載せると全文を吹き出しで出す。
/// 1 文だけの説明はそのまま出す。
pub(crate) fn help_text(text: &str) -> AnyElement {
    let (head, rest) = split_help(text);
    let base = div().text_xs().text_color(theme::dim());
    match rest {
        None => base.child(text.to_string()).into_any_element(),
        Some(_) => {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            text.hash(&mut h);
            base.flex()
                .items_start()
                .gap_1()
                .child(div().min_w_0().child(head.to_string()))
                .child(help_mark(&format!("help-{:x}", h.finish()), text))
                .into_any_element()
        }
    }
}

/// 「?」の印。マウスを載せると `text` を吹き出しで出す。
pub(crate) fn help_mark(id: &str, text: &str) -> impl IntoElement {
    div()
        .id(SharedString::from(id.to_string()))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .w(px(15.))
        .h(px(15.))
        .rounded_full()
        .border_1()
        .border_color(theme::border())
        .text_size(px(10.))
        .text_color(theme::dim())
        .cursor_default()
        .hover(|d| d.text_color(theme::text()).border_color(theme::dim()))
        .child("?")
        .tooltip(text_tip(text.to_string()))
}

pub(crate) fn screen_box(text: &str, lines: usize) -> impl IntoElement {
    let body = tail_lines(text, lines);
    let rows: Vec<AnyElement> = body
        .lines()
        .map(|l| {
            div()
                .h(px(16.))
                .flex_shrink_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .child(l.to_string())
                .into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .justify_end()
        .size_full()
        .min_h(px(60.))
        .p_2()
        .rounded_md()
        .bg(theme::input_bg())
        .border_1()
        .border_color(theme::border())
        .font_family(theme::mono())
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(theme::dim())
        .overflow_hidden()
        .children(rows)
}

/// 省いた表示で出す行数（長い知らせの文）。
pub(crate) const NOTICE_LINES: usize = 3;
/// 知らせの文の 1 行の高さ（省いた表示の高さ = これ × NOTICE_LINES）。
const NOTICE_LINE_H: f32 = 18.;
/// 全文を広げたときの高さの上限（これを超える分は枠の中でスクロールする）。
const NOTICE_OPEN_MAX_H: f32 = 240.;
/// これより長い文（文字数）か改行を含む文には「全文を見る」を出す。
const NOTICE_LONG_CHARS: usize = 60;

/// 省いた表示の文: 改行と続く空白を 1 つの空白にまとめる（行数の上限を見た目の行数にそろえるため）。
pub(crate) fn notice_preview(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 「全文を見る」で広げる必要がありそうな長さか。
pub(crate) fn notice_is_long(text: &str) -> bool {
    text.trim().contains('\n') || text.chars().count() > NOTICE_LONG_CHARS
}

/// 長くなりうる知らせの文（確認待ち・エラーなど）。
///
/// 置いた欄の幅で折り返し、ふだんは `NOTICE_LINES` 行で省く。
/// 長い文には「全文を見る / たたむ」を付け、広げると全文を高さの上限つきでスクロールして見せる。
/// 親が縦に並べる flex でも縮まないので、下の欄と重ならない（下の欄が枠の高さの分だけずれる）。
pub(crate) fn notice_text(
    id: &str,
    text: &str,
    open: bool,
    on_toggle: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let long = notice_is_long(text);
    let body = if open && long {
        div()
            .id(SharedString::from(format!("{id}-scroll")))
            .w_full()
            .max_h(px(NOTICE_OPEN_MAX_H))
            .overflow_y_scroll()
            .line_height(px(NOTICE_LINE_H))
            .whitespace_normal()
            .child(text.to_string())
            .into_any_element()
    } else {
        // 行数の上限は高さで切る: gpui の line_clamp は最後の行に残りを折り返さずに詰めるので、
        // 欄の右端で文字が切れる。全文を折り返したうえで NOTICE_LINES 行分の高さだけ見せる。
        // 続きがあることは下の「全文を見る」で示す
        div()
            .w_full()
            .min_w_0()
            .max_h(px(NOTICE_LINE_H * NOTICE_LINES as f32))
            .overflow_hidden()
            .line_height(px(NOTICE_LINE_H))
            .whitespace_normal()
            .child(notice_preview(text))
            .into_any_element()
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .child(body)
        .when(long, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("{id}-toggle")))
                    .text_xs()
                    .text_color(theme::accent())
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .child(if open {
                        "折りたたむ"
                    } else {
                        "全文を見る"
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(on_toggle),
            )
        })
        .into_any_element()
}

/// 吹き出し（ツールチップ）の文の幅の上限。これより長い文は折り返す。
const TIP_MAX_WIDTH: f32 = 420.;
/// 吹き出しの内側の余白（左右それぞれ）と枠の太さを足した幅。
const TIP_CHROME: f32 = 2. * 8. + 2. * 1.;
/// 窓の左右に残す余白（吹き出しが窓の端に張り付かないように）。
const TIP_WINDOW_MARGIN: f32 = 8.;

/// 吹き出しの文の幅。文の長さ（1 行に並べたときの幅）が上限より短ければそのまま、
/// 長ければ上限で折り返す。窓が狭いときは窓の幅から枠と余白を引いた幅に縮め、端で切れないようにする。
pub(crate) fn tip_text_width(text_width: f32, viewport_width: f32) -> f32 {
    let room = (viewport_width - TIP_CHROME - 2. * TIP_WINDOW_MARGIN).max(40.);
    // 文字の幅の丸めで最後の 1 文字だけが次の行へ落ちないよう、少し足す
    (text_width + 1.).min(TIP_MAX_WIDTH).min(room)
}

/// 文を出すだけの吹き出し。`.tooltip(text_tip(..))` で付けると、gpui の決まりで
/// マウスを置いてから 0.5 秒後に出て、外すと消え、窓の端では内側へ寄せて出る。
pub(crate) struct TextTip(SharedString);

impl Render for TextTip {
    fn render(&mut self, window: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let font_size = gpui::rems(0.875).to_pixels(window.rem_size());
        let style = window.text_style();
        let run = gpui::TextRun {
            len: self.0.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // 改行を含む文は行ごとに測り、いちばん長い行の幅にする
        let measured = self
            .0
            .lines()
            .map(|l| {
                let run = gpui::TextRun {
                    len: l.len(),
                    ..run.clone()
                };
                f32::from(
                    window
                        .text_system()
                        .shape_line(SharedString::from(l.to_string()), font_size, &[run], None)
                        .width,
                )
            })
            .fold(0., f32::max);
        let width = tip_text_width(measured, f32::from(window.viewport_size().width));
        div()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .shadow_lg()
            .text_sm()
            .text_color(theme::text())
            .child(div().w(px(width)).whitespace_normal().child(self.0.clone()))
    }
}

/// `.tooltip(..)` に渡す、`text` を出す吹き出しを作る関数。
pub(crate) fn text_tip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text: SharedString = text.into();
    move |_, cx| cx.new(|_| TextTip(text.clone())).into()
}

/// メニュー（右クリック・☰）の枠。置く場所（`absolute()`・`left`・`top` など）は呼ぶ側で決める。
pub(crate) fn menu_panel(width: Pixels) -> Div {
    div()
        .w(width)
        .p_1()
        .rounded_lg()
        .border_1()
        .border_color(theme::border())
        .bg(theme::panel())
        .shadow_lg()
        .occlude()
        .flex()
        .flex_col()
}

/// メニューの先頭の、何についてのメニューかを示す小さな文字。
pub(crate) fn menu_title(text: impl Into<SharedString>) -> Div {
    div()
        .px_3()
        .py_1()
        .text_xs()
        .text_color(theme::dim())
        .child(text.into())
}

/// メニューの 1 行。`enabled` が偽なら薄くして、押せる見た目にしない。
pub(crate) fn menu_item(
    id: &str,
    label: impl Into<SharedString>,
    enabled: bool,
) -> gpui::Stateful<Div> {
    div()
        .id(SharedString::from(id.to_string()))
        .px_3()
        .py_1()
        .rounded_md()
        .when(enabled, |d| {
            d.cursor_pointer().hover(|d| d.bg(theme::card_hover()))
        })
        .when(!enabled, |d| d.text_color(theme::muted()))
        .child(label.into())
}

#[cfg(test)]
mod notice_tests {
    use super::*;

    #[test]
    fn preview_joins_lines() {
        assert_eq!(notice_preview("a\n\n- 1. b\n  c "), "a - 1. b c");
    }

    #[test]
    fn long_text_gets_toggle() {
        assert!(!notice_is_long("確認待ち: approve Bash: cargo test"));
        assert!(notice_is_long("一行目\n二行目"));
        assert!(!notice_is_long("末尾だけ改行\n"));
        assert!(notice_is_long(&"あ".repeat(61)));
    }
}

#[cfg(test)]
mod tip_tests {
    use super::*;

    #[test]
    fn tip_width_fits_text_wraps_long_and_stays_in_window() {
        // 短い文はそのままの幅（1 行）
        assert_eq!(tip_text_width(100., 1400.), 101.);
        // 長い文は上限で折り返す
        assert_eq!(tip_text_width(2000., 1400.), TIP_MAX_WIDTH);
        // 窓が狭いときは、枠と左右の余白を引いた幅に縮め、窓の端で切れない
        let w = tip_text_width(2000., 300.);
        assert_eq!(w, 300. - TIP_CHROME - 2. * TIP_WINDOW_MARGIN);
        assert!(w + TIP_CHROME <= 300.);
    }
}

#[cfg(test)]
mod help_tests {
    use super::*;

    #[test]
    fn help_splits_at_first_sentence_outside_brackets() {
        assert_eq!(split_help("一文だけ。"), ("一文だけ。", None));
        assert_eq!(split_help("句点なし"), ("句点なし", None));
        assert_eq!(
            split_help("前（括弧の中。続き）です。後の文。"),
            ("前（括弧の中。続き）です。", Some("後の文。"))
        );
    }
}
