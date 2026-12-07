//! 人間が作業中のエージェントを途中で止める（Claude Code の Esc と同じ働き）。
//!
//! - 作業中・確認待ちなら Esc を送り（`terminal.interrupt`）、止まるまで少し待つ。会話と Epic は終わらせない
//! - 止めた宛先は Task Board に覚えておき（`hold_agent`）、解くまで送信待ちを送らない。
//!   Main session なら Task Board からの知らせも送らない（止めた直後に次の指示や知らせが届いて、
//!   エージェントがそのまま動き出さないようにする）
//! - 人間が入力欄から次の指示を送る・「止めた状態を解く」を押す・エージェントを起動し直すと解く
//! - 裏で動いている作業（バックグラウンドの shell・サブエージェント）は止めない（Esc と同じ）
//! - 止めたこと・解いたことは、Epic Agent なら Epic のやり取りに、Main session なら最近の動きに残す

use super::*;
use crate::msg::human_msg;

/// 止める前の状態から、Esc を送るか。作業中・確認待ちだけに送る。
/// 入力待ちの Claude Code に Esc を送ると、入力欄が消える・2 回続くと会話の巻き戻しの画面が開くので送らない
pub fn should_send_esc(state: Option<&str>) -> bool {
    matches!(state, Some("working") | Some("blocked"))
}

/// やり取りに残す、止めた記録の文。
pub fn stop_record(who: &str, sent_esc: bool, outcome: Option<&str>, pending: usize) -> String {
    let mut s = if sent_esc {
        let how = match outcome {
            Some("stopped") => "止まりました",
            Some("still_working") => {
                "Esc を送りましたが、まだ作業中と報告されています（もう一度止めるか、TUI の画面で確かめてください）"
            }
            Some("exited") => "エージェントが終了しました",
            Some(_) => "止まったかは確かめられませんでした",
            None => "Esc を送れませんでした",
        };
        format!("人間が {who} の作業を途中で止めました（Esc）。{how}。")
    } else {
        format!("人間が {who} を止めました（作業中ではなかったので Esc は送っていません）。")
    };
    s.push_str(
        "会話と Epic は続いています。人間が次の指示を送るか「止めた状態を解く」を押すまで、",
    );
    if pending > 0 {
        s.push_str(&format!(
            "送信待ちの指示 {pending} 件を送らずに保留します。"
        ));
    } else {
        s.push_str("送信待ちの指示を送らずに保留します。");
    }
    s.push_str("裏で動いている作業（バックグラウンドの shell など）は止めていません。");
    s
}

/// 訂正を送った記録の文（最近の動きに残す）。
pub fn correct_record(sent_esc: bool, outcome: Option<&str>) -> String {
    let how = match (sent_esc, outcome) {
        (false, _) => "作業中ではなかったので、止めずに送ります",
        (true, Some("stopped")) => "返事を作っている途中だったので、Esc で止めてから送ります",
        (true, Some("still_working")) => {
            "Esc を送りましたが、まだ作業中と報告されています。訂正はそのまま送ります（Main は次の区切りで読みます）"
        }
        (true, Some("exited")) => "Main session が終了しました。起動し直した後に送ります",
        (true, Some(_)) => {
            "Esc を送りましたが、止まったかは確かめられませんでした。訂正はそのまま送ります"
        }
        (true, None) => "Esc を送れませんでした。訂正はそのまま送ります",
    };
    format!("人間が Main session に渡した入力を訂正しました。{how}。")
}

/// 止めたエージェントの呼び名（記録の文に使う）。
pub fn agent_label(agent: &str) -> String {
    match launch::epic_id_of_agent(agent) {
        Some(_) => "Epic Agent".into(),
        None if agent == launch::MAIN => "Main session".into(),
        None => agent.to_string(),
    }
}

