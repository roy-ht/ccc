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
        let now = now_ms();
        let ready = |target: &str| {
            self.agent(target)
                .is_some_and(|a| a.live && takes_input(a.status.as_ref()))
        };
        let now_up = deliverable(items, &held, &ready, send_grace_ms(&self.account), now);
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
                    self.late_delivered(&item, now);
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

    /// Epic Agent への送信待ちが `LATE_DELIVERY_MS` 過ぎても届いていなければ、理由を添えて Epic のやり取りに書き、
    /// Main session に知らせる（1 つの入力につき 1 回）。人間が止めている宛先は、止めた人間が分かっているので知らせない。
    /// `paused`: ccc2 が送ること自体を止めている理由（実行基盤につながっていない・認証が切れているなど）。
    pub(super) fn notice_late(&mut self, paused: Option<&str>) {
        if !due(&mut self.last_late_check, Duration::from_secs(5)) {
            return;
        }
        // 届ける見込みのある Epic（動いている・待機中・起動し直す予定がある）あてだけを知らせる。
        // 終わった Epic あての送信待ちは、ここで先に捨てる（実行基盤につながっていないときも）
        self.drop_finished_outbox();
        let Ok(items) = self.board.pending_outbox() else {
            return;
        };
        let held: HashSet<String> = self
            .board
            .held_agents()
            .map(|h| h.into_keys().collect())
            .unwrap_or_default();
        let now = now_ms();
        let late: Vec<OutboxItem> = late_items(&items, &held, now)
            .into_iter()
            .cloned()
            .collect();
        for item in late {
            // 知らせた印は送信待ちの行に残す（起動し直しても同じ入力を 2 回知らせない）。
            // 先に印を付け、付けられなかった（その間に送った・取り消した・印があった）ものは知らせない
            match self.board.outbox_late_noticed(item.id) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => {
                    self.log(format!("送信待ちに知らせた印を付けられません: {e}"));
                    continue;
                }
            }
            let Some(epic_id) = launch::epic_id_of_agent(&item.target) else {
                continue;
            };
            let why = match paused {
                Some(p) => p.to_string(),
                None => late_reason(
                    self.agent(&item.target).as_ref(),
                    item.last_error.as_deref(),
                ),
            };
            let text = format!(
                "Epic Agent（{}）への入力が、送信待ちに入れてから {} たっても届いていません（{why}）。届けられるようになり次第送ります。急ぐなら、人間に Epic Agent の画面を見てもらってください: 「{}」",
                item.target,
                crate::auth_retry::human(Duration::from_millis(
                    (now - item.created_at).max(0) as u64
                )),
                ccc2_board::text::flatten(&item.text, 80)
            );
            self.log(format!("{}: {text}", item.target));
            self.post(ccc_msg(Some(epic_id), MessageKind::System, text).notify(true));
        }
    }

    /// 遅れを知らせた入力が届いたら、記録に残す（Main には知らせない）。
    fn late_delivered(&mut self, item: &OutboxItem, now: i64) {
        if item.late_noticed_at.is_none() {
            return;
        }
        if let Some(epic_id) = launch::epic_id_of_agent(&item.target) {
            let text = format!(
                "遅れていた Epic Agent（{}）への入力を届けました（送信待ちに入れてから {}）。",
                item.target,
                crate::auth_retry::human(Duration::from_millis(
                    (now - item.created_at).max(0) as u64
                ))
            );
            self.post(ccc_msg(Some(epic_id), MessageKind::System, text));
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
        let ready = main.live && takes_input(main.status.as_ref());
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
        let Some(group) = pick_notifications(&groups, turn.as_ref(), free, !idle, now_ms()) else {
            return;
        };
        self.last_main_notify = Some(Instant::now());
        let text = compose_notification(&self.board, &group);
        // 人間が Main の TUI で打っている最中なら断られ、次の機会に送る（deliver_outbox と同じ）
        match c.send_unless_typing(launch::MAIN, &text) {
            Ok(_) => {
                let ids: Vec<i64> = group.iter().map(|m| m.id).collect();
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

/// 入力を受け付けられる状態か（状態の報告がまだ無い・確認の画面で止まっているときは受け付けない）。
/// ただしログインのエラーで回を終えた印（blocked・kind=auth）は確認の画面ではなく、入力欄はふだんどおり使えるので
/// 受け付ける（403 で止まったエージェントに、自動の促しと epic_instruct を届けるため。`prompt::is_login_error`）。
pub(super) fn takes_input(status: Option<&Status>) -> bool {
    status.is_some_and(|s| s.state != "blocked" || crate::prompt::is_login_error(s.kind.as_deref()))
}

/// 送信待ちが届かないまま、Main session に「届いていない」と知らせるまでの時間（ミリ秒）。
pub(super) const LATE_DELIVERY_MS: i64 = 120_000;

/// 遅れを知らせる送信待ち: Epic Agent 宛てで、`LATE_DELIVERY_MS` 過ぎても届いておらず、まだ知らせていないもの。
/// 人間が止めている宛先は除く。
pub(super) fn late_items<'a>(
    items: &'a [OutboxItem],
    held: &HashSet<String>,
    now: i64,
) -> Vec<&'a OutboxItem> {
    items
        .iter()
        .filter(|i| launch::epic_id_of_agent(&i.target).is_some())
        .filter(|i| !held.contains(&i.target) && i.late_noticed_at.is_none())
        .filter(|i| now - i.created_at >= LATE_DELIVERY_MS)
        .collect()
}

/// 送信待ちが届かない理由（エージェントの今の見え方と、最後に送れなかったときのエラーから）。
pub(super) fn late_reason(agent: Option<&AgentView>, last_error: Option<&str>) -> String {
    let Some(a) = agent.filter(|a| a.live) else {
        return "Epic Agent の端末が動いていません".into();
    };
    let Some(s) = a.status.as_ref() else {
        return "Epic Agent がまだ状態を報告していません（起動の途中など）".into();
    };
    if !takes_input(Some(s)) {
        let what = s
            .msg
            .as_deref()
            .filter(|m| !m.is_empty())
            .or(s.kind.as_deref())
            .unwrap_or("確認");
        return if s.kind.as_deref() == Some(SCREEN_PROMPT_KIND) {
            format!("Claude Code の確認の画面で止まっています: {what}")
        } else {
            format!("確認の画面で止まっていて、入力を受け付けていません: {what}")
        };
    }
    match last_error {
        Some(e) => format!("送れませんでした: {e}"),
        None => "人間が Epic Agent の画面で入力している途中か、前の入力の猶予の間です".into(),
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

/// 答えの要らない知らせだけのまとまりを、Main session を起こしてでも渡す件数（溜まりすぎの上限）。
pub(super) const QUIET_MAX_COUNT: usize = 10;
/// 答えの要らない知らせだけのまとまりを、Main session を起こしてでも渡すまでの時間（一番古いものから。ミリ秒）。
pub(super) const QUIET_MAX_AGE_MS: i64 = 6 * 60 * 60 * 1000;

/// まとまりを今すぐ渡すべきか: 答えの要る知らせが 1 つでもあるか、答えの要らない知らせが溜まりすぎたか
/// （件数が `QUIET_MAX_COUNT` 以上か、一番古いものから `QUIET_MAX_AGE_MS` 過ぎた）。
pub(super) fn group_due(msgs: &[Message], now: i64) -> bool {
    msgs.iter().any(|m| !m.is_quiet())
        || msgs.len() >= QUIET_MAX_COUNT
        || msgs
            .iter()
            .map(|m| m.created_at)
            .min()
            .is_some_and(|t| now - t >= QUIET_MAX_AGE_MS)
}

/// Main session に今渡す知らせ（Project ごとのまとまりから選ぶ。渡さないなら None）。
/// - 今の入力と同じ Project のまとまりは、すぐ渡すべきもの（`group_due`）ならいつでも渡す。
///   Main が動いている（`busy`）間は、答えの要らない知らせだけでも添えて渡す（起こすことにならないため）。
/// - 札の無い入力で Main が動いている間は、答えの要らない知らせだけのまとまりを Project をまたいでまとめて添える。
/// - ほかの Project のまとまりは、Main が答え終わってから（`free`）、すぐ渡すべきものだけを渡す。
///   答えの要らない知らせだけのまとまりは、次の入力（人間の発言・答えの要る知らせ）まで待つ（Epic #222 の A4）。
pub(super) fn pick_notifications(
    groups: &[(Option<String>, Vec<Message>)],
    turn: Option<&String>,
    free: bool,
    busy: bool,
    now: i64,
) -> Option<Vec<Message>> {
    if let Some((_, g)) = groups.iter().find(|(p, _)| p.as_ref() == turn)
        && (busy || group_due(g, now))
    {
        return Some(g.clone());
    }
    if busy && turn.is_none() {
        let quiet: Vec<Message> = groups
            .iter()
            .filter(|(_, g)| !group_due(g, now))
            .flat_map(|(_, g)| g.iter().cloned())
            .collect();
        if !quiet.is_empty() {
            return Some(quiet);
        }
    }
    if free {
        return groups
            .iter()
            .find(|(_, g)| group_due(g, now))
            .map(|(_, g)| g.clone());
    }
    None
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
