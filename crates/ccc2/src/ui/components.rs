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
) -> impl IntoElement {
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
                    .child(if open { "たたむ" } else { "全文を見る" })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(on_toggle),
            )
        })
        .into_any_element()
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
