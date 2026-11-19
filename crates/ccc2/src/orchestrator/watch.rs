//! 設定・claude の設定・決まりごと・状態ファイル・会話の記録・連携の台帳の見張り。

use super::*;

impl Orchestrator {
    /// アカウントをまたぐ連携の台帳を見て、知らせと状態の反映を行う（3 秒ごと。中身は links.rs）。
    pub(super) fn sync_links(&mut self) {
        if !due(&mut self.last_link_sync, Duration::from_secs(3)) {
            return;
        }
        let x = match ccc2_board::Exchange::open(&crate::config::exchange_path()) {
            Ok(x) => x,
            Err(e) => return self.log(format!("連携の台帳を開けません: {e}")),
        };
        let names = crate::links::account_names();
        let name = |id: &str| crate::links::quoted_label(&names, id);
        for e in crate::links::sync(&self.board, &x, &self.account.id, &name) {
            self.log(format!("連携: {e}"));
        }
    }

    /// 設定ファイルが変わったら（別のアカウントのウィンドウでの割り当てなど）、このアカウントの設定を読み直す。
    pub(super) fn watch_config(&mut self) {
        let mtime = std::fs::metadata(crate::config::Config::path())
            .and_then(|m| m.modified())
            .ok();
        if mtime == self.config_mtime {
            return;
        }
        self.config_mtime = mtime;
        let Ok(c) = crate::config::Config::load() else {
            return;
        };
        let Some(mut a) = c.accounts.into_iter().find(|a| a.id == self.account.id) else {
            return;
        };
        // レベルは起動時に固定したものを使う（起動中の書き換えは levels が戻す）
        if let Some(l) = crate::levels::level_of(&a.id) {
            a.level = l;
        }
        let changed = serde_json::to_string(&a).ok() != serde_json::to_string(&self.account).ok();
        if changed {
            self.account = a;
            self.log(
                "設定ファイルが変わったので読み直しました（次に起動するエージェントから反映）",
            );
        }
    }

    pub(super) fn profile_error(&self) -> Option<String> {
        self.shared().profile_error.clone()
    }

    /// 起動の前の準備（設定を配る・作業ディレクトリと `trust` を信頼済みにする）。書き換えを見つけたら記録する。
    pub(super) fn prepare(
        &mut self,
        cwd: &str,
        trust: &[String],
        epic_id: Option<i64>,
    ) -> Result<(), String> {
        self.last_profile_check = Some(Instant::now());
        match launch::prepare(&self.paths, cwd, trust) {
            Ok(synced) => {
                self.shared().profile_error = None;
                self.report_restored(&synced, epic_id);
                Ok(())
            }
            Err(e) => {
                let mut s = self.shared();
                if s.profile_error.as_deref() != Some(e.as_str()) {
                    s.log(format!("claude の設定: {e}"));
                }
                s.profile_error = Some(e.clone());
                Err(e)
            }
        }
    }

    /// 動いている間も 30 秒ごとに設定を照合し、書き換えられていれば戻す。
    pub(super) fn check_profile(&mut self) {
        if self
            .last_profile_check
            .is_some_and(|t| t.elapsed() < Duration::from_secs(30))
        {
            return;
        }
        self.sync_profile();
    }

    /// 設定を配る（書き換えを見つけたら記録する）。設定を配る処理はすべてここを通す。
    pub(super) fn sync_profile(&mut self) -> bool {
        self.last_profile_check = Some(Instant::now());
        match crate::profile::sync(&self.paths, &launch::self_exe()) {
            Ok(synced) => {
                let was_error = self.shared().profile_error.take().is_some();
                self.report_restored(&synced, None);
                // 設定が直ったら、認証もすぐ確かめ直す
                if was_error && matches!(self.auth, AuthState::Failed(_)) {
                    self.auth_checked_at = None;
                }
                true
            }
            Err(e) => {
                let mut s = self.shared();
                if s.profile_error.as_deref() != Some(e.as_str()) {
                    s.log(format!("claude の設定: {e}"));
                }
                s.profile_error = Some(e);
                false
            }
        }
    }

    pub(super) fn report_restored(
        &mut self,
        synced: &crate::profile::Synced,
        epic_id: Option<i64>,
    ) {
        if synced.restored.is_empty() {
            return;
        }
        let saved = synced
            .saved_to
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let body = format!(
            "claude の設定が書き換えられていたので、正（profile）に戻しました: {}。書き換えられた内容は {saved} に残しました。",
            synced.restored.join(", ")
        );
        self.log(body.clone());
        self.post(ccc_msg(epic_id, MessageKind::System, body));
    }

    /// 利用量を記録するエージェントなら、その Epic（Main session は None）。
    pub(super) fn usage_owner(name: &str) -> Option<Option<i64>> {
        if name == launch::MAIN {
            return Some(None);
        }
        launch::epic_id_of_agent(name).map(Some)
    }

    /// 会話の記録（transcript）の増えた分を、会話の履歴に取り込む（1 秒ごと）。
    pub(super) fn ingest_chat(&mut self) {
        if !due(&mut self.last_ingest, Duration::from_secs(1)) {
            return;
        }
        if self.chat.is_none() {
            self.chat = ChatStore::open(&self.paths.chat_db()).ok();
        }
        if let Some(c) = &self.chat
            && let Ok(n) = c.ingest_all()
            && n > 0
        {
            self.shared().chat_rev += 1;
        }
        self.track_background();
    }

