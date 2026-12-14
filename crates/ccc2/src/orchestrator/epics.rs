//! Main session と Epic Agent の起動・見張り・片付け（worktree・成果の積み上げ）。

use super::*;

impl Orchestrator {
    /// 終わった Epic の worktree の後始末（5 秒ごと）。
    /// - 完了した Epic: エージェントが止まったら、取り残されたファイルが無ければ worktree を消す。
    ///   残っていれば消さずに知らせる（生成物が意図しない場所に出ていることがあるため）
    /// - 片付けを頼まれた Epic （Main session の worktree_cleanup・画面のボタン）: 残っていても消す
    pub(super) fn tidy_worktrees(&mut self) {
        if !due(&mut self.last_tidy, Duration::from_secs(5)) {
            return;
        }
        let Ok(epics) = self.board.list_epics() else {
            return;
        };
        // Epic Agent が頼んだ区切りの Change
        for t in epics
            .iter()
            .filter(|t| !t.state.is_finished() && t.checkpoint_request.is_some())
        {
            let Some(title) = self.board.take_checkpoint_request(t.id).ok().flatten() else {
                continue;
            };
            // 記録だけ（マージした・止まったときに、マージの順番待ちが知らせる）
            let (body, notify) = match stack::checkpoint_change(&self.board, t, &title) {
                Ok(m) => {
                    self.shared().stack_rev += 1;
                    (m, false)
                }
                Err(e) => (format!("区切りの Change を積めませんでした: {e}"), false),
            };
            self.log(format!("Epic #{}: {body}", t.id));
            self.post(ccc_msg(Some(t.id), MessageKind::System, body).notify(notify));
        }
        // 他の人の PR のレビュー用の Epic: 閉じたら（Epic Agent が止まってから）残りがあっても worktree を消し、
        // 取り込んだ ref も消す。Change は作らない（specs/ccc2/github-pr-review-others.md 7 章）
        let reviews: std::collections::HashSet<i64> = self
            .board
            .pr_review_targets()
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                if r.state != ccc2_board::FetchState::Cleaned
                    && let Some(t) = epics.iter().find(|e| e.id == r.epic_id)
                    && t.state.is_finished()
                    && !self.agent(&t.agent_name()).is_some_and(|a| a.live)
                {
                    let body = match stack::finish_review_epic(&self.board, t) {
                        Ok(done) if done.is_empty() => None,
                        Ok(done) => Some(format!(
                            "レビュー用の Epic の片付け: {}（Change は作っていません）",
                            done.join("・")
                        )),
                        Err(e) => Some(format!("レビュー用の Epic を片付けられません: {e}")),
                    };
                    self.check(self.board.set_worktree_done(t.id, true));
                    if let Some(b) = body {
                        self.post(ccc_msg(Some(t.id), MessageKind::System, b));
                    }
                }
                r.epic_id
            })
            .collect();
        for t in epics
            .iter()
            .filter(|t| t.state.is_finished() && t.workdir.is_some() && !reviews.contains(&t.id))
        {
            let asked = t.cleanup_requested;
            let done = t.worktree_done;
            let live = self.agent(&t.agent_name()).is_some_and(|a| a.live);
            if live || (!asked && (done || t.state != EpicState::Done)) {
                continue;
            }
            if asked {
                self.check(self.board.set_cleanup_requested(t.id, false));
            }
            let project = t.project_id.and_then(|id| self.board.get_project(id).ok());
            let cleanup = project
                .as_ref()
                .map(|p| p.cleanup.clone())
                .unwrap_or_default();
            let body = match stack::finish_worktree(t, &cleanup, asked) {
                Ok(stack::Finished::Nested(paths)) => {
                    // 中の worktree を見回りで片付けてから、また試す（片付け済みの印は付けない）
                    if self.nested_waiting.insert(t.id) {
                        self.stray_wanted = true;
                        let list: Vec<String> =
                            paths.iter().map(|p| p.display().to_string()).collect();
                        self.post(ccc_msg(
                            Some(t.id),
                            MessageKind::System,
                            format!(
                                "worktree の中に別の worktree（サブエージェントのものなど）があるので、先にそれを調べて片付けます: {}",
                                list.join(", ")
                            ),
                        ));
                    }
                    continue;
                }
                Ok(stack::Finished::NoWorktree) => None,
                Ok(stack::Finished::Removed) => Some((
                    false,
                    format!(
                        "worktree を片付けました（ブランチ {} と Change は残っています）",
                        t.branch.as_deref().unwrap_or("-")
                    ),
                )),
                Ok(stack::Finished::Cleaned(files)) => Some((
                    false,
                    format!(
                        "worktree を片付けました。残っていた {} 件はすべて Project の「片付けで消してよいもの」に当たるので消しました: {}（ブランチ {} と Change は残っています）",
                        files.len(),
                        files_summary(&files),
                        t.branch.as_deref().unwrap_or("-")
                    ),
                )),
                Ok(stack::Finished::Kept { files, cleanable }) => {
                    self.raise(
                        format!("worktree:{}", t.id),
                        ccc2_board::NotifyEvent::WorktreeKept,
                        &self.epic_subject(t.id),
                        false,
                    );
                    Some((true, kept_notice(t, project.as_ref(), &files, &cleanable)))
                }
                Err(e) => Some((false, format!("worktree を片付けられません: {e}"))),
            };
            self.nested_waiting.remove(&t.id);
            // Epic の後始末のたびに、ccc2 の外の worktree（サブエージェントのものなど）も見回る
            self.stray_wanted = true;
            self.check(self.board.set_worktree_done(t.id, true));
            if let Some((notify, body)) = body {
                self.post(ccc_msg(Some(t.id), MessageKind::System, body).notify(notify));
            }
        }
        self.patrol_strays();
    }

    /// 基準のブランチをまだ決めていない Epic（作られた直後・前からある Epic）について決めて覚える。
    /// 作られた直後の Epic は、本体の今のブランチ（人間が指定していればそれ）を基準のブランチにする。
    pub(super) fn settle_base_branches(&mut self) {
        let Ok(epics) = self.board.list_epics() else {
            return;
        };
        let todo: Vec<&Epic> = epics
            .iter()
            .filter(|e| {
                e.known_base_branch().is_none()
                    && e.machine.is_none()
                    && !self.base_tried.contains(&e.id)
            })
            .collect();
        // 他の人の PR のレビュー用の Epic には当て先が無い（どこにもマージしない）
        let reviews: std::collections::HashSet<i64> = self
            .board
            .pr_review_targets()
            .unwrap_or_default()
            .iter()
            .map(|r| r.epic_id)
            .collect();
        let todo: Vec<&Epic> = todo
            .into_iter()
            .filter(|e| !reviews.contains(&e.id))
            .collect();
        for e in todo {
            match stack::epic_base_branch(&self.board, e) {
                Ok(b) => self.log(format!("Epic #{}: 基準のブランチを {b} にしました", e.id)),
                Err(_) => {
                    // git で管理していない Project など（worktree を作らないので基準のブランチは要らない）
                    self.base_tried.insert(e.id);
                }
            }
        }
    }

    /// ccc2 の外の worktree と、取り込みが済んだ Epic のブランチを見回る
    /// （起動のとき・1 時間ごと・Epic の後始末のあと・Main session に消すよう頼まれたとき）。
    /// 大きさを測る・消すのに時間がかかるので、別のスレッドで行う。
    fn patrol_strays(&mut self) {
        use std::sync::atomic::Ordering;
        if self.stray_busy.load(Ordering::SeqCst) {
            return;
        }
        let asked = self
            .board
            .stray_removal_requests()
            .is_ok_and(|r| !r.is_empty());
        let wanted = std::mem::take(&mut self.stray_wanted);
        if !(asked || wanted || due(&mut self.last_stray_patrol, Duration::from_secs(3600))) {
            return;
        }
        self.last_stray_patrol = Some(Instant::now());
        let live: std::collections::HashSet<String> = self
            .shared()
            .agents
            .iter()
            .filter(|(_, a)| a.live)
            .map(|(n, _)| n.clone())
            .collect();
        let paths = self.paths.clone();
        let busy = self.stray_busy.clone();
        let shared = self.shared.clone();
        busy.store(true, Ordering::SeqCst);
        std::thread::spawn(move || {
            match open_board(&paths) {
                Ok(board) => {
                    let out = crate::strays::patrol(&board, &paths, &live);
                    crate::strays::record(&board, &out);
                    // 取り込みが済んだ Epic のブランチと worktree の自動の片付けも、同じ時に見回る
                    let out =
                        crate::branch_cleanup::patrol(&board, &paths, &live, ccc2_board::now_ms());
                    crate::branch_cleanup::record(&board, &out);
                    if !out.errors.is_empty() || !out.removed.is_empty() {
                        let mut s = shared.lock().unwrap();
                        for r in &out.removed {
                            s.log(format!(
                                "ブランチ {} を片付けました（{}）",
                                r.branch, r.head
                            ));
                        }
                        for e in &out.errors {
                            s.log(format!("ブランチの片付け: {e}"));
                        }
                    }
                }
                Err(e) => shared
                    .lock()
                    .unwrap()
                    .log(format!("ccc2 の外の worktree を見回れません: {e}")),
            }
            busy.store(false, Ordering::SeqCst);
        });
    }

    pub(super) fn ensure_main(&mut self, c: &Client) {
        if self.agent(launch::MAIN).is_some_and(|a| a.live) {
            return;
        }
        if !due(&mut self.main_started_at, Duration::from_secs(15)) {
            return;
        }
        let cwd = launch::main_cwd(&self.account, &self.paths);
        if self.prepare(&cwd, &[], None).is_err() {
            return;
        }
        // 終わった同名の端末が残っていると名前が使えないので消す
        let _ = c.rm(launch::MAIN);
        // 起動の直前に会話を取り込み、決まりごと・短期の記憶・直近の会話を渡す
        self.last_ingest = None;
        self.ingest_chat();
        let mem = launch::MainMemory::load(&self.board, self.chat.as_ref());
        self.rules_seen = Some(RulesSeen::launched(&mem.common, &mem.rules));
        match launch::check_secrets(&self.account)
            .and_then(|()| {
                launch::main_session(&self.account, &self.paths, &mem).map_err(|e| e.to_string())
            })
            .and_then(|req| c.run(&req).map_err(|e| e.to_string()))
        {
            Ok(info) => {
                self.check(self.board.start_run(launch::MAIN, None).map(|_| ()));
                self.names.insert(info.address.clone(), launch::MAIN.into());
                let mut s = self.shared();
                apply_info(s.agents.entry(launch::MAIN.into()).or_default(), &info);
                s.log("Main session を起動しました");
                drop(s);
                self.release_agent(launch::MAIN, "Main session を起動し直した");
            }
            Err(e) => self.log(format!("Main session を起動できません: {e}")),
        }
    }

    pub(super) fn start_ready_epics(&mut self, c: &Client) {
        let Ok(ready) = self.board.ready_epics() else {
            return;
        };
        if ready.is_empty() {
            return;
        }
        let all = self.board.list_epics().unwrap_or_default();
        let (remote, start) = start_order(ready, &all, self.account.max_workers);
        // リモートの Project の Epic は、リモートでの実行を作るまで待機のままにする（知らせは 1 回だけ）
        for epic in remote {
            if epic.remote_notified {
                continue;
            }
            self.check(self.board.set_remote_notified(epic.id));
            self.post(ccc_msg(
                Some(epic.id),
                MessageKind::System,
                format!(
                    "接続先 {} での実行はまだ対応していないため、待機のままにします。",
                    epic.machine.as_deref().unwrap_or("")
                ),
            ));
        }
        for epic in start {
            if let Err(e) = self.start_epic(c, epic.clone()) {
                self.check(self.board.set_epic_state(epic.id, EpicState::Failed));
                // 起動に失敗しても同じ名前の Epic Agent が動いていれば、その名前を記録して見張りの対象にする
                // （記録しないと、動いているのに「失敗」のまま見張られず、閉じても成果が積まれない）
                if c.get(&epic.agent_name()).is_ok_and(|t| t.is_live()) {
                    self.check(self.board.set_epic_agent(epic.id, Some(&epic.agent_name())));
                }
                self.post(
                    ccc_msg(
                        Some(epic.id),
                        MessageKind::Failure,
                        format!("Epic Agent を起動できませんでした: {e}"),
                    )
                    .notify(true),
                );
            }
        }
    }

    pub(super) fn start_epic(&mut self, c: &Client, mut epic: Epic) -> Result<(), String> {
        // Epic は常に worktree で動かす（片付けた後のやり直しなら作り直す）。git でなければその場で
        let missing = epic
            .workdir
            .as_deref()
            .is_none_or(|w| !std::path::Path::new(w).is_dir());
        if missing {
            if ccc2_stack::Repo::discover(std::path::Path::new(&epic.cwd)).is_ok() {
                let project = epic.project_id.and_then(|p| self.board.get_project(p).ok());
                // 他の人の PR のレビュー用の Epic は、取り込んだ先頭で（ブランチを作らずに）
                let review = self.board.pr_review_target(epic.id).ok().flatten();
                let notes = match &review {
                    Some(t) => stack::assign_review_worktree(
                        &self.board,
                        &self.paths,
                        &epic,
                        project.as_ref(),
                        t,
                    )?,
                    None => {
                        stack::assign_worktree(&self.board, &self.paths, &epic, project.as_ref())?
                    }
                };
                if !notes.is_empty() {
                    self.post(ccc_msg(
                        Some(epic.id),
                        MessageKind::System,
                        format!("worktree を用意しました。{}", notes.join("。")),
                    ));
                }
                epic = self.board.get_epic(epic.id).map_err(|e| e.to_string())?;
            } else if epic.workdir.is_none() {
                self.post(ccc_msg(
                    Some(epic.id),
                    MessageKind::System,
                    format!(
                        "{} は git で管理されていないため、worktree を作らずにその場で作業します（同じ場所の他の Epic と干渉しうる）",
                        epic.cwd
                    ),
                ));
            }
        }
        if !std::path::Path::new(epic.effective_dir()).is_dir() {
            return Err(format!(
                "作業ディレクトリがありません: {}",
                epic.effective_dir()
            ));
        }
        launch::check_secrets(&self.account)?;
        let project = epic.project_id.and_then(|p| self.board.get_project(p).ok());
        // 共有するディレクトリ（--add-dir）の信頼の確認で止まらないよう、登録したディレクトリも信頼済みにする
        let mut trust = launch::trusted_dirs(project.as_ref());
        // workspace を使う Epic は、--add-dir で渡す workspace も信頼済みにする（確認で止まらないよう）
        if let Some(w) =
            launch::epic_workspace(&self.account, &self.paths, &epic).filter(|w| w.is_dir())
        {
            trust.push(w.display().to_string());
        }
        self.prepare(epic.effective_dir(), &trust, Some(epic.id))?;
        let name = epic.agent_name();
        // 開き直した Epic で、前の回の片付けの予定が残っていれば消す
        self.stop_at.remove(&epic.id);
        // 閉じた・失敗した後も前の回の Epic Agent が動いていることがある（閉じてから片付けるまでの猶予の間、
        // 作業中のあいだ、report_failed の後）。同じ名前では新しく作れない（name_taken）ので、引き継ぐか止める
        let prev = c.get(&name).ok();
        match previous_terminal(prev.as_ref(), epic.effective_dir()) {
            Previous::Adopt => {
                let info = prev.expect("Adopt は生きた端末があるときだけ");
                self.names.insert(info.address.clone(), name.clone());
                apply_info(self.shared().agents.entry(name.clone()).or_default(), &info);
                adopt_live_agent(&self.board, &self.paths, &epic, &name)?;
                self.log(format!(
                    "Epic #{} の前の Epic Agent が動いていたので引き継ぎました",
                    epic.id
                ));
                return Ok(());
            }
            Previous::Replace => {
                self.save_screen(c, &epic);
                let _ = c.kill(&name);
                self.log(format!(
                    "Epic #{} の前の Epic Agent は別の作業ディレクトリで動いていたので止めました",
                    epic.id
                ));
            }
            Previous::None => {}
        }
        let _ = c.rm(&name);
        let resumed = launch::can_resume(&self.paths, &epic);
        // アカウント共通の決まりごとのうち Epic Agent に渡すもの（起動・起こし直し・開き直しのたびに今の一覧を渡す）
        let rules = CommonRules::read(&memory::common_rules_path(&crate::config::root()))
            .unwrap_or_default();
        let review = self.board.pr_review_target(epic.id).ok().flatten();
        let req = launch::worker(
            &self.account,
            &self.paths,
            &epic,
            project.as_ref(),
            &rules,
            review.as_ref(),
        )
        .map_err(|e| e.to_string())?;
        let info = c.run(&req).map_err(|e| e.to_string())?;
        self.check(self.board.start_run(&name, Some(epic.id)).map(|_| ()));
        self.names.insert(info.address.clone(), name.clone());
        {
            let mut s = self.shared();
            apply_info(s.agents.entry(name.clone()).or_default(), &info);
            s.log(format!("Epic #{} の Epic Agent を起動しました", epic.id));
        }
        self.release_agent(&name, "Epic Agent を起動し直した");
        self.board
            .set_epic_agent(epic.id, Some(&name))
            .map_err(|e| e.to_string())?;
        self.board
            .set_epic_state(epic.id, EpicState::Running)
            .map_err(|e| e.to_string())?;
        if epic.retry_brief.is_some() {
            // やり直しの説明は起動時の入力で渡したので消す（次に起こし直すときは渡さない）
            self.check(self.board.clear_retry_brief(epic.id));
        }
        let mut body = format!(
            "Epic Agent（{name}）を起動しました。作業ディレクトリ: {}",
            epic.effective_dir()
        );
        if let Some(b) = &epic.branch {
            body.push_str(&format!("（ブランチ {b}）"));
        }
        if resumed {
            body.push_str("。前の会話を続けます");
        } else if epic.session_id.is_some() {
            body.push_str(
                "。前の会話が見つからないため、Task Board の状態から続けるよう新しく起動しました",
            );
        }
        self.board
            .add_message(&ccc_msg(Some(epic.id), MessageKind::System, body))
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 動いている Epic の見張り: 異常終了、中止、終わった後の片付け、成果の積み上げ。
    pub(super) fn watch_epics(&mut self, c: &Client) {
        let Ok(epics) = self.board.list_epics() else {
            return;
        };
        for t in epics {
            // 閉じた Epic の成果は、Epic Agent の名前が記録されていなくても積む（起動に失敗した扱いの後で
            // 前の回の Epic Agent が完了を報告し、そのまま閉じられた場合など）。積むのは 1 回だけ
            if needs_change(&t) {
                self.register_change(&t);
            }
            let Some(name) = t.agent.clone() else {
                continue;
            };
            let agent = self.agent(&name);
            let live = agent.as_ref().is_some_and(|a| a.live);
            match t.state {
                // 確認待ち（完了を報告した）の Epic も、Main session が閉じるまでエージェントを動かしておく
                EpicState::Running | EpicState::NeedsDecision | EpicState::Reported => {
                    if !live && let Some(a) = &agent {
                        // 実行基盤ごと止まったなら 1 回だけ自動で起こし直す。ほかは終わり方で失敗の理由の文を分ける
                        match runtime::settle_gone_epic(&self.board, &t, a.exit.as_ref()) {
                            Ok(
                                runtime::GoneOutcome::AutoResumed(body)
                                | runtime::GoneOutcome::KeptReported(body),
                            ) => {
                                self.log(format!("Epic #{}: {body}", t.id));
                            }
                            Ok(runtime::GoneOutcome::Failed(why)) => {
                                self.log(format!("Epic #{}: {why}", t.id));
                            }
                            Err(e) => self.log(format!("Task Board に書けません: {e}")),
                        }
                    }
                }
                EpicState::Cancelled => {
                    if live {
                        self.save_screen(c, &t);
                        let _ = c.kill(&name);
                        self.log(format!("Epic #{} の Epic Agent を止めました（中止）", t.id));
                    }
                }
                EpicState::Done | EpicState::Failed => {
                    if live {
                        let grace = Duration::from_secs(self.account.finished_agent_grace_secs);
                        let due = *self
                            .stop_at
                            .entry(t.id)
                            .or_insert_with(|| Instant::now() + grace);
                        let working = agent
                            .as_ref()
                            .and_then(|a| a.status.as_ref())
                            .is_some_and(|s| s.state == "working");
                        if Instant::now() >= due && !working {
                            self.save_screen(c, &t);
                            let _ = c.kill(&name);
                            self.stop_at.remove(&t.id);
                            self.log(format!("Epic #{} の Epic Agent を片付けました", t.id));
                        }
                    }
                }
                EpicState::Pending => {}
            }
        }
        // 終わった Epic（Epic Agent の名前が無いもの・完了したものを含む）あての送信待ちは届かないので捨てる
        self.drop_finished_outbox();
    }

    /// 終わった Epic・もう無い Epic あての送信待ちを捨てる（記録は Board が Epic のやり取りに残す）。
    /// 起動のときと、Epic の見張りの巡回ごとに呼ぶ。
    pub(super) fn drop_finished_outbox(&mut self) {
        match self.board.outbox_drop_finished() {
            Ok(0) => {}
            Ok(n) => self.log(format!("終わった Epic あての送信待ちを {n} 件捨てました")),
            Err(e) => self.log(format!(
                "終わった Epic あての送信待ちを片付けられません: {e}"
            )),
        }
    }

    pub(super) fn save_screen(&self, c: &Client, t: &Epic) {
        // 開き直した直後は agent が空なので、Epic Agent の名前で読む
        let name = t.agent.clone().unwrap_or_else(|| t.agent_name());
        if let Ok(text) = c.read(&name, 2000) {
            let dir = self.paths.logs();
            let _ = ccc2_perm::create_dir_all(&dir);
            let _ = ccc2_perm::write(self.paths.screen_log(t.id), text);
        }
    }

    pub(super) fn register_change(&mut self, t: &Epic) {
        if t.branch.is_none() || t.change_registered {
            return;
        }
        self.check(self.board.set_change_registered(t.id, true));
        match stack::register_change(&self.board, t) {
            Ok(Some(msg)) => {
                self.log(msg);
                self.shared().stack_rev += 1;
            }
            Ok(None) => {}
            Err(e) => {
                self.post(
                    ccc_msg(
                        Some(t.id),
                        MessageKind::Decision,
                        format!("成果を記録できませんでした（マージしていません）: {e}"),
                    )
                    .notify(true),
                );
            }
        }
    }
}

