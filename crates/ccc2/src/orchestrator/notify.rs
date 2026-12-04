//! 送信待ちの配達と、Main session への知らせ。

use super::*;

impl Orchestrator {
    pub(super) fn deliver_outbox(&mut self, c: &Client) {
        let Ok(items) = self.board.pending_outbox() else {
            return;
        };
        // 人間が止めた宛先には送らない（解くまで保留。stop.rs）
        let held: HashSet<String> = self
            .board
            .held_agents()
            .map(|h| h.into_keys().collect())
            .unwrap_or_default();
        let ready = |target: &str| {
            self.agent(target)
                .is_some_and(|a| a.live && a.status.as_ref().is_some_and(|s| s.state != "blocked"))
        };
        let now_up = deliverable(items, &held, &ready, send_grace_ms(&self.account), now_ms());
        let mut busy: HashSet<String> = HashSet::new();
        for item in now_up {
            if busy.contains(&item.target) {
                continue; // 宛先ごとに順番を守る（前のものが送れなかったら、後ろも送らない）
            }
            // 送る前に押さえる（画面の取り消し・直しと同時になっても、どちらか一方だけが通る）
            match self.board.outbox_claim(item.id) {
                Ok(true) => {}
                Ok(false) => continue, // 取り消された・直された
                Err(e) => {
                    self.log(format!("送信待ちを押さえられません: {e}"));
                    busy.insert(item.target.clone());
                    continue;
                }
            }
            // 人間が TUI で打っている最中なら待たずに断られる（送信待ちに残し、次の巡回で送る）。
            // 待つ send だと、人間の下書きの間（最大 3 分）このスレッドが止まる
            match c.send_unless_typing(&item.target, &item.text) {
                Ok(_) => {
                    self.check(self.board.outbox_sent(item.id));
                    if item.target == launch::MAIN {
                        self.main_input_sent(&item.text);
                    }
                }
                Err(e) => {
                    self.check(self.board.outbox_unclaim(item.id));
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
        // 人間の入力が送信待ち（猶予の間）にある間は知らせを送らない。人間の入力を先に渡す
        // （猶予は短いので、知らせは長くは待たない。docs/ccc2-correct-input.md）
        if self
            .board
            .pending_outbox()
            .is_ok_and(|o| o.iter().any(|i| i.target == launch::MAIN && i.human))
        {
            return;
        }
        let Ok(pending) = self.board.pending_main_notifications() else {
            return;
        };
        if pending.is_empty() {
            return;
        }
        // 知らせは Project ごとに 1 通。今の入力と同じ Project の分はいつでも送り、ほかの Project の分は
        // Main が答え終わってから送る（返事に別の Project の知らせが割り込まないように。specs/ccc2/threads.md 4 章）
        let idle = main
            .status
            .as_ref()
            .is_some_and(|s| s.state == "idle" || s.state == "done");
        let groups = notification_groups(&self.board, &pending);
        let turn = self.board.main_turn_project();
        let free = self.main_turn.settled(idle);
        let Some(group) = groups
            .iter()
            .find(|(p, _)| *p == turn)
            .or_else(|| free.then(|| groups.first()).flatten())
        else {
            return;
        };
        self.last_main_notify = Some(Instant::now());
        let text = compose_notification(&self.board, &group.1);
        // 人間が Main の TUI で打っている最中なら断られ、次の機会に送る（deliver_outbox と同じ）
        match c.send_unless_typing(launch::MAIN, &text) {
            Ok(_) => {
                let ids: Vec<i64> = group.1.iter().map(|m| m.id).collect();
                self.check(self.board.mark_main_notified(&ids));
                self.main_input_sent(&text);
            }
            Err(e) => {
                if e.kind == "io" {
                    self.drop_client(&e.to_string());
                }
            }
        }
    }

    /// Main session に入力を届けた: 札を覚え、答え終わるのを待ち始める。
    pub(super) fn main_input_sent(&mut self, text: &str) {
        self.check(self.board.note_main_input(text));
        self.main_turn = MainTurn::started();
    }
}

/// 今送ってよい送信待ち（古い順）。宛先ごとに順番を守り、送れないもの（止めている・起動していない・確認待ち・
/// 人間の入力の猶予の間）があれば、同じ宛先のそれより後ろは送らない。
/// 続けて送った人間の入力は、前の入力の猶予が過ぎるまで後ろも待つ（順番を入れ替えない。docs/ccc2-correct-input.md）
pub(super) fn deliverable(
    items: Vec<OutboxItem>,
    held: &HashSet<String>,
    ready: &dyn Fn(&str) -> bool,
    grace_ms: i64,
    now: i64,
) -> Vec<OutboxItem> {
    let mut blocked: HashSet<String> = held.clone();
    let mut out = vec![];
    for item in items {
        if blocked.contains(&item.target) {
            continue;
        }
        if !ready(&item.target) || crate::correction::in_grace(&item, grace_ms, now) {
            blocked.insert(item.target.clone());
            continue;
        }
        out.push(item);
    }
    out
}

/// Main session が入力に答え終わったか（ほかの Project の知らせを送ってよいか）。
#[derive(Debug, Default)]
pub(super) struct MainTurn {
    /// 最後に入力を届けた時刻（届けていなければ None）
    sent: Option<Instant>,
    /// 届けた後に、作業中（待機中でない）の状態を見たか
    seen_busy: bool,
}

/// 入力を届けた後、作業中の状態が見えないまま待機中と見なすまでの時間（届けた直後はまだ待機中のことがあるため）。
const TURN_START_GRACE: Duration = Duration::from_secs(20);

impl MainTurn {
    pub(super) fn started() -> MainTurn {
        MainTurn {
            sent: Some(Instant::now()),
            seen_busy: false,
        }
    }

    /// 今の状態（待機中か）を見て、答え終わったかを返す。
    pub(super) fn settled(&mut self, idle: bool) -> bool {
        if !idle {
            self.seen_busy = true;
            return false;
        }
        match self.sent {
            None => true,
            Some(at) => self.seen_busy || at.elapsed() >= TURN_START_GRACE,
        }
    }
}

/// 知らせを話題の Project ごとに分ける（最初に出た順。Project の決まらないものは None のまとまり）。
pub fn notification_groups(board: &Board, msgs: &[Message]) -> Vec<(Option<String>, Vec<Message>)> {
    let mut out: Vec<(Option<String>, Vec<Message>)> = vec![];
    for m in msgs {
        let p = board.message_project(m);
        match out.iter_mut().find(|(q, _)| *q == p) {
            Some((_, v)) => v.push(m.clone()),
            None => out.push((p, vec![m.clone()])),
        }
    }
    out
}

/// Main session への知らせの本文。
/// 全部の知らせが同じ Project のものなら、頭に札（`[Project: web]`）を付ける（会話の欄でその Project に入る）。
pub fn compose_notification(board: &Board, msgs: &[Message]) -> String {
    let projects: Vec<Option<String>> = msgs.iter().map(|m| board.message_project(m)).collect();
    let tag = match projects.first() {
        Some(Some(p)) if projects.iter().all(|q| q.as_deref() == Some(p.as_str())) => {
            format!("{} ", ccc2_board::topic::tag(p))
        }
        _ => String::new(),
    };
    let mut out = format!("[ccc] {tag}Task Board からの知らせ（{} 件）", msgs.len());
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
        // 相談・質問・レビュー依頼は答えるのに本文が要るので、長すぎるときだけ切る
        let full = full_body(m);
        let line = match (m.kind, epic.as_ref()) {
            // ccc2 が書いたマージの結果（Change をマージした・すでに入っていた）。完了の報告ではないので本文を入れる
            (MessageKind::Report, Some(_)) if is_merge_result(m) => {
                format!("- {tl}の成果のマージ: {full}")
            }
            (MessageKind::Report, Some(t)) => {
                // 本文は入れない（Main は確かめるときに epic_get で読む）。数だけ添える
                let (met, all_c) = board
                    .list_criteria(t.id)
                    .map(|c| (c.iter().filter(|x| x.settled()).count(), c.len()))
                    .unwrap_or_default();
                let (done, all_t) = board
                    .list_tasks(t.id)
                    .map(|v| (v.iter().filter(|x| x.state.is_closed()).count(), v.len()))
                    .unwrap_or_default();
                format!(
                    "- {tl}の完了の報告（完了条件 {met}/{all_c}・Task {done}/{all_t} 済み）→ epic_get({}, view=review) で確かめて、よければ epic_close で閉じてください",
                    t.id
                )
            }
            _ => compose_line(board, m, &tl, &body, &full, epic.is_some()),
        };
        out.push('\n');
        out.push_str(&line);
    }
    out
}

/// ccc2 が書いた、Change のマージの結果か（Epic Agent の完了の報告と同じ種類 report で残る）。
fn is_merge_result(m: &Message) -> bool {
    m.author == "ccc"
        && m.reference
            .as_deref()
            .is_some_and(|r| r.starts_with("change:"))
}

/// 相談・質問・レビュー依頼に入れる本文の上限（文字数）。超えたら切って epic_get を案内する
pub(super) const FULL_BODY_LIMIT: usize = 2000;

/// 本文を 1 行にし、上限を超えたときだけ切って全文の場所を案内する。
fn full_body(m: &Message) -> String {
    let flat = m.body.replace('\n', " ");
    if flat.chars().count() <= FULL_BODY_LIMIT {
        return flat;
    }
    let head: String = flat.chars().take(FULL_BODY_LIMIT).collect();
    let place = match m.epic_id {
        Some(id) => format!("epic_get({id}) のやり取り msg #{}", m.id),
        None => format!("やり取り msg #{}", m.id),
    };
    format!("{head}…（長いので切りました。全文は {place} で）")
}

/// 完了の報告のほかの種類の 1 行。
fn compose_line(
    board: &Board,
    m: &Message,
    tl: &str,
    body: &str,
    full: &str,
    has_epic: bool,
) -> String {
    match m.kind {
        MessageKind::Failure if has_epic => format!("- {tl}が失敗: {body}"),
        MessageKind::Ask => format!(
            "- 相談 msg #{}（{tl}）: {full} → answer({}, …) で答えてください",
            m.id, m.id
        ),
        MessageKind::Question => format!(
            "- 人間からの質問 msg #{}（対象 {}）: {full} → 対象を調べて answer({}, …) で答えてください",
            m.id,
            reference_label(board, m.reference.as_deref()),
            m.id
        ),
        MessageKind::Decision => format!("- 要判断（{tl}）: {body}"),
        MessageKind::Review => format!(
            "- {tl}から人間へのレビュー依頼: {full} → 人間に伝えてください（画面にリンクと結果を返すボタンが出ています）。人間がここで結果を言ったら review_resolve で返します"
        ),
        MessageKind::Judgment if has_epic => format!("- 人間の判断（{tl}）: {body}"),
        _ => format!("- {body}"),
    }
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
