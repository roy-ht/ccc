//! 実行基盤への接続と、端末の出来事（作成・状態報告・終了）の反映。

use super::alerts::Alerter;
use super::*;

/// 実行基盤とやり取りの形が合わないときの案内（docs/ccc2-app-restart.md 3 章）。
pub(crate) const RUNTIME_MISMATCH_HINT: &str = "実行基盤は前のバージョンの ccc2 で起動したものです。動いているエージェントの区切りを待って「ccc2 と動いているエージェントをすべて終了」を選び、開き直してください";

impl Orchestrator {
    pub(super) fn connect(&mut self) -> Option<Arc<Client>> {
        if let Some(c) = &self.client {
            return Some(c.clone());
        }
        if !due(&mut self.last_connect_try, Duration::from_secs(3)) {
            return None;
        }
        // 前のバージョンの ccc2 が起動した実行基盤（アプリだけを入れ替えたとき）とは、やり取りの形を確かめてからつなぐ
        // 同梱の ccc2-runtime と違うビルドの core なら、先に入れ替える（runtime_build.rs）
        let started = self.runtime.ensure_started().and_then(|c| {
            let (c, _) = self.refresh_runtime(c)?;
            c.check_compat()
                .map_err(|e| format!("{e}。{RUNTIME_MISMATCH_HINT}"))?;
            Ok(c)
        });
        match started {
            Ok(c) => {
                let c = Arc::new(c);
                self.client = Some(c.clone());
                self.shared().runtime = RtState::Ready;
                self.spawn_events();
                self.resync();
                Some(c)
            }
            Err(e) => {
                let mut s = self.shared();
                if s.runtime != RtState::Error(e.clone()) {
                    s.log(format!("実行基盤: {e}"));
                }
                s.runtime = RtState::Error(e);
                None
            }
        }
    }