    /// エージェントが待っている裏の作業を、共有の状態に入れる（docs/ccc2-background-wait.md）。
    /// 起動し直したエージェント（端末が変わった）は、前のプロセスの作業を数えない。止まったエージェントは空にする。
    fn track_background(&mut self) {
        let Some(c) = &self.chat else { return };
        let agents: Vec<(String, bool, String)> = {
            let s = self.shared();
            s.agents
                .iter()
                .filter(|(n, _)| Self::usage_owner(n).is_some())
                .map(|(n, a)| (n.clone(), a.live, a.address.clone()))
                .collect()
        };
        let now = now_ms();
        for (name, live, address) in agents {
            let bg = if live && !address.is_empty() {
                c.agent_live_since(&name, &address, now)
                    .and_then(|since| c.background(&name, since, now))
                    .unwrap_or_default()
            } else {
                let _ = c.agent_stopped(&name);
                vec![]
            };
            if let Some(a) = self.shared().agents.get_mut(&name) {
                a.background = bg;
            }
        }
    }

    /// 決まりごと（共通・このアカウント）が変わったら、起動中の Main session に変わったもの（差分）を知らせる（2 秒ごと）。
    /// Main が自分で変えた分（MCP が残した指紋と同じ）は知らせない。起動していなければ、次の起動で渡す。
    /// Epic Agent に渡す共通の決まりごとが変わったら、動いている Epic Agent（終わっていない Epic のもの）にも知らせる。
    pub(super) fn watch_rules(&mut self) {
        if !due(&mut self.last_rules_check, Duration::from_secs(2)) {
            return;
        }
        // 読めないときは比べない（空とみなすと、変わったと誤って知らせるため）
        let Ok(common) = CommonRules::read(&memory::common_rules_path(&crate::config::root()))
        else {
            return;
        };
        let epics = self.live_epic_agents();
        let (seen, told) =
            check_epic_rules(&self.board, &common, self.epic_rules_seen.take(), &epics);
        self.epic_rules_seen = seen;
        if !told.is_empty() {
            self.log(format!(
                "Epic Agent に渡す決まりごとが変わったので、{} に知らせます",
                told.join("・")
            ));
        }
        if !self.agent(launch::MAIN).is_some_and(|a| a.live) {
            return;
        }
        let (seen, notified) = check_rules(&self.board, &common, self.rules_seen.take());
        self.rules_seen = seen;
        if notified {
            self.log("決まりごとが変わったので、Main session に知らせます");
        }
    }

    /// 動いている Epic Agent のうち、Epic が終わっていないもの（決まりごとの変更を知らせる先）。
    fn live_epic_agents(&self) -> Vec<String> {
        let names: Vec<(String, i64)> = {
            let s = self.shared();
            s.agents
                .iter()
                .filter(|(_, a)| a.live)
                .filter_map(|(n, _)| launch::epic_id_of_agent(n).map(|id| (n.clone(), id)))
                .collect()
        };
        let mut v: Vec<String> = names
            .into_iter()
            .filter(|(_, id)| {
                self.board
                    .get_epic(*id)
                    .is_ok_and(|e| !e.state.is_finished() && e.state != EpicState::Pending)
            })
            .map(|(n, _)| n)
            .collect();
        v.sort();
        v
    }

    /// 止まったエージェントの、利用量の起動を閉じる。
    pub(super) fn track_runs(&mut self) {
        let live: HashSet<String> = {
            let s = self.shared();
            s.agents
                .iter()
                .filter(|(n, a)| a.live && Self::usage_owner(n).is_some())
                .map(|(n, _)| n.clone())
                .collect()
        };
        let stopped: Vec<String> = self.live_agents.difference(&live).cloned().collect();
        for name in stopped {
            self.check(self.board.end_run(&name));
        }
        self.live_agents = live;
    }

    /// statusLine が書いた状態ファイルを読む（変わったものだけ）。
    pub(super) fn read_infos(&mut self) {
        let names: Vec<String> = {
            let s = self.shared();
            s.agents.keys().cloned().collect()
        };
        for name in names {
            let path = self.paths.status().join(format!("{name}.json"));
            let Ok(mtime) = std::fs::metadata(&path).and_then(|m| m.modified()) else {
                continue;
            };
            if self.info_mtime.get(&name) == Some(&mtime) {
                continue;
            }
            self.info_mtime.insert(name.clone(), mtime);
            let Some(mut info) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| statusline::parse(&s))
            else {
                continue;
            };
            if let Some(cwd) = info.cwd.clone() {
                let fresh = self
                    .branches
                    .get(&cwd)
                    .filter(|(_, at)| at.elapsed() < Duration::from_secs(30))
                    .map(|(b, _)| b.clone());
                info.branch = match fresh {
                    Some(b) => b,
                    None => {
                        let b = statusline::branch_of(&cwd);
                        self.branches.insert(cwd, (b.clone(), Instant::now()));
                        b
                    }
                };
            }
            if let Some(epic_id) = Self::usage_owner(&name) {
                self.check(self.board.record_usage(
                    &name,
                    epic_id,
                    &UsageSample {
                        session_id: info.session_id.clone(),
                        model: info.model.clone(),
                        cost_usd: info.cost_usd.unwrap_or(0.0),
                        duration_ms: info.duration_ms.unwrap_or(0) as i64,
                        context_pct: info.context_pct,
                    },
                ));
            }
            // 会話の記録を、会話の履歴に取り込む対象にする
            if let (Some(owner), Some(path), Some(c)) = (
                Self::usage_owner(&name),
                info.transcript_path.as_deref(),
                &self.chat,
            ) {
                self.check(c.watch(path, &name, owner));
            }
            // Epic Agent の会話の ID を覚える（起こし直すときに続けるため）
            if let (Some(id), Some(sid)) =
                (launch::epic_id_of_agent(&name), info.session_id.as_deref())
            {
                self.check(self.board.set_epic_session(id, sid));
            }
            if let Some(a) = self.shared().agents.get_mut(&name) {
                a.info = Some(info);
            }
        }
    }
}
