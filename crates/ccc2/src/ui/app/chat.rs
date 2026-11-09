//! 左のパネルの「会話」: Main session・Epic Agent とのやり取りを会話として見せる（specs/ccc2/chat.md 3 章）。
//!
//! - 書き終わったものは会話の履歴（transcript から取り込んだ本文）から
//! - 書いている途中のものは API の中継から一文字ずつ
//! - 選択肢や確認が出ているときは、画面の下の方とキーの操作を出す（TUI の選択画面は記録に載らないため）

use super::*;
use crate::ui::stream::Preview;

/// 会話の画面に出す履歴の件数。
const HISTORY: i64 = 300;

/// 書き終わった返答を、履歴に取り込まれるまで見せておく時間。
const DONE_GRACE: Duration = Duration::from_secs(8);

impl BoardApp {
    /// 左のパネルで今見ているエージェントの名前。
    pub(super) fn side_agent(&self) -> Option<String> {
        match self.side {
            Side::Main => Some(launch::MAIN.to_string()),
            Side::Agent(id) => Some(format!("epic-{id}")),
            _ => None,
        }
    }

    /// 会話の画面の読み直し（短い間隔で呼ぶ）。変わったときだけ描き直す。
    pub(super) fn chat_tick(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = self.side_agent() else {
            return;
        };
        self.streams.ensure(&agent);
        if self.chat.is_none() {
            self.chat = ChatStore::open(&self.paths_dir.join("chat.db")).ok();
        }
        let rev = self.shared.lock().unwrap().chat_rev;
        let switched = self.chat_agent.as_deref() != Some(agent.as_str());
        if switched || rev != self.chat_rev {
            self.chat_rev = rev;
            self.chat_agent = Some(agent.clone());
            self.chat_msgs = self
                .chat
                .as_ref()
                .and_then(|c| c.messages(&agent, HISTORY).ok())
                .unwrap_or_default();
        }
        self.preview = self.streams.get(&agent);
        let sig = chat_signature(&self.chat_msgs, &self.preview);
        if sig != self.chat_sig || switched {
            self.chat_sig = sig;
            self.chat_scroll.scroll_to_bottom();
            cx.notify();
        }
    }

    /// 会話の欄（TUI の画面の代わりに出す）。
    pub(super) fn chat_view(&self, agent: &str, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col().gap_2().p_2();
        if self.chat_msgs.is_empty() && self.preview.shown().is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("まだ会話がありません（claude が話し始めると、ここに並びます）"),
            );
        }
        // 道具の連続は 1 行にまとめる
        let mut tools: Vec<String> = vec![];
        let flush = |list: gpui::Div, tools: &mut Vec<String>| {
            if tools.is_empty() {
                return list;
            }
            let line = tool_line(tools);
            tools.clear();
            list.child(line)
        };
        for m in &self.chat_msgs {
            if m.role == ChatRole::Tool {
                tools.push(m.text.clone());
                continue;
            }
            list = flush(list, &mut tools);
            list = list.child(bubble(m.role, &m.text, Some(m.created_at)));
        }
        list = flush(list, &mut tools);
        // 書き終わったが、まだ履歴に無い返答
        if let Some((at, text)) = &self.preview.done
            && at.elapsed() < DONE_GRACE
            && !self
                .chat_msgs
                .iter()
                .rev()
                .take(5)
                .any(|m| m.role == ChatRole::Assistant && m.text.trim() == text.trim())
        {
            list = list.child(bubble(ChatRole::Assistant, text, None));
        }
        for l in self.preview.shown() {
            if !l.tools.is_empty() && l.text.is_empty() {
                list = list.child(tool_line(&l.tools));
            }
            if !l.thinking.is_empty() && l.text.is_empty() {
                list = list.child(
                    div()
                        .text_xs()
                        .italic()
                        .text_color(theme::muted())
                        .child(format!("考えています… {}", tail_chars(&l.thinking, 160))),
                );
            }
            if !l.text.is_empty() {
                list = list.child(writing_bubble(&l.text));
            }
        }
        let notice = self.relay_notice(agent);
        let a = self.agents.get(agent);
        let blocked = a
            .and_then(|a| a.status.as_ref())
            .is_some_and(|s| s.state == "blocked");
        let screen = a.and_then(|a| a.screen.clone()).unwrap_or_default();
        let prefix = if agent == launch::MAIN {
            "main"
        } else {
            "agent"
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .rounded_md()
            .bg(theme::input_bg())
            .border_1()
            .border_color(theme::border())
            .child(
                div()
                    .id(SharedString::from(format!("chat-{agent}")))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.chat_scroll)
                    .child(list),
            )
            .when_some(notice, |d, n| {
                d.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(theme::muted())
                        .child(n),
                )
            })
            .when(blocked, |d| {
                // 選択肢・確認の画面は記録に載らないので、画面の下の方とキーの操作を出す
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .border_t_1()
                        .border_color(theme::warn())
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::warn())
                                .child("claude が選択か確認を待っています（画面の下の方）"),
                        )
                        .child(div().h(px(200.)).child(screen_box(&screen, 12)))
                        .child(key_row(agent, &format!("{prefix}-chat"), cx)),
                )
            })
            .into_any_element()
    }

    /// 中継が無効なら、その理由（一文字ずつの表示が出ない）。
    fn relay_notice(&self, agent: &str) -> Option<String> {
        if !self.agents.get(agent).is_some_and(|a| a.live) {
            return None;
        }
        match crate::relay_exec::RelayState::read(&self.paths_dir, agent) {
            Some(s) if !s.enabled => Some(format!(
                "一文字ずつの表示は無効です（{}）。書き終わった返答だけが出ます",
                s.reason.unwrap_or_default()
            )),
            None if !self.preview.connected => {
                Some("中継につながっていません。書き終わった返答だけが出ます".into())
            }
            _ => None,
        }
    }
}