impl Orchestrator {
    pub(super) fn stop_agent(&mut self, agent: &str) {
        let state = self
            .agent(agent)
            .and_then(|a| a.status.map(|s| s.state))
            .filter(|_| self.agent(agent).is_some_and(|a| a.live));
        let sent_esc = should_send_esc(state.as_deref());
        let mut outcome = None;
        if sent_esc && let Some(c) = self.connect() {
            match c.interrupt(agent) {
                Ok(v) => outcome = v["outcome"].as_str().map(str::to_string),
                Err(e) => self.log(format!("{agent} を止められません: {e}")),
            }
            self.screens.request(agent);
        }
        self.check(self.board.hold_agent(agent));
        let pending = pending_for(&self.board, agent);
        let text = stop_record(&agent_label(agent), sent_esc, outcome.as_deref(), pending);
        self.record_stop(agent, &text);
        self.log(format!("{agent} を止めました"));
    }

    /// 渡した入力の訂正を送る。Main が作業中・確認待ちなら先に Esc で今の返事を止める（止めた状態にはしない）。
    /// 訂正の文は人間の入力として送信待ちに入れる（猶予の間は、さらに取り消して入力欄に戻せる）。
    /// Esc は送信待ちに入れる前に送り終えるので、猶予が 0 でも訂正が止める前に渡ることはない
    pub(super) fn correct_main(&mut self, original: &str, tag: Option<&str>, new_text: &str) {
        let agent = launch::MAIN;
        let state = self
            .agent(agent)
            .filter(|a| a.live)
            .and_then(|a| a.status.map(|s| s.state));
        let sent_esc = should_send_esc(state.as_deref());
        let mut outcome = None;
        if sent_esc && let Some(c) = self.connect() {
            match c.interrupt(agent) {
                Ok(v) => outcome = v["outcome"].as_str().map(str::to_string),
                Err(e) => self.log(format!("{agent} を止められません: {e}")),
            }
            self.screens.request(agent);
        }
        // 止めたときは、止める前の道具が済んでいることがあると添える（docs/ccc2-correct-input.md 5 章）
        let text = crate::correction::compose(original, tag, new_text, sent_esc);
        self.check(self.board.enqueue_human(agent, &text).map(|_| ()));
        self.record_stop(agent, &correct_record(sent_esc, outcome.as_deref()));
        self.log("Main session への入力の訂正を送信待ちに入れました");
    }

    /// 止めた状態を解く（起動し直したとき）。
    pub(super) fn release_agent(&mut self, agent: &str, why: &str) {
        self.check(release(&self.board, agent, why));
    }

    fn record_stop(&mut self, agent: &str, text: &str) {
        self.check(record(&self.board, agent, text));
    }
}

/// 止めた状態を解き、そのことを記録する（止めていなければ何もしない）。解いたら true。
/// `why` は「人間が次の指示を送った」のような理由。画面（GUI）からも使う
pub fn release(
    board: &Board,
    agent: &str,
    why: &str,
) -> std::result::Result<bool, ccc2_board::Error> {
    if !board.release_agent(agent)? {
        return Ok(false);
    }
    let pending = pending_for(board, agent);
    record(
        board,
        agent,
        &release_record(&agent_label(agent), why, pending),
    )?;
    Ok(true)
}

/// 解いた記録の文。
pub fn release_record(who: &str, why: &str, pending: usize) -> String {
    let mut s = format!("{why}ので、{who} を止めた状態を解きました。");
    if pending > 0 {
        s.push_str(&format!("保留していた指示 {pending} 件を順に送ります。"));
    }
    s
}

/// まだ送っていない指示を取り消し、そのことを記録する。取り消したらその中身。
pub fn cancel(
    board: &Board,
    id: i64,
) -> std::result::Result<Option<OutboxItem>, ccc2_board::Error> {
    let Some(item) = board.outbox_cancel(id)? else {
        return Ok(None);
    };
    record(
        board,
        &item.target,
        &format!(
            "人間が、{} にまだ送っていなかった指示を取り消しました: {}",
            agent_label(&item.target),
            ccc2_board::text::flatten(&item.text, 200)
        ),
    )?;
    Ok(Some(item))
}

