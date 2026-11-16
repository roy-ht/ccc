//! 左のパネルの「会話」: Main session・Epic Agent とのやり取りを会話として見せる（specs/ccc2/chat.md 3 章）。
//!
//! - 書き終わったものは会話の履歴（transcript から取り込んだ本文）から
//! - 書いている途中のものは API の中継から一文字ずつ
//! - 選択肢や確認が出ているときは、ボタンで答える欄を出す（TUI の選択画面は記録に載らないため。answer.rs）

use super::*;
use crate::ui::markdown::{self, Align, Block, Rich};
use crate::ui::refs::{self, Ref};
use crate::ui::selectable::{CopySelection, SelectAllText, Selection};
use crate::ui::stream::Preview;
use ccc2_board::{Part, SystemKind};
use gpui::{ClipboardItem, CursorStyle, MouseMoveEvent, MouseUpEvent};

/// 書き終わって履歴に取り込まれる前の返答・書いている途中の返答の鍵（履歴の id より後ろに並ぶ）。
const DONE_KEY: i64 = i64::MAX - 1000;
const LIVE_KEY: i64 = i64::MAX - 900;

/// 1 件の発言を分けて描くときの、部分ごとの鍵の幅（発言の鍵は `id * PARTS + 部分の番号`。選ぶ順は鍵の順）。
const PARTS: i64 = 1024;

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
        if switched {
            self.chat_select.clear();
        }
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
            // 選んでいる最中は動かさない（選んだ範囲がずれるため）
            if !self.chat_select.is_dragging() {
                self.chat_scroll.scroll_to_bottom();
            }
            cx.notify();
        }
    }

    /// 会話の欄（TUI の画面の代わりに出す）。
    pub(super) fn chat_view(&self, agent: &str, cx: &mut Context<Self>) -> AnyElement {
        let sel = &self.chat_select;
        sel.begin();
        let known = self.ref_known();
        let known: &dyn Fn(Ref) -> bool = &known;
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
            let key = m.id * PARTS;
            let at = Some(m.created_at);
            match m.role {
                // claude が差し込んだ知らせは「システム」として折りたたむ
                ChatRole::System(kind) => {
                    list = list.child(self.system_fold(sel, known, key, kind, &m.text, at, cx));
                }
                // 人間の文に混ざった補足は、その部分だけを折りたたむ
                ChatRole::Human => {
                    for (i, part) in ccc2_board::split_reminders(&m.text).into_iter().enumerate() {
                        let key = key + (i as i64).min(PARTS - 1);
                        list = list.child(match part {
                            Part::Text(t) => bubble(sel, known, key, m.role, t, at, cx),
                            Part::System(kind, t) => {
                                self.system_fold(sel, known, key, kind, t, at, cx)
                            }
                        });
                    }
                }
                role => list = list.child(bubble(sel, known, key, role, &m.text, at, cx)),
            }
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
            list = list.child(bubble(
                sel,
                known,
                DONE_KEY,
                ChatRole::Assistant,
                text,
                None,
                cx,
            ));
        }
        for (n, l) in self.preview.shown().into_iter().enumerate() {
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
                list = list.child(writing_bubble(sel, known, LIVE_KEY + n as i64, &l.text, cx));
            }
        }
        let notice = self.relay_notice(agent);
        let prefix = if agent == launch::MAIN {
            "main-chat"
        } else {
            "agent-chat"
        };
        let epic_id = agent.strip_prefix("epic-").and_then(|n| n.parse().ok());
        let card = self.prompt_card(agent, epic_id, prefix, cx);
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
                    // 文字をマウスで選んで ⌘C でコピーする（gpui の文字には選ぶ仕組みが無いため自前）
                    .track_focus(&self.chat_focus)
                    .key_context("Selectable")
                    .cursor(CursorStyle::IBeam)
                    .on_action(
                        cx.listener(|this, _: &CopySelection, _, cx| this.copy_chat_selection(cx)),
                    )
                    .on_action(cx.listener(|this, _: &SelectAllText, _, cx| {
                        this.chat_select.select_all();
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseDownEvent, window, cx| {
                            window.focus(&this.chat_focus, cx);
                            this.chat_select.mouse_down(e.position, e.modifiers.shift);
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                        if this.chat_select.mouse_move(e.position) {
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseUpEvent, _, cx| {
                            if let Some(url) = this.chat_select.mouse_up(e.position) {
                                this.follow_link(&url, cx);
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseUpEvent, _, _| {
                            this.chat_select.mouse_up(e.position);
                        }),
                    )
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
            .when_some(card, |d, c| {
                // 選択肢・確認の画面は記録に載らないので、答える欄を会話の下に出す（answer.rs）
                // 長い質問でも会話の欄が潰れないよう高さを抑える。足りないときは枠の中の文だけがスクロールし、
                // 答える操作は枠の下に常に見える（answer.rs の prompt_card）
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .max_h(gpui::relative(0.6))
                        .p_2()
                        .border_t_1()
                        .border_color(theme::warn())
                        .child(c),
                )
            })
            .into_any_element()
    }

    /// claude が差し込んだ知らせ（「システム」）。初めは閉じて種類の見出しだけを出し、押すと中身を開く。
    /// 閉じている間の中身は選べない（⌘A・⌘C の対象にしない）が、「コピー」でいつでも全文を写せる。
    #[allow(clippy::too_many_arguments)]
    fn system_fold(
        &self,
        sel: &Selection,
        known: &dyn Fn(Ref) -> bool,
        key: i64,
        kind: SystemKind,
        text: &str,
        at: Option<i64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.chat_open.contains(&key);
        let head = div()
            .id(SharedString::from(format!("system-fold-{key}")))
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .child(
                div()
                    .text_color(theme::muted())
                    .child(if open { "▾" } else { "▸" }),
            )
            .child(
                div()
                    .text_color(theme::violet())
                    .child(format!("システム: {}", kind.title())),
            )
            .when_some(at.filter(|t| *t > 0), |d, t| {
                d.child(div().text_color(theme::muted()).child(ago(t)))
            })
            // 押しても文字の選択を始めない
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.chat_open.remove(&key) {
                    this.chat_open.insert(key);
                }
                cx.notify();
            }));
        let body = open.then(|| match kind {
            // 要約は Markdown で書かれている
            SystemKind::Summary => markdown_view(sel, known, key, text, cx),
            // タグの並び（XML）は行を崩さずにそのまま出す
            SystemKind::TaskNotice | SystemKind::Reminder => div()
                .font_family(theme::mono())
                .text_size(px(12.))
                .line_height(px(17.))
                .child(sel.text((key, 1), &Rich::plain(text), "\n\n", ""))
                .into_any_element(),
        });
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(head)
                    .child(copy_link(
                        format!("copy-msg-{key}"),
                        "コピー",
                        text.to_string(),
                        cx,
                    )),
            )
            .when_some(body, |d, b| {
                d.child(
                    div()
                        .pt_1()
                        .border_t_1()
                        .border_color(theme::border())
                        .text_sm()
                        .child(b),
                )
            })
            .into_any_element()
    }

    /// 画面確認用: 会話の欄の「システム」の知らせをすべて開く・閉じる。
    pub(super) fn toggle_all_system_folds(&mut self, open: bool, cx: &mut Context<Self>) {
        self.chat_open.clear();
        if open {
            for m in &self.chat_msgs {
                let key = m.id * PARTS;
                match m.role {
                    ChatRole::System(_) => {
                        self.chat_open.insert(key);
                    }
                    ChatRole::Human => {
                        for (i, p) in ccc2_board::split_reminders(&m.text).into_iter().enumerate() {
                            if matches!(p, Part::System(..)) {
                                self.chat_open.insert(key + (i as i64).min(PARTS - 1));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        cx.notify();
    }

    /// 会話の欄で選んでいる文字をクリップボードへ。
    fn copy_chat_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = self.chat_select.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(t));
            self.flash("コピーしました");
            cx.notify();
        }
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

/// 発言の吹き出し。本文は Markdown として整形し、文字はマウスで選べる。
fn bubble(
    sel: &Selection,
    known: &dyn Fn(Ref) -> bool,
    key: i64,
    role: ChatRole,
    text: &str,
    at: Option<i64>,
    cx: &mut Context<BoardApp>,
) -> AnyElement {
    let (who, color, right) = match role {
        ChatRole::Human => ("あなた", theme::accent(), true),
        ChatRole::Ccc => ("ccc2", theme::dim(), true),
        ChatRole::Assistant => ("claude", theme::ok(), false),
        ChatRole::Tool => ("道具", theme::dim(), false),
        ChatRole::System(_) => ("システム", theme::violet(), false),
    };
    let mut bg = color;
    bg.a = if role == ChatRole::Assistant {
        0.0
    } else {
        0.12
    };
    let raw = text.to_string();
    div()
        .flex()
        .when(right, |d| d.justify_end())
        .child(
            div()
                .max_w(gpui::relative(0.92))
                .min_w_0()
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
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .child(div().text_color(color).child(who))
                        .when_some(at.filter(|t| *t > 0), |d, t| {
                            d.child(div().text_color(theme::muted()).child(ago(t)))
                        })
                        .child(copy_link(format!("copy-msg-{key}"), "コピー", raw, cx)),
                )
                .child(
                    div()
                        .text_sm()
                        .when(role == ChatRole::Ccc, |d| d.text_color(theme::dim()))
                        .child(markdown_view(sel, known, key, text, cx)),
                ),
        )
        .into_any_element()
}

/// 書いている途中の返答（中継から）。
fn writing_bubble(
    sel: &Selection,
    known: &dyn Fn(Ref) -> bool,
    key: i64,
    text: &str,
    cx: &mut Context<BoardApp>,
) -> AnyElement {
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
        .child(
            div()
                .text_sm()
                .child(markdown_view(sel, known, key, &format!("{text}▍"), cx)),
        )
        .into_any_element()
}

/// 小さな「コピー」の文字ボタン（押すと `text` をクリップボードへ）。
fn copy_link(id: String, label: &str, text: String, cx: &mut Context<BoardApp>) -> AnyElement {
    div()
        .id(SharedString::from(id))
        .flex_shrink_0()
        .text_xs()
        .text_color(theme::muted())
        .cursor_pointer()
        .hover(|d| d.text_color(theme::accent()))
        .child(label.to_string())
        // 押しても文字の選択を始めない
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            this.flash("コピーしました");
            cx.notify();
        }))
        .into_any_element()
}