/// 描き直しが要るかの目安（件数・最後の id・書いている途中の文字数）。
fn chat_signature(msgs: &[ChatMessage], p: &Preview) -> (usize, i64, usize, bool) {
    let live: usize = p
        .active
        .values()
        .map(|l| l.text.len() + l.thinking.len() + l.tools.len())
        .sum();
    (
        msgs.len(),
        msgs.last().map_or(0, |m| m.id),
        live,
        p.done.is_some(),
    )
}

fn tail_chars(s: &str, n: usize) -> String {
    let v: Vec<char> = s.chars().collect();
    let start = v.len().saturating_sub(n);
    let t: String = v[start..].iter().collect();
    t.replace('\n', " ")
}

fn tool_line(tools: &[String]) -> AnyElement {
    div()
        .text_xs()
        .text_color(theme::muted())
        .child(format!("🔧 {}", tools.join(" · ")))
        .into_any_element()
}

fn bubble(role: ChatRole, text: &str, at: Option<i64>) -> AnyElement {
    let (who, color, right) = match role {
        ChatRole::Human => ("あなた", theme::accent(), true),
        ChatRole::Ccc => ("ccc2", theme::dim(), true),
        ChatRole::Assistant => ("claude", theme::ok(), false),
        ChatRole::Tool => ("道具", theme::dim(), false),
    };
    let mut bg = color;
    bg.a = if role == ChatRole::Assistant {
        0.0
    } else {
        0.12
    };
    div()
        .flex()
        .when(right, |d| d.justify_end())
        .child(
            div()
                .max_w(gpui::relative(0.92))
                .flex()
                .flex_col()
                .gap(px(2.))
                .px_2()
                .py_1()
                .rounded_md()
                .bg(bg)
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .text_xs()
                        .child(div().text_color(color).child(who))
                        .when_some(at.filter(|t| *t > 0), |d, t| {
                            d.child(div().text_color(theme::muted()).child(ago(t)))
                        }),
                )
                .child(
                    div()
                        .text_sm()
                        .when(role == ChatRole::Ccc, |d| d.text_color(theme::dim()))
                        .child(text.to_string()),
                ),
        )
        .into_any_element()
}

/// 書いている途中の返答（中継から）。
fn writing_bubble(text: &str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(theme::border())
        .child(
            div()
                .text_xs()
                .text_color(theme::ok())
                .child("claude（書いています…）"),
        )
        .child(div().text_sm().child(format!("{text}▍")))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_changes_with_new_text() {
        let mut p = Preview::default();
        let a = chat_signature(&[], &p);
        p.active.entry(1).or_default().text.push('x');
        assert_ne!(chat_signature(&[], &p), a);
        assert_eq!(tail_chars("あいう\nえお", 4), "う えお");
    }
}
