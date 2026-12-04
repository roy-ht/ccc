//! 設定ウィンドウの「状態の通知」（設定ファイルの `notify` と、Keychain の Slack の Webhook の URL。ccc2 全体で 1 つ）。
//!
//! ```text
//! ┌ 状態の通知（macOS の通知・Slack。すべてのアカウントで共通）                              ┐
//! │ 説明（文は「[アカウント] Project の #番号 が状態」だけ・一方向）                            │
//! │ [macOS の通知: ON] [Slack: ON]  Slack を遅らせる: [すぐ] [5 分] [15 分]  [試しに通知を出す] │
//! │ Slack の Webhook: 保存済み（URL は表示しません）  [削除]                                     │
//! │ [https://hooks.slack.com/services/…（伏せ字）                     ] [保存・差し替え]       │
//! │ 通知イベント      macOS  Slack                                                          │
//! │ 確認待ち          [ON]   [ON]                                                           │
//! │ …                                                                                      │
//! └──────────────────────────────────────────────────────────────────────────┘
//! ```
//! URL は伏せ字で受け取り、画面・設定ファイル・ログに出さない（Keychain の ccc2 の項目にだけ置く）。

use super::components::{button, chip, section_title};
use super::text_input::{Submitted, TextInput};
use super::theme;
use crate::alerts;
use crate::config::{Config, NotifySettings};
use ccc2_board::{Dest, NotifyEvent};
use gpui::{AnyElement, Context, Entity, Subscription, Window, div, prelude::*, px};

pub struct NotifyEditor {
    settings: NotifySettings,
    /// Slack の Webhook の URL を保存しているか（値は持たない）
    has_url: Option<bool>,
    confirm_delete: bool,
    note: Option<(bool, String)>,
    url: Entity<TextInput>,
    /// 試しの Slack の送信の結果（別のスレッドから届く）
    test_result: std::sync::Arc<std::sync::Mutex<Option<(bool, String)>>>,
    _subs: Vec<Subscription>,
}

/// 設定の画面に並べる出来事（上から）。
pub const EVENTS: &[NotifyEvent] = &[
    NotifyEvent::EpicReported,
    NotifyEvent::Ask,
    NotifyEvent::Permission,
    NotifyEvent::Question,
    NotifyEvent::Review,
    NotifyEvent::MainBlocked,
    NotifyEvent::BundleProposed,
    NotifyEvent::Conflict,
    NotifyEvent::WorktreeKept,
    NotifyEvent::AuthExpired,
    NotifyEvent::EpicDone,
    NotifyEvent::EpicFailed,
    NotifyEvent::EpicCancelled,
    NotifyEvent::BundleDone,
    NotifyEvent::BundleFailed,
];

