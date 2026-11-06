//! 画面の部品（アカウントの画面・設定・アカウントを選ぶ画面で共有する）。

use super::{tail_lines, theme};
use gpui::{
    AnyElement, App, FontWeight, MouseButton, Rgba, SharedString, Window, div, prelude::*, px,
};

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
