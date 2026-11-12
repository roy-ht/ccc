//! 実行基盤への接続と、端末の出来事（作成・状態報告・終了）の反映。

use super::*;

impl Orchestrator {
    pub(super) fn connect(&mut self) -> Option<Arc<Client>> {
        if let Some(c) = &self.client {
            return Some(c.clone());
        }
        if !due(&mut self.last_connect_try, Duration::from_secs(3)) {
            return None;
        }
        match self.runtime.ensure_started() {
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
                            let _ = tx.send(Cmd::RtDisconnected(e.to_string()));
                            return;
                        }
                    }
                },
                Err(e) => {
                    let _ = tx.send(Cmd::RtDisconnected(e.to_string()));
                }
            })
            .ok();
    }

    /// 端末の一覧を読み直して、名前と状態をそろえる。
    pub(super) fn resync(&mut self) {
        let Some(c) = self.client.clone() else { return };
        match c.list() {
            Ok(list) => {
                // 持っている間に self.names も書くので、フィールドを直接開く
                let mut s = self.shared.lock().unwrap();
                let mut seen = HashSet::new();
                for t in list {
                    if let Some(name) = t.name.clone() {
                        self.names.insert(t.address.clone(), name.clone());
                        // 同じ名前の古い（終わった）端末で上書きしない
                        if !t.is_live()
                            && s.agents
                                .get(&name)
                                .is_some_and(|a| a.live && a.address != t.address)
                        {
                            continue;
                        }
                        seen.insert(name.clone());
                        let a = s.agents.entry(name).or_default();
                        apply_info(a, &t);
                    }
                }
                for (name, a) in s.agents.iter_mut() {
                    if !seen.contains(name) {
                        a.live = false;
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
            Event::Missed => self.resync(),
            Event::Heartbeat | Event::Other { .. } => {}
        }
    }

    /// 状態報告を Epic に反映する。
    pub(super) fn on_status(&mut self, name: &str, status: Option<&Status>) {
        // 手が止まったら、認証エラーで止まっていないか画面を確かめる
        if status.is_some_and(|s| s.state == "working") {
            self.awaiting_work.remove(name);
        } else if name != launch::LOGIN && status.is_some() && !self.awaiting_work.contains(name) {
            self.auth_scan.insert(name.to_string());
        }
        if name == launch::MAIN {
            self.alert_main_status(status);
        }
        let Some(epic_id) = launch::epic_id_of_agent(name) else {
            return;
        };
        let Ok(epic) = self.board.get_epic(epic_id) else {
            return;
        };
        let state = status.map(|s| s.state.as_str()).unwrap_or("");
        if state == "blocked" {
            if epic.state == EpicState::Running {
                let what = status.and_then(|s| s.msg.clone()).unwrap_or_else(|| {
                    status
                        .and_then(|s| s.kind.clone())
                        .unwrap_or_else(|| "確認".into())
                });
                self.check(self.board.set_epic_state(epic_id, EpicState::NeedsDecision));
                let question = status.and_then(|s| s.kind.as_deref()) == Some("question");
                self.raise(
                    format!("blocked:{epic_id}:{}", now_ms()),
                    if question {
                        ccc2_board::NotifyEvent::Question
                    } else {
                        ccc2_board::NotifyEvent::Permission
                    },
                    &self.epic_subject(epic_id),
                    false,
                );
                let body = if question {
                    format!("質問への答えを待っています: {what}")
                } else {
                    format!("権限の確認で止まっています: {what}")
                };
                self.post(ccc_msg(Some(epic_id), MessageKind::Decision, body));
                self.blocked_epics.insert(epic_id);
            }
        } else if self.blocked_epics.remove(&epic_id) && epic.state == EpicState::NeedsDecision {
            self.check(self.board.set_epic_state(epic_id, EpicState::Running));
        }
    }

    /// 新しい作業ディレクトリで claude が出す「フォルダを信頼するか」の確認に答える。
    /// この確認は状態報告の対象外なので、状態の無いエージェントだけ画面を確かめる。
    pub(super) fn handle_trust(&mut self, c: &Client) {
        let candidates: Vec<String> = {
            let s = self.shared();
            s.agents
                .iter()
                .filter(|(_, a)| a.live && a.status.is_none())
                .map(|(n, _)| n.clone())
                .collect()
        };
        for name in candidates {
            if self
                .trust_checked
                .get(&name)
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
            {
                continue;
            }
            self.trust_checked.insert(name.clone(), Instant::now());
            let Ok(screen) = c.read(&name, 0) else {
                continue;
            };
            if is_trust_prompt(&screen) {
                // 既定の選択肢は「No, exit」なので、下に移してから確定する
                let _ = c.keys(&name, &["down", "enter"]);
                self.log(format!("{name}: 作業ディレクトリを信頼済みにしました"));
            }
        }
    }
}