/// その宛先の送信待ちの数。
fn pending_for(board: &Board, agent: &str) -> usize {
    board
        .pending_outbox()
        .map(|o| o.iter().filter(|i| i.target == agent).count())
        .unwrap_or(0)
}

/// Epic Agent なら Epic のやり取りに、Main session なら最近の動き（Epic なし）に残す。
fn record(board: &Board, agent: &str, text: &str) -> std::result::Result<(), ccc2_board::Error> {
    board.add_message(&human_msg(
        launch::epic_id_of_agent(agent),
        MessageKind::Judgment,
        text,
    ))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esc_is_sent_only_while_working_or_asking() {
        assert!(should_send_esc(Some("working")));
        assert!(should_send_esc(Some("blocked")));
        assert!(!should_send_esc(Some("idle")));
        assert!(!should_send_esc(Some("done")));
        assert!(!should_send_esc(None));
    }

    #[test]
    fn the_record_says_what_happened() {
        let s = stop_record("Epic Agent", true, Some("stopped"), 2);
        assert!(s.contains("途中で止めました（Esc）。止まりました"), "{s}");
        assert!(s.contains("送信待ちの指示 2 件を送らずに保留します"), "{s}");
        assert!(s.contains("裏で動いている作業"), "{s}");
        let s = stop_record("Main session", false, None, 0);
        assert!(s.contains("Esc は送っていません"), "{s}");
        assert!(stop_record("x", true, Some("still_working"), 0).contains("まだ作業中"));
        assert_eq!(agent_label("epic-12"), "Epic Agent");
        assert_eq!(agent_label(launch::MAIN), "Main session");
        assert_eq!(
            release_record("Epic Agent", "人間が次の指示を送った", 1),
            "人間が次の指示を送ったので、Epic Agent を止めた状態を解きました。保留していた指示 1 件を順に送ります。"
        );
    }

    #[test]
    fn the_correct_record_says_whether_it_stopped() {
        assert!(correct_record(false, None).contains("止めずに送ります"));
        assert!(correct_record(true, Some("stopped")).contains("Esc で止めてから送ります"));
        assert!(correct_record(true, None).contains("Esc を送れませんでした"));
    }

    /// 止めた記録・解いた記録・取り消しの記録は、Epic Agent なら Epic のやり取りに残る
    #[test]
    fn release_and_cancel_are_recorded() {
        let b = Board::open_in_memory().unwrap();
        let e = b
            .create_epic(&NewEpic {
                cwd: "/w".into(),
                ..NewEpic::new("t", "g")
            })
            .unwrap();
        let agent = e.agent_name();
        assert!(
            !release(&b, &agent, "x").unwrap(),
            "止めていなければ何もしない"
        );
        b.hold_agent(&agent).unwrap();
        let id = b.enqueue(&agent, "やっぱりやめて").unwrap();
        b.enqueue(&agent, "続けて").unwrap();
        assert_eq!(cancel(&b, id).unwrap().unwrap().text, "やっぱりやめて");
        assert!(cancel(&b, id).unwrap().is_none());
        assert!(release(&b, &agent, "人間が次の指示を送った").unwrap());
        assert!(b.held_agents().unwrap().is_empty());
        let bodies: Vec<String> = b
            .messages_for_epic(e.id)
            .unwrap()
            .into_iter()
            .map(|m| m.body)
            .collect();
        assert!(
            bodies
                .iter()
                .any(|t| t.contains("取り消しました: やっぱりやめて")),
            "{bodies:?}"
        );
        assert!(
            bodies.iter().any(|t| t.contains("保留していた指示 1 件")),
            "{bodies:?}"
        );
        // Main session は Epic なしで残す
        b.hold_agent(launch::MAIN).unwrap();
        assert!(release(&b, launch::MAIN, "y").unwrap());
        assert!(b.recent_messages(5).unwrap()[0].epic_id.is_none());
    }
}