impl NotifyEditor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let url = cx.new(|cx| {
            TextInput::new(
                cx,
                "Slack の Incoming Webhook の URL（https://hooks.slack.com/… 伏せ字で入力。Enter で保存）",
            )
            .masked()
        });
        let subs = vec![cx.subscribe(&url, |this, _, ev: &Submitted, cx| {
            this.save_url(Some(ev.0.clone()), cx)
        })];
        let mut e = NotifyEditor {
            settings: Config::load().map(|c| c.notify).unwrap_or_default(),
            has_url: None,
            confirm_delete: false,
            note: None,
            url,
            test_result: Default::default(),
            _subs: subs,
        };
        e.reload_url();
        e
    }

    fn reload_url(&mut self) {
        let st = ccc2_secrets::Store::default();
        st.reload();
        self.has_url = st.slack_webhook().ok().map(|u| u.is_some());
    }

    /// 設定ファイルを読み直したものを書き換えて保存する（ほかの画面の変更を消さない）。
    fn update(&mut self, f: impl FnOnce(&mut NotifySettings), cx: &mut Context<Self>) {
        match Config::update(|c| f(&mut c.notify)) {
            Ok(c) => {
                self.settings = c.notify;
                self.note = Some((true, "保存しました（すべてのアカウントに効きます）".into()));
            }
            Err(e) => self.note = Some((false, format!("設定を保存できません: {e}"))),
        }
        cx.notify();
    }

    fn save_url(&mut self, value: Option<String>, cx: &mut Context<Self>) {
        let v = value
            .unwrap_or_else(|| self.url.read(cx).text())
            .trim()
            .to_string();
        if !alerts::valid_webhook_url(&v) {
            self.note = Some((
                false,
                "Slack の Incoming Webhook の URL（https://hooks.slack.com/ で始まるもの）を貼ってください".into(),
            ));
        } else {
            let replaced = self.has_url == Some(true);
            match ccc2_secrets::Store::default().set_slack_webhook(Some(&v)) {
                Ok(()) => {
                    self.note = Some((
                        true,
                        if replaced {
                            "Webhook の URL を差し替えました（Keychain）".into()
                        } else {
                            "Webhook の URL を Keychain に保存しました".into()
                        },
                    ));
                }
                Err(e) => self.note = Some((false, e.to_string())),
            }
        }
        self.url.update(cx, |i, cx| i.clear(cx));
        self.reload_url();
        cx.notify();
    }

    fn delete_url(&mut self, cx: &mut Context<Self>) {
        if !self.confirm_delete {
            self.confirm_delete = true;
            cx.notify();
            return;
        }
        self.confirm_delete = false;
        match ccc2_secrets::Store::default().set_slack_webhook(None) {
            Ok(()) => self.note = Some((true, "Webhook の URL を削除しました".into())),
            Err(e) => self.note = Some((false, e.to_string())),
        }
        self.reload_url();
        cx.notify();
    }

    /// 試しに通知を出す（macOS と、URL があれば Slack）。人間が設定を確かめるためのボタン。
    fn test(&mut self, cx: &mut Context<Self>) {
        let line = "[ccc2] 通知の試しです（設定の画面から送りました）".to_string();
        if self.settings.mac {
            cx.show_system_notification(gpui::SystemNotification {
                tag: "ccc2/test".into(),
                title: "ccc2".into(),
                body: line.clone().into(),
                actions: vec![],
            });
        }
        if self.settings.slack && self.has_url == Some(true) {
            let out = self.test_result.clone();
            *out.lock().unwrap() = None;
            alerts::send_slack(
                vec![line],
                Box::new(move |r| {
                    *out.lock().unwrap() = Some(match r {
                        Ok(code) => (true, format!("Slack に送りました（HTTP {code}）")),
                        Err(e) => (false, format!("Slack に送れませんでした: {e}")),
                    });
                }),
            );
            self.note = Some((true, "Slack に送っています…".into()));
            // 結果を待って画面に出す
            let out = self.test_result.clone();
            cx.spawn(async move |this, cx| {
                for _ in 0..40 {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(500))
                        .await;
                    let r = out.lock().unwrap().take();
                    if let Some(r) = r {
                        let _ = this.update(cx, |v, cx| {
                            v.note = Some(r);
                            cx.notify();
                        });
                        break;
                    }
                }
            })
            .detach();
        } else {
            self.note = Some((
                true,
                if self.settings.mac {
                    "macOS の通知を出しました（初めてのときは macOS が許可を聞きます。.app から起動したときだけ出ます）".into()
                } else {
                    "通知の先がどれも ON になっていないか、Slack の URL がありません".into()
                },
            ));
        }
        cx.notify();
    }

    /// 開発・画面確認用（`settings-notify <命令>`）: `mac` / `slack`（全体の on/off）・`toggle <mac|slack> <出来事>`・`delay <分>`。
    pub fn dev_command(&mut self, line: &str, cx: &mut Context<Self>) {
        let mut it = line.split_whitespace();
        match (it.next(), it.next(), it.next()) {
            (Some("mac"), _, _) => self.update(|s| s.mac = !s.mac, cx),
            (Some("slack"), _, _) => self.update(|s| s.slack = !s.slack, cx),
            (Some("toggle"), Some(d), Some(e)) => {
                let d = if d == "mac" { Dest::Mac } else { Dest::Slack };
                if let Some(e) = NotifyEvent::parse(e) {
                    self.update(|s| s.toggle(d, e), cx);
                }
            }
            (Some("delay"), Some(m), _) => {
                let m = m.parse().unwrap_or(0);
                self.update(|s| s.slack_delay_min = m, cx)
            }
            _ => eprintln!("ccc2: unknown notify command: {line}"),
        }
    }

    fn switch(
        &self,
        id: String,
        on: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut NotifySettings) + 'static,
    ) -> AnyElement {
        button(
            &id,
            if on { "ON" } else { "OFF" },
            if on { theme::ok() } else { theme::dim() },
            cx.listener(move |this, _, _, cx| this.update(&f, cx)),
        )
        .into_any_element()
    }
}

