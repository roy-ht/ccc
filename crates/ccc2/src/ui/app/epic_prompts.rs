//! Epic Agent が権限の確認・質問で止まったことを、Main の会話の欄にも出す（docs/ccc2-notifications.md 2.1）。
//!
//! - 材料は Task Board のやり取りのうち、参照が `prompt:<Epic>` のもの（orchestrator/runtime.rs の `epic_status` が書く）。
//!   Main session には渡さない（モデルは起こさない）。会話の記録（chat.db）にも入れない
//! - 会話の中の、止まった時刻の位置に挟む（フォームと同じ。chat.rs の `chat_items`）。札はその Epic の Project
//! - 答え待ち（その Epic のいちばん新しい記録で、Epic Agent が今も確認で止まっている）なら、Epic の画面と同じ
//!   答える欄（answer.rs の `prompt_card`）と「Epic を開く」を出す。片付いたら「答え済み」の 1 行にする

use super::*;

/// 会話の欄に出す確認の記録の古さの上限。
const PROMPTS_KEEP_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// 会話の欄の行の鍵の起点（発言の鍵は正、フォームは小さな負。重ならないよう十分に離す）。
pub(super) const PROMPT_KEY_BASE: i64 = -(1 << 50);

/// 表示が答え待ちか: その Epic のいちばん新しい記録で、Epic Agent が今も確認で止まっているとき。
/// 古い記録（同じ Epic でその後にまた止まった）と、止まっていない Epic の記録は答え済み。
pub(super) fn prompt_open(all: &[Message], m: &Message, blocked: &dyn Fn(i64) -> bool) -> bool {
    let Some(epic) = m.epic_id else {
        return false;
    };
    let latest = all
        .iter()
        .filter(|x| x.epic_id == Some(epic))
        .map(|x| x.id)
        .max();
    latest == Some(m.id) && blocked(epic)
}

impl BoardApp {
    /// 確認の記録を読み直す（reload から）。
    pub(super) fn reload_epic_prompts(&mut self) {
        self.epic_prompts = self
            .board
            .prompt_messages_since(ccc2_board::now_ms() - PROMPTS_KEEP_MS)
            .unwrap_or_default();
    }

    /// Epic Agent が今、確認・質問で止まっているか（ログインのエラーの印は除く）。
    pub(super) fn epic_blocked(&self, epic_id: i64) -> bool {
        self.agents
            .get(&format!("epic-{epic_id}"))
            .filter(|a| a.live)
            .and_then(|a| a.status.as_ref())
            .is_some_and(|s| {
                s.state == "blocked" && !crate::prompt::is_login_error(s.kind.as_deref())
            })
    }

    /// その記録の表示が答え待ちか。
    pub(super) fn epic_prompt_open(&self, m: &Message) -> bool {
        prompt_open(&self.epic_prompts, m, &|e| self.epic_blocked(e))
    }

    /// 記録の札の鍵（Epic の Project。無ければ「その他」）。
    pub(super) fn epic_prompt_key(&self, m: &Message) -> String {
        m.epic_id
            .and_then(|e| self.epic_project_name(e))
            .unwrap_or_else(|| chat_filter::OTHER.to_string())
    }

    /// 会話の欄の行の中身の目印（答え待ちか・答える欄の状態が変わったら測り直す）。
    pub(super) fn epic_prompt_sig(&self, m: &Message, open: bool) -> u64 {
        let agent = m.epic_id.map(|e| format!("epic-{e}")).unwrap_or_default();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&(open, self.prompt_sig(&agent)), &mut h);
        std::hash::Hasher::finish(&h)
    }

    /// 会話の欄の 1 行（答え待ちは枠と答える欄、答え済みは 1 行）。
    pub(super) fn epic_prompt_row(&self, id: i64, cx: &mut Context<Self>) -> AnyElement {
        let Some(m) = self.epic_prompts.iter().find(|m| m.id == id) else {
            return div().into_any_element();
        };
        let Some(epic_id) = m.epic_id else {
            return div().into_any_element();
        };
        let title = self
            .epics
            .iter()
            .find(|e| e.id == epic_id)
            .map(|e| e.title.clone())
            .unwrap_or_default();
        let open = self.epic_prompt_open(m);
        let open_btn = button(
            &format!("epic-prompt-{id}-open"),
            "Epic を開く",
            theme::accent(),
            cx.listener(move |this, _, _, cx| {
                this.view = View::Board;
                this.select(Sel::Epic(epic_id), cx);
                cx.notify();
            }),
        );
        let head = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("Epic Agent の確認"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("#{epic_id} {title}")),
            );
        if !open {
            // 答え済み: 1 行にまとめる（何で止まっていたかは短く残す）
            return div()
                .flex()
                .items_center()
                .gap_2()
                .text_xs()
                .text_color(theme::dim())
                .child(chip("答え済み", theme::ok()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("#{epic_id} {title} — {}", one_line(&m.body))),
                )
                .child(open_btn)
                .into_any_element();
        }
        let agent = format!("epic-{epic_id}");
        let prefix = format!("epic-prompt-{id}");
        let answer = self.prompt_card(&agent, Some(epic_id), &prefix, cx);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme::warn())
            .bg(theme::card())
            // 押した位置で会話の欄の文字選び・フォーカスの切り替えが動かないようにする（答える欄の入力欄にフォーカスを残す）
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(head.child(chip("答え待ち", theme::warn())))
            .child(div().text_sm().child(m.body.clone()))
            .when_some(answer, |d, a| d.child(a))
            .child(div().flex().child(open_btn))
            .into_any_element()
    }
}

/// 改行をまとめて 1 行にし、長ければ切る。
fn one_line(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > 160 {
        format!("{}…", s.chars().take(160).collect::<String>())
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: i64, epic: i64) -> Message {
        Message {
            id,
            epic_id: Some(epic),
            kind: MessageKind::Decision,
            author: "ccc".into(),
            body: "権限の確認で止まっています: x".into(),
            reference: Some(ccc2_board::prompt_reference(epic)),
            notify_main: 0,
            created_at: id,
        }
    }

    /// 答え待ちはその Epic のいちばん新しい記録で、Epic Agent が今も止まっているときだけ
    #[test]
    fn epic_prompt_is_open_only_while_the_agent_is_blocked() {
        let all = vec![msg(1, 7), msg(2, 8), msg(3, 7)];
        let blocked_7 = |e: i64| e == 7;
        let none = |_: i64| false;
        // 同じ Epic の古い記録は答え済み
        assert!(!prompt_open(&all, &all[0], &blocked_7));
        assert!(prompt_open(&all, &all[2], &blocked_7));
        // 止まっていない Epic（答えて実行中に戻った）は答え済み
        assert!(!prompt_open(&all, &all[1], &blocked_7));
        assert!(!prompt_open(&all, &all[2], &none));
    }

    #[test]
    fn one_line_joins_and_clips() {
        assert_eq!(one_line("a\n  b"), "a b");
        assert!(one_line(&"あ".repeat(200)).ends_with('…'));
    }
}
