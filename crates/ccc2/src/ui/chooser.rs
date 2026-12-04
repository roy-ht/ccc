//! アカウントを選ぶ画面。アプリを起動したときと「新しいウィンドウを開く」で出す。
//!
//! - アカウントを選ぶと、そのアカウントのウィンドウを開いてこの画面を閉じる（開いていれば前に出す）
//! - 設定画面へのリンク
//! - 設定ファイルが無い・読めないときは、移行の手順（`ccc2 --help-migration`）を案内する

use super::components::{button, chip, section_title};
use super::theme;
use super::workspace;
use crate::config::{Account, Config};
use gpui::{ClipboardItem, Context, FontWeight, SharedString, Window, div, prelude::*, px, rgb};
use std::time::Duration;

pub struct Chooser {
    accounts: Vec<Account>,
    default: Option<String>,
    error: Option<String>,
    note: Option<String>,
    copied: bool,
}

impl Chooser {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // 設定ファイルや開いているアカウントの変化に追いつく
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(1000))
                    .await;
                if this.update(cx, |v, cx| v.reload(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut c = Chooser {
            accounts: vec![],
            default: None,
            error: None,
            note: None,
            copied: false,
        };
        c.load();
        c
    }

    fn load(&mut self) {
        match Config::load() {
            Ok(c) => {
                self.accounts = c.accounts;
                self.default = c.default_account;
                self.error = None;
            }
            Err(e) => {
                self.accounts.clear();
                self.error = Some(e);
            }
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.load();
        cx.notify();
    }

    pub fn open(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match workspace::open_account(id, cx) {
            Ok(()) => window.remove_window(),
            Err(e) => {
                self.note = Some(e);
                cx.notify();
            }
        }
    }

    fn accounts_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap_2();
        for a in &self.accounts {
            let id = a.id.clone();
            let open = workspace::is_open(cx, &a.id);
            let elsewhere = !open && crate::config::account_in_use(&a.id);
            list = list.child(
                div()
                    .id(SharedString::from(format!("choose-{}", a.id)))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::card())
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_hover()).border_color(rgb(a.color)))
                    .child(div().w(px(6.)).h(px(28.)).rounded_sm().bg(rgb(a.color)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(a.label().to_string()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::dim())
                                    .child(format!("ID: {}", a.id)),
                            ),
                    )
                    .child(div().flex_1())
                    .when(self.default.as_deref() == Some(a.id.as_str()), |d| {
                        d.child(chip("既定", theme::dim()))
                    })
                    .when(open, |d| d.child(chip("開いています", theme::ok())))
                    .when(elsewhere, |d| {
                        d.child(chip("別の ccc2 で開いています", theme::warn()))
                    })
                    .child(chip(
                        &format!("権限レベル {}", a.level.label()),
                        rgb(a.color),
                    ))
                    .on_click(cx.listener(move |this, _, window, cx| this.open(&id, window, cx))),
            );
        }
        list
    }

    fn setup_needed(&self, error: &str, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("ccc2 を使う前に、設定を用意してください"),
            )
            .child(div().text_color(theme::danger()).child(error.to_string()))
            .child(div().child(
                "ターミナルで `ccc2 --help-migration` を実行すると手順が出ます。下のボタンで手順をコピーし、\
                 手持ちの Claude Code などのエージェントに「この手順に沿って ccc2 の設定を用意して」と渡すこともできます。\
                 token などの値は、エージェントではなく人が設定画面か `ccc2 secret set <名前>` で入れてください。\
                 用意できると、この画面にアカウントが並びます。",
            ))
            .child(div().flex().child(button(
                "copy-guide",
                if self.copied {
                    "コピーしました"
                } else {
                    "手順をコピー"
                },
                theme::accent(),
                cx.listener(|this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(crate::cli::migration_guide()));
                    this.copied = true;
                    cx.notify();
                }),
            )))
    }
}

impl Render for Chooser {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self.error.clone();
        let note = self.note.clone();
        div()
            .id("chooser")
            .flex()
            .flex_col()
            .gap_4()
            .size_full()
            .p_5()
            .overflow_y_scroll()
            .bg(theme::bg())
            .text_color(theme::text())
            .text_size(px(13.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(16.))
                            .child("ccc2"),
                    )
                    .child(
                        div()
                            .text_color(theme::dim())
                            .child("開くアカウントを選んでください"),
                    )
                    .child(div().flex_1())
                    .child(button(
                        "open-settings",
                        "設定",
                        theme::dim(),
                        cx.listener(|_, _, _, cx| workspace::open_settings(None, cx)),
                    )),
            )
            .when_some(note, |d, n| {
                d.child(
                    div()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme::danger())
                        .child(n),
                )
            })
            .map(|d| match &error {
                Some(e) => d.child(self.setup_needed(e, cx)),
                None => d
                    .child(section_title("アカウント"))
                    .child(self.accounts_list(cx))
                    .child(div().text_xs().text_color(theme::muted()).child(
                        "2 つ目以降のアカウントは、メニューの「新しいウィンドウを開く」（⌘N）か、Dock のアイコンの右クリックから開けます",
                    )),
            })
    }
}
