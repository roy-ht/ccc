//! Main session への入力の訂正・送り直し（docs/ccc2-correct-input.md）。
//!
//! ```text
//! ┌ 送信待ちの欄（stop_bar）────────────────────────────────┐
//! │ あと 7 秒  README を直して…         [取り消す] [今すぐ渡す] │  ← 猶予の間（まだ渡していない）
//! └──────────────────────────────────────────────┘
//! ┌ 「訂正」の欄（入力欄の上の「訂正」で開く）──────────────────────┐
//! │ 3 分前  README を直して…              [直して送り直す] │  ← 渡した入力
//! │ [止めるだけ（送り直さない）]                       [閉じる] │
//! └──────────────────────────────────────────────┘
//! （案内）                                          [skill] [訂正] [送信]
//! ┌ 入力欄 ───────────────────────────────────────┐
//! │ Main session に話しかける                                    │
//! └──────────────────────────────────────────────┘
//! ```
//!
//! - まだ渡していない入力（猶予の間）: 「取り消す」で送信待ちから外して入力欄に戻す（送るまで Main には渡らない）。
//!   送ると、元の入力の Project の札を付けて、直したものだけを送る。「今すぐ渡す」もできる。
//!   文を捨てるだけの取り消しは無い（入力欄で消せばよい）
//! - 渡した入力: 「直して送り直す」で入力欄に戻し、送ると、作業中なら止めてから訂正の印付きで送る（`Cmd::Correct`）
//! - 前に見出しにあった「止める」は、「訂正」の欄の「止めるだけ（送り直さない）」に移した

use super::*;
use crate::correction;

/// 「訂正」の欄に並べる、渡した入力の数。
const READ_ROWS: usize = 3;

/// 直している入力。
#[derive(Debug, Clone)]
pub(super) enum Correcting {
    /// 送信待ちから戻した入力（送ると、直したものだけを渡す。`tag` は元の入力の Project の札）
    Unread {
        tag: Option<String>,
        original: String,
    },
    /// 渡した入力（送ると、止めてから訂正の印付きで送る。`original` は札と包みを外した元の文）
    Read {
        tag: Option<String>,
        original: String,
    },
}

impl Correcting {
    fn original(&self) -> &str {
        match self {
            Correcting::Unread { original, .. } | Correcting::Read { original, .. } => original,
        }
    }
}