impl Render for NotifyEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.settings.clone();
        let hint = |t: &str| {
            div()
                .text_xs()
                .text_color(theme::dim())
                .child(t.to_string())
        };
        let label = |t: &str| div().w(px(280.)).child(t.to_string());
        // 全体の on/off と遅らせる時間
        let mut top = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().child("macOS の通知"))
            .child(self.switch("notify-mac".into(), s.mac, cx, |s| s.mac = !s.mac))
            .child(div().ml_2().child("Slack"))
            .child(self.switch("notify-slack".into(), s.slack, cx, |s| s.slack = !s.slack))
            .child(
                div()
                    .ml_2()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("Slack を遅らせる"),
            );
        for m in [0u64, 5, 15] {
            let sel = s.slack_delay_min == m;
            top = top.child(button(
                &format!("notify-delay-{m}"),
                &if m == 0 {
                    "すぐ".to_string()
                } else {
                    format!("{m} 分")
                },
                if sel { theme::accent() } else { theme::dim() },
                cx.listener(move |this, _, _, cx| this.update(|s| s.slack_delay_min = m, cx)),
            ));
        }
        top = top.child(div().flex_1()).child(button(
            "notify-test",
            "試しに通知を出す",
            theme::accent(),
            cx.listener(|this, _, _, cx| this.test(cx)),
        ));
        // Webhook の URL
        let status = match self.has_url {
            Some(true) => chip("保存済み（URL は表示しません）", theme::ok()).into_any_element(),
            Some(false) => chip("未保存", theme::dim()).into_any_element(),
            None => chip("Keychain を読めません", theme::danger()).into_any_element(),
        };
        let url_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().child("Slack の Webhook"))
            .child(status)
            .when(self.has_url == Some(true), |d| {
                d.child(button(
                    "notify-url-del",
                    if self.confirm_delete {
                        "本当に削除"
                    } else {
                        "削除"
                    },
                    theme::danger(),
                    cx.listener(|this, _, _, cx| this.delete_url(cx)),
                ))
            });
        let input_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().child(self.url.clone()))
            .child(button(
                "notify-url-save",
                if self.has_url == Some(true) {
                    "差し替え"
                } else {
                    "保存"
                },
                theme::accent(),
                cx.listener(|this, _, _, cx| this.save_url(None, cx)),
            ));
        // 出来事ごとの on/off
        let mut table = div().flex().flex_col().gap_1().child(
            div()
                .flex()
                .gap_2()
                .text_xs()
                .text_color(theme::dim())
                .child(label("通知イベント"))
                .child(div().w(px(56.)).child("macOS"))
                .child(div().w(px(56.)).child("Slack")),
        );
        for e in EVENTS {
            let e = *e;
            table = table.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(label(e.label()))
                    .child(div().w(px(56.)).child(self.switch(
                        format!("notify-mac-{}", e.as_str()),
                        !s.mac_off.contains(&e),
                        cx,
                        move |s| s.toggle(Dest::Mac, e),
                    )))
                    .child(div().w(px(56.)).child(self.switch(
                        format!("notify-slack-{}", e.as_str()),
                        !s.slack_off.contains(&e),
                        cx,
                        move |s| s.toggle(Dest::Slack, e),
                    ))),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(
                "状態の通知（macOS の通知・Slack。すべてのアカウントで共通）",
            ))
            .child(hint(
                "Epic の状態やマージの状況が変わったとき（確認待ち・人間の判断待ち・失敗・マージの確認待ちなど）に知らせます。文は「[アカウント] Project の #番号 が状態」だけで、題名・本文・相談の中身は出しません。知らせるだけで、通知から答える・承認することはできません。",
            ))
            .child(hint(
                "Slack は Incoming Webhook に送ります（外への通信はこれだけ）。URL は Keychain の ccc2 の項目に置き、画面・設定ファイル・ログには出しません。「遅らせる」を選ぶと、人間の判断待ちはその時間が経っても判断待ちが残っているときだけ Slack に送ります。",
            ))
            .when_some(self.note.clone(), |d, (ok, t)| {
                d.child(
                    div()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_1()
                        .border_color(if ok { theme::ok() } else { theme::danger() })
                        .child(t),
                )
            })
            .child(top)
            .child(url_row)
            .child(input_row)
            .child(table)
    }
}
