//! 送信待ちの配達と、Main session への知らせ。

use super::*;

impl Orchestrator {
    pub(super) fn deliver_outbox(&mut self, c: &Client) {
        let Ok(items) = self.board.pending_outbox() else {
            return;
        };
        // 人間が止めた宛先には送らない（解くまで保留。stop.rs）
        let mut busy: HashSet<String> = self
            .board
            .held_agents()
            .map(|h| h.into_keys().collect())
            .unwrap_or_default();
        for item in items {
            if busy.contains(&item.target) {
                continue; // 宛先ごとに順番を守る
            }
            let agent = self.agent(&item.target);
            let ready = agent
                .as_ref()
                .is_some_and(|a| a.live && a.status.as_ref().is_some_and(|s| s.state != "blocked"));
            if !ready {
                busy.insert(item.target.clone());
                continue;
            }
            // 人間が TUI で打っている最中なら待たずに断られる（送信待ちに残し、次の巡回で送る）。
            // 待つ send だと、人間の下書きの間（最大 3 分）このスレッドが止まる
            match c.send_unless_typing(&item.target, &item.text) {
                Ok(_) => {
                    self.check(self.board.outbox_sent(item.id));
                }
                Err(e) => {
                    busy.insert(item.target.clone());
                    if !matches!(e.kind.as_str(), "blocked" | "person_typing") {
                        self.check(self.board.outbox_failed(item.id, &e.to_string()));
                    }
                    if e.kind == "io" {
                        self.drop_client(&e.to_string());
                        return;
                    }
                }
            }
        }
    }

    pub(super) fn notify_main(&mut self, c: &Client) {
        if self
            .last_main_notify
            .is_some_and(|t| t.elapsed() < NOTIFY_INTERVAL)
        {
            return;
        }
        let Some(main) = self.agent(launch::MAIN) else {
            return;
        };
        let ready = main.live && main.status.as_ref().is_some_and(|s| s.state != "blocked");
        // 人間が止めている間は知らせない（知らせで Main が動き出さないように。stop.rs）
        let held = self
            .board
            .held_agents()
            .is_ok_and(|h| h.contains_key(launch::MAIN));
        if !ready || held {
            return;
        }
        let Ok(pending) = self.board.pending_main_notifications() else {
            return;
        };
        if pending.is_empty() {
            return;
        }
        self.last_main_notify = Some(Instant::now());
        let text = compose_notification(&self.board, &pending);
        // 人間が Main の TUI で打っている最中なら断られ、次の機会に送る（deliver_outbox と同じ）
        match c.send_unless_typing(launch::MAIN, &text) {
            Ok(_) => {
                let ids: Vec<i64> = pending.iter().map(|m| m.id).collect();
                self.check(self.board.mark_main_notified(&ids));
            }
            Err(e) => {
                if e.kind == "io" {
                    self.drop_client(&e.to_string());
                }
            }
        }
    }
}

/// Main session への知らせの本文。
pub fn compose_notification(board: &Board, msgs: &[Message]) -> String {
    let mut out = format!("[ccc] Task Board からの知らせ（{} 件）", msgs.len());
    for m in msgs {
        let epic = m.epic_id.and_then(|id| board.get_epic(id).ok());
        let tl = epic
            .as_ref()
            .map(|t| {
                let p = t
                    .project_id
                    .and_then(|p| board.get_project(p).ok())
                    .map(|p| format!("{} の ", p.name))
                    .unwrap_or_default();
                format!("{p}Epic #{}「{}」", t.id, t.title)
            })
            .unwrap_or_default();
        let body = ccc2_board::text::flatten(&m.body, 300);
        let line = match m.kind {
            MessageKind::Report if epic.is_some() => format!(
                "- {tl}の完了の報告: {body} → 成果を確認し、よければ epic_close で閉じてください"
            ),
            MessageKind::Failure if epic.is_some() => format!("- {tl}が失敗: {body}"),
            MessageKind::Ask => format!(
                "- 相談 msg #{}（{tl}）: {body} → answer({}, …) で答えてください",
                m.id, m.id
            ),
            MessageKind::Question => format!(
                "- 人間からの質問 msg #{}（対象 {}）: {body} → 対象を調べて answer({}, …) で答えてください",
                m.id,
                reference_label(board, m.reference.as_deref()),
                m.id
            ),
            MessageKind::Decision => format!("- 要判断（{tl}）: {body}"),
            MessageKind::Review => format!(
                "- {tl}から人間へのレビュー依頼: {body} → 人間に伝えてください（画面にリンクと結果を返すボタンが出ています）。人間がここで結果を言ったら review_resolve で返します"
            ),
            MessageKind::Judgment if epic.is_some() => format!("- 人間の判断（{tl}）: {body}"),
            _ => format!("- {body}"),
        };
        out.push('\n');
        out.push_str(&line);
    }
    out
}

/// 質問の対象（`epic:3` / `project:2` など）を、Main session が読みやすい形にする。
pub(super) fn reference_label(board: &Board, r: Option<&str>) -> String {
    let Some(r) = r else {
        return "全体".into();
    };
    if let Some(id) = r.strip_prefix("project:").and_then(|x| x.parse().ok())
        && let Ok(p) = board.get_project(id)
    {
        return format!("Project {}（{}）", p.name, p.location());
    }
    if let Some(id) = r.strip_prefix("epic:").and_then(|x| x.parse::<i64>().ok())
        && let Ok(t) = board.get_epic(id)
        && let Some(p) = t.project_id.and_then(|p| board.get_project(p).ok())
    {
        return format!("{} の epic:{id}", p.name);
    }
    if let Some((e, n)) = r.strip_prefix("task:").and_then(Board::parse_task_ref)
        && let Ok(t) = board.get_task(e, n)
    {
        let p = board
            .get_epic(e)
            .ok()
            .and_then(|x| x.project_id)
            .and_then(|p| board.get_project(p).ok())
            .map(|p| format!("{} の ", p.name))
            .unwrap_or_default();
        return format!("{p}Task {}「{}」", t.label(), t.title);
    }
    r.to_string()
}