impl BoardApp {
    /// 入力欄の上の行の「訂正」ボタン（「訂正」の欄を開く・閉じる。skill_pick.rs の input_bar に並べる）。
    pub(super) fn correct_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.correct_open || self.correcting.is_some();
        div()
            .flex_none()
            .child(button(
                "main-correct",
                "訂正",
                if on { theme::accent() } else { theme::dim() },
                cx.listener(|this, _, _, cx| {
                    this.correct_open = !this.correct_open;
                    cx.notify();
                }),
            ))
            .into_any_element()
    }

    /// Main session が作業中・確認待ちか（Esc で止めるものがあるか）。
    fn main_busy(&self) -> bool {
        let state = self
            .agents
            .get(launch::MAIN)
            .filter(|a| a.live)
            .and_then(|a| a.status.as_ref())
            .map(|s| s.state.as_str());
        stop::should_send_esc(state)
    }

    /// 「訂正」の欄（入力欄の上の「訂正」で開く）。渡した入力を選んで直す・ただ止める。
    pub(super) fn correct_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.correct_open {
            return None;
        }
        let read: Vec<&ChatMessage> = if self.chat_agent.as_deref() == Some(launch::MAIN) {
            self.chat_msgs
                .iter()
                .rev()
                .filter(|m| m.role == ChatRole::Human)
                .take(READ_ROWS)
                .collect()
        } else {
            vec![]
        };
        let unread = self
            .outbox
            .get(launch::MAIN)
            .is_some_and(|o| o.iter().any(|i| i.human));
        let mut d = div()
            .flex()
            .flex_col()
            .gap_1()
            .mx_3()
            .mt_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme::accent())
            .text_xs()
            .child(
                div()
                    .text_color(theme::dim())
                    .child("訂正する入力を選んでください。Main が返事を作っている途中なら、止めてから訂正を送ります"),
            );
        if unread {
            d =
                d.child(div().text_color(theme::dim()).child(
                    "まだ渡していない入力は、上の送信待ちの欄の「取り消す」で入力欄に戻せます",
                ));
        }
        if read.is_empty() {
            d = d.child(
                div()
                    .text_color(theme::muted())
                    .child("訂正できる入力はまだありません"),
            );
        }
        for m in read {
            let id = m.id;
            let shown = super::chat::human_shown(&m.text);
            let done = self.chat_corr.corrected_by.contains_key(&id);
            d = d.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme::muted())
                            .child(ago(m.created_at)),
                    )
                    .when(done, |d| d.child(chip("訂正済み", theme::dim())))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::text())
                            .child(correction::snippet(&shown)),
                    )
                    .child(button(
                        &format!("correct-read-{id}"),
                        "直して送り直す",
                        theme::accent(),
                        cx.listener(move |this, _, window, cx| {
                            if this.begin_fix_read(id, cx) {
                                this.focus_main_input(window, cx);
                            }
                        }),
                    )),
            );
        }
        let held = self.held.contains_key(launch::MAIN);
        d = d.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .when(self.main_busy() && !held, |d| {
                    d.child(button(
                        "correct-stop",
                        "止めるだけ（送り直さない）",
                        theme::warn(),
                        cx.listener(|this, _, _, cx| {
                            this.correct_open = false;
                            this.stop_agent(launch::MAIN, cx);
                        }),
                    ))
                })
                .child(div().flex_1())
                .child(button(
                    "correct-close",
                    "閉じる",
                    theme::dim(),
                    cx.listener(|this, _, _, cx| {
                        this.correct_open = false;
                        cx.notify();
                    }),
                )),
        );
        Some(d.into_any_element())
    }

    /// 直している入力の札（入力欄の上）。
    pub(super) fn correcting_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.correcting.as_ref()?;
        let what = match c {
            Correcting::Unread { .. } => {
                "送信待ちから取り消した入力です。送ると、この文だけを Main に渡します（元の入力は渡していません）"
            }
            Correcting::Read { .. } => {
                "渡した入力を訂正しています。送ると、Main が作業中なら止めてから、訂正の印を付けて渡します"
            }
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(chip("訂正中", theme::violet()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(format!("「{}」: {what}", correction::snippet(c.original()))),
                )
                .child(button(
                    "correct-cancel",
                    "やめる",
                    theme::dim(),
                    cx.listener(|this, _, _, cx| {
                        this.correcting = None;
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        )
    }

    /// 送信待ちの行（Main session への人間の入力）の、残り時間と操作。
    pub(super) fn unread_actions(&self, item: &OutboxItem, cx: &mut Context<Self>) -> AnyElement {
        let id = item.id;
        let left = correction::grace_left_secs(item, self.send_grace_ms, now_ms());
        div()
            .flex()
            .items_center()
            .gap_1()
            .flex_none()
            .child(button(
                &format!("main-cancel-{id}"),
                "取り消す",
                theme::danger(),
                cx.listener(move |this, _, window, cx| {
                    if this.cancel_unread(id, cx) {
                        this.focus_main_input(window, cx);
                    }
                }),
            ))
            .when(left.is_some(), |d| {
                d.child(button(
                    &format!("main-now-{id}"),
                    "今すぐ渡す",
                    theme::dim(),
                    cx.listener(move |this, _, _, cx| this.deliver_now(id, cx)),
                ))
            })
            .into_any_element()
    }

    /// 送信待ちの行の札（猶予の残り時間か、待っている理由）。
    pub(super) fn unread_chip(&self, item: &OutboxItem) -> AnyElement {
        match correction::grace_left_secs(item, self.send_grace_ms, now_ms()) {
            Some(n) => chip(&format!("あと {n} 秒"), theme::accent()).into_any_element(),
            None => chip("送信待ち", theme::warn()).into_any_element(),
        }
    }

    /// Main の入力欄を選ぶ。
    fn focus_main_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fh = self.main_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    }

    /// 送信待ちの「取り消す」: 送るのをやめ、送ろうとした文を入力欄に戻す。戻したら true（呼ぶ側が入力欄を選ぶ）。
    /// 入力欄に書きかけの文があれば、戻した文の後ろに残す（取り消しを断ると猶予が過ぎて渡ってしまうため）。
    pub(super) fn cancel_unread(&mut self, id: i64, cx: &mut Context<Self>) -> bool {
        let before = self
            .outbox
            .get(launch::MAIN)
            .and_then(|o| o.iter().find(|i| i.id == id))
            .map(|i| i.text.clone());
        // 作業履歴に取り消した記録を残す（orchestrator/stop.rs）
        let cancelled = match stop::cancel(&self.board, id) {
            Ok(c) => c.map(|i| i.text),
            Err(e) => {
                self.flash(format!("取り消せませんでした: {e}"));
                self.reload();
                cx.notify();
                return false;
            }
        };
        let draft = self.main_input.read(cx).text();
        let had_draft = !draft.trim().is_empty();
        let Some(r) = correction::restore(cancelled.as_deref(), before.as_deref(), &draft) else {
            self.flash("もう Main に渡っていました。✎ から訂正できます");
            self.reload();
            cx.notify();
            return false;
        };
        self.main_input.update(cx, |i, cx| i.set_text(&r.input, cx));
        // 書きかけの文が訂正中のものなら、その扱い（送り先・札）を保つ
        if !(had_draft && self.correcting.is_some()) {
            self.correcting = Some(if r.delivered {
                Correcting::Read {
                    tag: r.tag,
                    original: r.original,
                }
            } else {
                Correcting::Unread {
                    tag: r.tag,
                    original: r.original,
                }
            });
        }
        self.correct_open = false;
        self.flash(match (r.delivered, had_draft) {
            (true, _) => "もう Main に渡っていました。入力欄に戻したので、直して送ると訂正として送ります（作業中なら止めてから）",
            (false, true) => "取り消して入力欄に戻しました（書きかけの文は後ろに残しています）。送るまで Main には渡りません",
            (false, false) => "取り消して入力欄に戻しました。送るまで Main には渡りません",
        });
        self.reload();
        cx.notify();
        true
    }

    /// 渡した入力を入力欄に戻す（送ると訂正として送る）。
    pub(super) fn begin_fix_read(&mut self, chat_id: i64, cx: &mut Context<Self>) -> bool {
        let Some(m) = self.chat_msgs.iter().find(|m| m.id == chat_id) else {
            return false;
        };
        if !self.main_input.read(cx).text().trim().is_empty() {
            self.flash("入力欄に書きかけの文があるので戻せません（先に送るか消してください）");
            cx.notify();
            return false;
        }
        let original = super::chat::human_shown(&m.text).trim().to_string();
        let tag = ccc2_board::topic::input_tag(&m.text).map(str::to_string);
        let body = correction::body(&original).trim().to_string();
        self.main_input.update(cx, |i, cx| i.set_text(&body, cx));
        self.correcting = Some(Correcting::Read { tag, original });
        self.correct_open = false;
        cx.notify();
        true
    }

    /// 直した入力を送る。
    pub(super) fn submit_correction(
        &mut self,
        c: Correcting,
        text: String,
        cx: &mut Context<Self>,
    ) {
        match c {
            Correcting::Unread { tag, .. } => {
                match self
                    .board
                    .enqueue_human(launch::MAIN, &correction::retag(tag.as_deref(), &text))
                {
                    Ok(_) => self.flash("直した入力を送りました（元の入力は渡していません）"),
                    Err(e) => self.flash(format!("送れませんでした: {e}")),
                }
            }
            Correcting::Read { tag, original } => {
                let _ = self.tx.send(Cmd::Correct {
                    original,
                    tag,
                    text,
                });
                self.flash(if self.main_busy() {
                    "Main の作業を止めてから、訂正を送ります"
                } else {
                    "訂正を送ります"
                });
            }
        }
        self.reload();
        cx.notify();
    }

    /// 猶予を待たずに渡す。
    pub(super) fn deliver_now(&mut self, id: i64, cx: &mut Context<Self>) {
        match self.board.outbox_urgent(id) {
            Ok(true) => self.flash("すぐに Main に渡します"),
            Ok(false) => self.flash("もう渡した後でした"),
            Err(e) => self.flash(format!("できませんでした: {e}")),
        }
        self.reload();
        cx.notify();
    }
}