    pub(super) fn spawn_events(&self) {
        let socket = self.runtime.socket();
        let tx = self.tx.clone();
        let epoch = self.events_epoch;
        std::thread::Builder::new()
            .name("ccc2-events".into())
            .spawn(move || match EventStream::subscribe(&socket) {
                Ok((mut ev, _snap)) => loop {
                    match ev.next_event() {
                        Ok(e) => {
                            if tx.send(Cmd::Rt(Box::new(e))).is_err() {
                                return;
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(Cmd::RtDisconnected(epoch, e.to_string()));
                            return;
                        }
                    }
                },
                Err(e) => {
                    let _ = tx.send(Cmd::RtDisconnected(epoch, e.to_string()));
                }
            })
            .ok();
    }

    /// 端末の一覧を読み直して、名前と状態をそろえる（つないだとき・出来事を取りこぼしたとき）。
    /// 知っていたエージェントの状態が変わっていれば、出来事で受けたときと同じ判断（on_status・ログインの終了）を
    /// やり直す。取りこぼした間に確認待ちになった・終わったことを Epic に反映するため（docs/ccc2-runtime-missed.md）。
    pub(super) fn resync(&mut self) {
        let Some(c) = self.client.clone() else { return };
        match c.list() {
            Ok(list) => {
                let changes = {
                    // 持っている間に self.names なども書くので、フィールドを直接開く
                    let mut s = self.shared.lock().unwrap();
                    apply_list(
                        &mut s.agents,
                        &mut self.names,
                        &mut self.screen_prompts,
                        list,
                    )
                };
                if !changes.status.is_empty() || !changes.ended.is_empty() {
                    let mut names: Vec<&str> =
                        changes.status.iter().map(|(n, _)| n.as_str()).collect();
                    for (n, _) in &changes.ended {
                        if !names.contains(&n.as_str()) {
                            names.push(n);
                        }
                    }
                    self.log(format!(
                        "取り直した状態を反映しました（変わったもの: {}）",
                        names.join("・")
                    ));
                }
                for (name, status) in changes.status {
                    self.on_status(&name, status.as_ref());
                }
                for (name, exit) in changes.ended {
                    if name == launch::LOGIN {
                        self.on_login_finished(exit.and_then(|e| e.code));
                    }
                }
            }
            Err(e) => {
                self.log(format!("一覧を読めません: {e}"));
                self.drop_client(&e.to_string());
            }
        }
    }

    pub(super) fn drop_client(&mut self, why: &str) {
        if self.client.take().is_some() {
            let mut s = self.shared();
            s.runtime = RtState::Error(format!("実行基盤との接続が切れました: {why}"));
            s.log("実行基盤との接続が切れました。再接続します");
        }
    }

    pub(super) fn on_event(&mut self, e: Event) {
        match e {
            Event::Created { terminal, info } => {
                if let Some(name) = info.name.clone() {
                    self.names.insert(terminal, name.clone());
                    let mut s = self.shared();
                    apply_info(s.agents.entry(name).or_default(), &info);
                }
            }
            Event::Removed { terminal } => {
                if let Some(name) = self.names.get(&terminal).cloned() {
                    let mut s = self.shared();
                    if let Some(a) = s.agents.get_mut(&name)
                        && a.address == terminal
                    {
                        a.live = false;
                    }
                }
            }
            Event::Status { terminal, status } => {
                let Some(name) = self.names.get(&terminal).cloned() else {
                    return;
                };
                {
                    let mut s = self.shared();
                    let a = s.agents.entry(name.clone()).or_default();
                    if a.address != terminal && !a.address.is_empty() {
                        return; // 古い端末の報告
                    }
                    a.status = status.clone();
                }
                // claude が状態を報告したら、画面の確認から作った「確認待ち」はその報告に任せる
                self.screen_prompts.remove(&name);
                self.on_status(&name, status.as_ref());
            }
            Event::Finished {
                terminal,
                exit_code,
                reason,
            } => {
                let Some(name) = self.names.get(&terminal).cloned() else {
                    return;
                };
                let current = {
                    let mut s = self.shared();
                    match s.agents.get_mut(&name) {
                        Some(a) if a.address == terminal => {
                            a.live = false;
                            a.status = None;
                            a.exit = Some(AgentExit {
                                code: exit_code,
                                reason: reason.clone(),
                            });
                            s.log(format!(
                                "{name} が終了しました（{:?} {:?}）",
                                exit_code, reason
                            ));
                            true
                        }
                        _ => false,
                    }
                };
                if current && name == launch::LOGIN {
                    self.on_login_finished(exit_code);
                }
            }
            Event::Missed => {
                self.log("実行基盤の出来事を取りこぼしたため、状態を取り直します");
                self.resync();
            }
            Event::Heartbeat | Event::Other { .. } => {}
        }
    }

    /// 状態報告を Epic に反映する。
    pub(super) fn on_status(&mut self, name: &str, status: Option<&Status>) {
        // 手が止まったら、認証エラーで止まっていないか画面を確かめる
        if status.is_some_and(|s| s.state == "working") {
            self.awaiting_work.remove(name);
        } else if name != launch::LOGIN
            && name != crate::account_ws::keeper::TERMINAL
            && status.is_some()
            && !self.awaiting_work.contains(name)
        {
            self.auth_scan.insert(name.to_string());
        }
        if name == launch::MAIN {
            self.alert_main_status(status);
        }
        let Some(epic_id) = launch::epic_id_of_agent(name) else {
            return;
        };
        // self.alerter() は self 全体を借りるので、使う所だけを分けて借りる
        let alerter = Alerter {
            board: &self.board,
            account_id: &self.account.id,
            account_label: self.account.label(),
            hide_titles: self.account.level == ccc2_board::Level::S,
        };
        let r = epic_status(
            &self.board,
            &alerter,
            &mut self.blocked_epics,
            epic_id,
            status,
        );
        self.check(r);
    }

    /// 状態の報告が無い・入力待ちのエージェントの画面を確かめ、Claude Code の確認で止まっていないかを見る。
    /// - 作業ディレクトリを信頼するかの確認: ccc2 が渡した作業ディレクトリなので答える
    /// - そのほかの確認（--add-dir の信頼など）: claude は状態を報告しないので、「確認待ち」の状態の報告を
    ///   ccc2 が作り、権限の確認と同じ道（on_status）で人間と Main session に知らせ、画面にも出す
    /// - 確認が消えたら、元の状態に戻す（claude が状態を報告したら、その報告に任せる）
    pub(super) fn scan_prompts(&mut self, c: &Client) {
        let candidates: Vec<(String, Duration)> = {
            let s = self.shared();
            s.agents
                .iter()
                .filter(|(n, a)| {
                    a.live
                        && n.as_str() != launch::LOGIN
                        && n.as_str() != crate::account_ws::keeper::TERMINAL
                })
                .filter_map(|(n, a)| {
                    let every = match a.status.as_ref() {
                        None => Duration::from_secs(2),
                        Some(st) if st.kind.as_deref() == Some(SCREEN_PROMPT_KIND) => {
                            Duration::from_secs(2)
                        }
                        // 入力待ちの間に出る確認も拾う（作業中・claude が報告した確認待ちは見ない）
                        Some(st) if st.state == "idle" || st.state == "done" => {
                            Duration::from_secs(10)
                        }
                        Some(_) => return None,
                    };
                    Some((n.clone(), every))
                })
                .collect()
        };
        for (name, every) in candidates {
            if self
                .trust_checked
                .get(&name)
                .is_some_and(|t| t.elapsed() < every)
            {
                continue;
            }
            self.trust_checked.insert(name.clone(), Instant::now());
            let Ok(screen) = c.read(&name, 0) else {
                continue;
            };
            match screen_prompt(&screen) {
                Some(ScreenPrompt::Trust) => {
                    // 既定の選択肢は「No, exit」なので、下に移してから確定する
                    let _ = c.keys(&name, &["down", "enter"]);
                    self.log(format!("{name}: 作業ディレクトリを信頼済みにしました"));
                }
                Some(ScreenPrompt::Waiting(what)) => self.mark_screen_prompt(&name, what),
                None => self.clear_screen_prompt(&name),
            }
        }
    }

    /// 画面の確認で止まっているエージェントを「確認待ち」にする（はじめて見つけたときだけ知らせる）。
    fn mark_screen_prompt(&mut self, name: &str, what: String) {
        let status = Status {
            state: "blocked".into(),
            kind: Some(SCREEN_PROMPT_KIND.into()),
            msg: Some(what.clone()),
            app: None,
        };
        let first = !self.screen_prompts.contains_key(name);
        let prev = {
            let mut s = self.shared();
            let Some(a) = s.agents.get_mut(name) else {
                return;
            };
            // 端末の一覧を読み直すと消えるので、見つけるたびに付け直す
            let prev = a.status.replace(status.clone());
            prev.filter(|st| st.kind.as_deref() != Some(SCREEN_PROMPT_KIND))
        };
        if first {
            self.screen_prompts.insert(name.to_string(), prev);
            self.log(format!(
                "{name}: Claude Code の確認で止まっています（{what}）"
            ));
            self.on_status(name, Some(&status));
        }
    }

    /// 画面から確認が消えたら、「確認待ち」を外して元の状態に戻す。
    fn clear_screen_prompt(&mut self, name: &str) {
        let Some(prev) = self.screen_prompts.remove(name) else {
            return;
        };
        {
            let mut s = self.shared();
            if let Some(a) = s.agents.get_mut(name)
                && a.status
                    .as_ref()
                    .is_some_and(|st| st.kind.as_deref() == Some(SCREEN_PROMPT_KIND))
            {
                a.status = prev.clone();
            }
        }
        self.on_status(name, prev.as_ref());
    }
}

/// Epic Agent の状態の報告を Epic に反映する（Task Board と通知の台帳だけを使う。テストのため切り離す）。
/// - 確認待ちになったら: Epic を要判断にし、人間に知らせ（通知の台帳）、やり取りに残す（参照 `prompt:<Epic>`。
///   Main の会話の欄に出る）。Main session を起こすのは、画面から見つけた確認だけ
/// - 確認待ちでなくなったら: 要判断にした Epic を実行中に戻す
/// - ログインのエラーの印（blocked・kind=auth）は確認待ちとみなさない（認証の扱いに任せる）
pub(super) fn epic_status(
    board: &Board,
    alerter: &Alerter<'_>,
    blocked_epics: &mut HashSet<i64>,
    epic_id: i64,
    status: Option<&Status>,
) -> Result<(), ccc2_board::Error> {
    let Ok(epic) = board.get_epic(epic_id) else {
        return Ok(());
    };
    let state = status.map(|s| s.state.as_str()).unwrap_or("");
    // ログインのエラー（403 · Please run /login）で回を終えた印（kind=auth）は確認の画面ではない。
    // 要判断にせず、認証の扱い（login.rs の scan_auth: 一時的な 403 は促し直し、続けば認証切れ）に任せる
    let login_error = crate::prompt::is_login_error(status.and_then(|s| s.kind.as_deref()));
    if state == "blocked" && !login_error {
        if epic.state == EpicState::Running {
            let kind = status.and_then(|s| s.kind.as_deref());
            let what = status
                .and_then(|s| s.msg.clone())
                .unwrap_or_else(|| kind.map(str::to_string).unwrap_or_else(|| "確認".into()));
            board.set_epic_state(epic_id, EpicState::NeedsDecision)?;
            let question = kind == Some("question");
            alerter.raise(
                format!("blocked:{epic_id}:{}", now_ms()),
                if question {
                    ccc2_board::NotifyEvent::Question
                } else {
                    ccc2_board::NotifyEvent::Permission
                },
                &alerter.epic_subject(epic_id),
                false,
            );
            let body = if question {
                format!("質問への答えを待っています: {what}")
            } else if kind == Some(SCREEN_PROMPT_KIND) {
                format!(
                    "Claude Code の確認の画面で止まっています（状態の報告が無いため、ccc2 が画面から見つけました。Epic Agent の画面を開いて答えてください）: {what}"
                )
            } else {
                format!("権限の確認で止まっています: {what}")
            };
            // 画面から見つけた確認は、人間が画面を開くまで気づけないので Main session にも知らせる。
            // どの確認も参照 `prompt:<Epic>` を付け、Main の会話の欄に表示する（Main のモデルは起こさない。
            // 権限の確認・質問には Main は答えられないため。ui/app/epic_prompts.rs）
            let screen = kind == Some(SCREEN_PROMPT_KIND);
            board.add_message(
                &ccc_msg(Some(epic_id), MessageKind::Decision, body)
                    .reference(ccc2_board::prompt_reference(epic_id))
                    .notify(screen),
            )?;
            blocked_epics.insert(epic_id);
        }
    } else if blocked_epics.remove(&epic_id) && epic.state == EpicState::NeedsDecision {
        board.set_epic_state(epic_id, EpicState::Running)?;
    }
    Ok(())
}

/// 取り直し（`apply_list`）で変わったこと。出来事で受けたときと同じ判断をやり直すのに使う。
#[derive(Debug, Default, PartialEq)]
pub(super) struct Resynced {
    /// 状態の報告が変わったエージェントと、今の状態
    pub status: Vec<(String, Option<Status>)>,
    /// 動いていたのに終わっていたエージェントと、終わり方
    pub ended: Vec<(String, Option<AgentExit>)>,
}

/// 端末の一覧（`terminal.list`）を、持っているエージェントの見え方に当てる（テストのため切り離す）。
/// - 知っていた（前に端末の番地を持っていた）エージェントだけ、変わったものを返す。ccc2 を開いた直後の
///   最初の読み込みでは、すでにある状態を新しい変化として扱わない
/// - 画面の確認から作った「確認待ち」（`screen_prompts`）は、一覧の状態が確認の前のままなら残す
///   （一覧には載らないため）。claude が新しく報告していれば、その報告に任せる（`Event::Status` と同じ）
pub(super) fn apply_list(
    agents: &mut HashMap<String, AgentView>,
    names: &mut HashMap<String, String>,
    screen_prompts: &mut HashMap<String, Option<Status>>,
    list: Vec<TerminalInfo>,
) -> Resynced {
    let mut out = Resynced::default();
    let mut seen = HashSet::new();
    for t in list {
        let Some(name) = t.name.clone() else { continue };
        names.insert(t.address.clone(), name.clone());
        // 同じ名前の古い（終わった）端末で上書きしない
        if !t.is_live()
            && agents
                .get(&name)
                .is_some_and(|a| a.live && a.address != t.address)
        {
            continue;
        }
        seen.insert(name.clone());
        let a = agents.entry(name.clone()).or_default();
        let known = !a.address.is_empty();
        let same = a.address == t.address;
        let (was_live, was_status) = (a.live, a.status.clone());
        apply_info(a, &t);
        if let Some(prev) = screen_prompts.get(&name) {
            if a.live && same && a.status == *prev {
                a.status = was_status.clone();
            } else {
                screen_prompts.remove(&name);
            }
        }
        if !known {
            continue;
        }
        if a.status != was_status {
            out.status.push((name.clone(), a.status.clone()));
        }
        if was_live && !a.live {
            out.ended.push((name, a.exit.clone()));
        }
    }
    for (name, a) in agents.iter_mut() {
        if !seen.contains(name) && a.live {
            // 一覧から消えた（実行基盤が忘れた）端末。終わり方は分からない
            a.live = false;
            screen_prompts.remove(name);
            if a.status.take().is_some() {
                out.status.push((name.clone(), None));
            }
            a.exit = Some(AgentExit::default());
            out.ended.push((name.clone(), a.exit.clone()));
        }
    }
    out.status.sort_by(|a, b| a.0.cmp(&b.0));
    out.ended.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// エージェントの端末の終わり方の分類（実行基盤の `finished` の reason から）。
/// `RuntimeGone` なら、動いていた Epic を 1 回だけ自動で起こし直す（`settle_gone_epic`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentEnd {
    /// プログラムが自分で終わった（`exited`）
    Exited,
    /// 実行基盤の terminal.kill で止められた（`killed`）
    Killed,
    /// 実行基盤ごと無くなった・止まった（`holder_lost`・`stopped_by_restart`・`server_stop`・`host_shutdown`）。
    /// エージェントの不具合ではない
    RuntimeGone,
    /// 理由が分からない（一覧から消えた・理由が無い・知らない理由）
    Unknown,
}

impl AgentEnd {
    pub fn of(exit: Option<&AgentExit>) -> AgentEnd {
        match exit.and_then(|e| e.reason.as_deref()) {
            Some("exited" | "signaled") => AgentEnd::Exited,
            Some("killed") => AgentEnd::Killed,
            Some("holder_lost" | "stopped_by_restart" | "server_stop" | "host_shutdown") => {
                AgentEnd::RuntimeGone
            }
            _ => AgentEnd::Unknown,
        }
    }
}

/// Epic Agent が報告をせずに終わったときの、失敗の理由の文（Epic の「失敗」のやり取りに書き、失敗の理由になる）。
pub(super) fn agent_end_failure(exit: Option<&AgentExit>) -> String {
    let reason = exit.and_then(|e| e.reason.as_deref());
    let code = exit
        .and_then(|e| e.code)
        .map(|c| format!("・終了コード {c}"))
        .unwrap_or_default();
    match AgentEnd::of(exit) {
        AgentEnd::Exited => format!(
            "Epic Agent が報告をせずに終了しました（エージェントだけが終了。実行基盤は動いています。理由 {}{code}）。",
            reason.unwrap_or("exited")
        ),
        AgentEnd::Killed => format!(
            "Epic Agent が報告をせずに止められました（実行基盤で端末が止められました。理由 killed{code}）。"
        ),
        AgentEnd::RuntimeGone => format!(
            "実行基盤ごと止まったため、Epic Agent が報告をせずに終了しました（{}）。エージェントの不具合ではありません。やり直すと続けられます。",
            runtime_gone_detail(exit)
        ),
        AgentEnd::Unknown => match reason {
            Some(r) => format!("Epic Agent が報告をせずに終了しました（理由 {r}{code}）。"),
            None => {
                "Epic Agent が報告をせずに終了しました（終了の理由は分かりません）。".to_string()
            }
        },
    }
}

/// 実行基盤ごと止まったときの、止まり方の説明（「…。理由 holder_lost」）。
fn runtime_gone_detail(exit: Option<&AgentExit>) -> String {
    let reason = exit.and_then(|e| e.reason.as_deref());
    let what = match reason {
        Some("holder_lost") => "エージェントを動かすプロセス（holder）が無くなった",
        Some("stopped_by_restart") => {
            "実行基盤が起動し直したときに、動かしていたものが無くなっていた"
        }
        Some("server_stop") => "実行基盤が止められた",
        _ => "機械が終了した",
    };
    format!("{what}。理由 {}", reason.unwrap_or("-"))
}

/// 報告をせずに Epic Agent が終わった Epic をどうしたか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GoneOutcome {
    /// 実行基盤ごと止まったので、待機に戻して自動で起こし直す（本文は Epic の記録と Main への知らせ）
    AutoResumed(String),
    /// 完了を報告した（確認待ちの）Epic なので、確認待ちのまま残した（本文は Epic の記録と Main への知らせ）
    KeptReported(String),
    /// 今までどおり失敗にした（本文は失敗の理由）
    Failed(String),
}