pub(super) use stack::needs_change;

/// Epic Agent を起こすとき、同じ名前の前の端末をどうするか。
#[derive(Debug, PartialEq)]
pub(super) enum Previous {
    /// 無い・終わっている（終わった端末は消してから新しく起動する）
    None,
    /// 同じ作業ディレクトリで動いている: 新しく作らずに引き継ぐ（前の会話をそのまま続ける）
    Adopt,
    /// 別の作業ディレクトリで動いている（worktree を作り直したなど）: 止めてから新しく起動する
    Replace,
}

/// 前の端末（`prev`）と、これから使う作業ディレクトリ（`dir`）から、[`Previous`] を決める。
pub(super) fn previous_terminal(prev: Option<&TerminalInfo>, dir: &str) -> Previous {
    let Some(t) = prev.filter(|t| t.is_live()) else {
        return Previous::None;
    };
    let same = |a: &str| {
        a == dir
            || std::fs::canonicalize(a)
                .ok()
                .is_some_and(|a| std::fs::canonicalize(dir).is_ok_and(|d| a == d))
    };
    match t.cwd.as_deref() {
        Some(c) if !same(c) => Previous::Replace,
        _ => Previous::Adopt,
    }
}

/// 動いている前の回の Epic Agent（`name`）を、開き直し・やり直した Epic の Epic Agent として引き継ぐ。
/// 新しく起動しないので、前の会話がそのまま続く（開き直しの「前の会話を続ける」と同じ）。
/// - Epic Agent の名前を記録して「実行中」にする（見張りの対象になり、状態が実際と合う）
/// - 開き直しの指示は開き直したときに送信待ちに入っているので、そのまま届く
/// - やり直しの説明（起動時の入力で渡すもの）は、送信待ちに入れて届ける
pub(super) fn adopt_live_agent(
    board: &Board,
    paths: &Paths,
    epic: &Epic,
    name: &str,
) -> Result<(), String> {
    let s = |e: ccc2_board::Error| e.to_string();
    board.set_epic_agent(epic.id, Some(name)).map_err(s)?;
    board
        .set_epic_state(epic.id, EpicState::Running)
        .map_err(s)?;
    if let Some(brief) = epic.retry_brief.as_deref() {
        let note = launch::retry_note(paths, epic, brief, true);
        board
            .enqueue(
                name,
                &format!("[ccc] Epic #{} をやり直します。\n\n{note}", epic.id),
            )
            .map_err(s)?;
        board.clear_retry_brief(epic.id).map_err(s)?;
    }
    board
        .add_message(&ccc_msg(
            Some(epic.id),
            MessageKind::System,
            format!(
                "前の回の Epic Agent（{name}）がまだ動いていたので、新しく起動せずに引き継ぎました。前の会話を続けます。作業ディレクトリ: {}",
                epic.effective_dir()
            ),
        ))
        .map_err(s)?;
    Ok(())
}