/// Markdown の本文を描く。文字のまとまりはすべて `sel` に登録し、選べるようにする。
/// 見出し・コードブロック以外の文では、実在する Epic・Task・レビューなどの番号をリンクにする（ui/refs.rs）。
fn markdown_view(
    sel: &Selection,
    known: &dyn Fn(Ref) -> bool,
    key: i64,
    text: &str,
    cx: &mut Context<BoardApp>,
) -> AnyElement {
    let mut sub: u32 = 0;
    let mut next = || {
        sub += 1;
        (key, sub)
    };
    let mut col = div().flex().flex_col().gap_1().min_w_0();
    for (i, mut b) in markdown::parse(text).into_iter().enumerate() {
        match &mut b {
            Block::Para(r) | Block::Quote(r) | Block::Item { body: r, .. } => {
                refs::linkify(r, known)
            }
            Block::Table { header, rows, .. } => {
                for r in header.iter_mut().chain(rows.iter_mut().flatten()) {
                    refs::linkify(r, known)
                }
            }
            Block::Heading(..) | Block::Code { .. } | Block::Rule => {}
        }
        // 発言と発言の間は空行、同じ発言の中のまとまりは改行でつなぐ
        let sep = if i == 0 { "\n\n" } else { "\n" };
        let el: AnyElement = match b {
            Block::Heading(level, r) => div()
                .mt_1()
                .font_weight(FontWeight::BOLD)
                .text_size(match level {
                    1 => px(17.),
                    2 => px(15.),
                    _ => px(14.),
                })
                .child(sel.text(next(), &r, sep, ""))
                .into_any_element(),
            Block::Para(r) => div()
                .child(sel.text(next(), &r, sep, ""))
                .into_any_element(),
            Block::Item {
                depth,
                marker,
                body,
            } => div()
                .flex()
                .gap_1()
                .pl(px(depth as f32 * 14.))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme::dim())
                        .child(marker.clone()),
                )
                .child(div().flex_1().min_w_0().child(sel.text(
                    next(),
                    &body,
                    sep,
                    &format!("{}{marker} ", "  ".repeat(depth)),
                )))
                .into_any_element(),
            Block::Code { lang, text } => {
                let k = next();
                div()
                    .flex()
                    .flex_col()
                    .rounded_md()
                    .bg(theme::card())
                    .border_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .flex()
                            .px_2()
                            .pt(px(2.))
                            .text_xs()
                            .text_color(theme::muted())
                            .child(lang.clone())
                            .child(div().flex_1())
                            .child(copy_link(
                                format!("copy-code-{}-{}", k.0, k.1),
                                "コピー",
                                text.clone(),
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .px_2()
                            .pb_1()
                            .font_family(theme::mono())
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .child(sel.text(k, &Rich::plain(&text), sep, "")),
                    )
                    .into_any_element()
            }
            Block::Quote(r) => div()
                .pl_2()
                .border_l_2()
                .border_color(theme::border())
                .text_color(theme::dim())
                .child(sel.text(next(), &r, sep, ""))
                .into_any_element(),
            Block::Table {
                aligns,
                header,
                rows,
            } => {
                let mut t = div()
                    .flex()
                    .flex_col()
                    .rounded_md()
                    .border_1()
                    .border_color(theme::border());
                for (ri, row) in std::iter::once(&header).chain(rows.iter()).enumerate() {
                    let mut r = div()
                        .flex()
                        .when(ri > 0, |d| d.border_t_1().border_color(theme::border()))
                        .when(ri == 0, |d| {
                            d.bg(theme::card()).font_weight(FontWeight::BOLD)
                        });
                    for (ci, cell) in row.iter().enumerate() {
                        let csep = match (i, ri, ci) {
                            (_, _, c) if c > 0 => "\t",
                            (0, 0, _) => "\n\n",
                            _ => "\n",
                        };
                        let align = aligns.get(ci).copied().unwrap_or(Align::Left);
                        r = r.child(
                            // flex にすると文字が折り返さないので、寄せは文字の寄せで行う
                            div()
                                .flex_1()
                                .min_w_0()
                                .px_1()
                                .py(px(2.))
                                .when(ci > 0, |d| d.border_l_1().border_color(theme::border()))
                                .text_align(match align {
                                    Align::Left => gpui::TextAlign::Left,
                                    Align::Center => gpui::TextAlign::Center,
                                    Align::Right => gpui::TextAlign::Right,
                                })
                                .child(sel.text(next(), cell, csep, "")),
                        );
                    }
                    t = t.child(r);
                }
                t.into_any_element()
            }
            Block::Rule => div()
                .my_1()
                .h(px(1.))
                .bg(theme::border())
                .into_any_element(),
        };
        col = col.child(el);
    }
    col.into_any_element()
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