/// 動いていた Epic の Epic Agent が報告をせずに終わったときの扱い（`watch_epics` から呼ぶ）。
/// 実行基盤ごと止まった（`AgentEnd::RuntimeGone`）なら、まだ自動で起こし直しておらず、作業ディレクトリが
/// 残っているときに限り、待機に戻して同じ会話で起こし直す（起動は `start_ready_epics` が、同時に動かせる数と
/// 優先度を守って行う）。そのことを Epic の記録に残し、Main session に答えの要らない知らせとして渡す。
/// 確認待ち（完了を報告した）の Epic は、実行基盤ごと止まっても確認待ちのまま残す。
/// それ以外（エージェントだけが終了・止められた・不明・2 回目・作業ディレクトリが無い）は今までどおり失敗にする。
/// docs/ccc2-runtime-missed.md 6 章。
pub(super) fn settle_gone_epic(
    board: &Board,
    epic: &Epic,
    exit: Option<&AgentExit>,
) -> Result<GoneOutcome, String> {
    let mut why = agent_end_failure(exit);
    if AgentEnd::of(exit) == AgentEnd::RuntimeGone && epic.state == EpicState::Reported {
        // 完了を報告した Epic は、失敗にせず確認待ちのまま残す。Epic Agent の名前を外し、Main が閉じるか、
        // epic_instruct などで続けるとき（`Board::resume_reported`）に待機に戻して起こし直す
        let body = format!(
            "実行基盤ごと止まったため（{}）、Epic Agent が終了しました。完了は報告済みなので、確認待ちのまま残します。閉じるか、epic_instruct で続けてください（続けるときは ccc2 が Epic Agent を同じ会話で起こし直します）。",
            runtime_gone_detail(exit)
        );
        board
            .set_epic_agent(epic.id, None)
            .map_err(|e| e.to_string())?;
        board
            .add_quiet_message(
                &ccc_msg(Some(epic.id), MessageKind::System, body.clone()).notify(true),
            )
            .map_err(|e| e.to_string())?;
        return Ok(GoneOutcome::KeptReported(body));
    }
    if AgentEnd::of(exit) == AgentEnd::RuntimeGone {
        let detail = runtime_gone_detail(exit);
        match board.auto_resume_epic(epic.id, &detail) {
            Ok(_) => {
                let body = format!(
                    "実行基盤ごと止まったため（{detail}）、Epic Agent を同じ会話で自動で起こし直します（自動の起こし直しは {} 回だけ。次に止まったときは失敗にします）。同時に動かせる数を超えていれば、優先度の順に待ちます。答えは要りません。",
                    ccc2_board::AUTO_RESUME_LIMIT
                );
                board
                    .add_quiet_message(
                        &ccc_msg(Some(epic.id), MessageKind::System, body.clone()).notify(true),
                    )
                    .map_err(|e| e.to_string())?;
                return Ok(GoneOutcome::AutoResumed(body));
            }
            Err(e) => why.push_str(&format!("（自動では起こし直しません: {e}）")),
        }
    }
    board
        .set_epic_state(epic.id, EpicState::Failed)
        .map_err(|e| e.to_string())?;
    board
        .add_message(&ccc_msg(Some(epic.id), MessageKind::Failure, why.clone()).notify(true))
        .map_err(|e| e.to_string())?;
    Ok(GoneOutcome::Failed(why))
}