/// ファイルの一覧を短く（多ければ先頭だけ）。
/// worktree に、コミットされていないファイルが残っていて片付けなかったときの、Main session への知らせ。
/// `files` は「片付けで消してよいもの」に当たらないもの、`cleanable` は当たるもの。
pub(super) fn kept_notice(
    t: &Epic,
    project: Option<&ccc2_board::Project>,
    files: &[String],
    cleanable: &[String],
) -> String {
    let mut s = format!(
        "worktree に、コミットされていないファイルが {} 件残っています: {}。",
        files.len(),
        files_summary(files)
    );
    if !cleanable.is_empty() {
        s.push_str(&format!(
            "（ほかに、Project の「片付けで消してよいもの」に当たるものが {} 件あります: {}。これは片付けるときに一緒に消えます）",
            cleanable.len(),
            files_summary(cleanable)
        ));
    }
    s.push_str(
        "生成物なら本来の場所へ移すか、Project の「共有するディレクトリ」に加えてください。",
    );
    if let Some(p) = project {
        s.push_str(&format!(
            "ビルド結果など再生成できるものなら、人間に「今度から Project「{}」では、これ（例: target/）を自動で片付けますか？」と提案してください。承諾されたら project_cleanup で「片付けで消してよいもの」に足します（承諾なしに足さない）。",
            p.name
        ));
    }
    s.push_str(&format!(
        "片付けてよければ worktree_cleanup({}) を使ってください（worktree: {}）",
        t.id,
        t.workdir.as_deref().unwrap_or("")
    ));
    s
}

fn files_summary(files: &[String]) -> String {
    const N: usize = 8;
    let mut s = files.iter().take(N).cloned().collect::<Vec<_>>().join(", ");
    if files.len() > N {
        s.push_str(&format!(" ほか {} 件", files.len() - N));
    }
    s
}
