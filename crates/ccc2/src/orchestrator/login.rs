//! 認証の確かめ・ログイン・認証切れで止まったエージェントの再開。

use super::*;

impl Orchestrator {
    pub(super) fn set_auth(&mut self, st: AuthState) {
        if self.auth != st {
            self.log(st.label());
        }
        self.auth = st.clone();
        let mut s = self.shared();
        s.auth = st;
        s.auth_stalled = self.auth_stalled.iter().cloned().collect();
        s.auth_stalled.sort();
    }

    /// 起動時と、その後は定期的に確かめる。ログイン中・ログイン待ちのときは確かめない。
    pub(super) fn ensure_auth(&mut self, c: &Client) {
        let every = match self.auth {
            AuthState::Unknown => Duration::ZERO,
            AuthState::Failed(_) => Duration::from_secs(60),
            AuthState::Ok { .. } | AuthState::External { .. } => Duration::from_secs(600),
            AuthState::Expired { .. } | AuthState::LoggingIn => return,
        };
        if self.auth_checked_at.is_some_and(|t| t.elapsed() < every) {
            return;
        }
        self.check_auth();
        if let AuthState::Expired {
            can_login: true, ..
        } = self.auth
        {
            self.start_login(c, "ログインしていないため、ログインを始めます");
        }
    }

    pub(super) fn check_auth(&mut self) {
        self.auth_checked_at = Some(Instant::now());
        self.sync_profile();
        match auth::check(&self.account, &self.paths) {
            Ok(st) => {
                let next = auth::state_from(&self.account, &st);
                // ログインの画面を出しているあいだは、ログイン済みになるまでその表示を保つ
                if self.auth == AuthState::LoggingIn && next.blocks() {
                    return;
                }
                let was_blocked = self.auth.blocks();
                self.set_auth(next);
                if was_blocked && !self.auth.blocks() {
                    self.resume_stalled();
                }
            }
            Err(e) => {
                if !self.auth.blocks() {
                    self.set_auth(AuthState::Failed(e));
                }
            }
        }
    }

    pub(super) fn start_login(&mut self, c: &Client, why: &str) {
        if self.agent(launch::LOGIN).is_some_and(|a| a.live) {
            self.set_auth(AuthState::LoggingIn);
            return;
        }
        let _ = c.rm(launch::LOGIN);
        let req = launch::login(&self.account, &self.paths);
        match c.run(&req) {
            Ok(info) => {
                self.names
                    .insert(info.address.clone(), launch::LOGIN.into());
                {
                    let mut s = self.shared();
                    apply_info(s.agents.entry(launch::LOGIN.into()).or_default(), &info);
                    s.log(format!("{why}（ブラウザでログインしてください）"));
                }
                self.set_auth(AuthState::LoggingIn);
            }
            Err(e) => self.set_auth(AuthState::Expired {
                reason: format!("ログインを始められません: {e}"),
                can_login: true,
            }),
        }
    }

    pub(super) fn on_login_finished(&mut self, exit_code: Option<i32>) {
        if exit_code == Some(0) {
            self.log("ログインが終わりました。認証を確かめます");
        } else {
            self.log(format!(
                "ログインが終わりました（終了コード {exit_code:?}）"
            ));
        }
        self.auth = AuthState::Unknown; // LoggingIn を解いて確かめ直す
        self.check_auth();
        match self.auth {
            AuthState::Ok { .. } | AuthState::External { .. } => self.resume_stalled(),
            AuthState::Expired {
                can_login: false, ..
            } => {}
            _ => self.set_auth(AuthState::Expired {
                reason: "ログインが完了しませんでした".into(),
                can_login: true,
            }),
        }
    }

    /// 手が止まったエージェントの画面に、認証エラーが出ていないか確かめる。
    pub(super) fn scan_auth(&mut self, c: &Client) {
        if self.auth_scan.is_empty() {
            return;
        }
        let names: Vec<String> = self.auth_scan.drain().collect();
        for name in names {
            if self.awaiting_work.contains(&name) {
                continue;
            }
            let Ok(screen) = c.read(&name, 0) else {
                continue;
            };
            let Some(err) = auth::find_error(&screen) else {
                continue;
            };
            if !self.auth_stalled.insert(name.clone()) {
                continue; // 既に止まっている扱い
            }
            self.log(format!("{name}: 認証エラー「{}」", err.line));
            if let Some(epic_id) = launch::epic_id_of_agent(&name) {
                self.post(ccc_msg(
                    Some(epic_id),
                    MessageKind::System,
                    format!(
                        "認証エラーで止まっています（{}）。認証をやり直した後に続きを促します。",
                        err.line
                    ),
                ));
            }
            if self.auth.blocks() {
                self.set_auth(self.auth.clone()); // 止まっている一覧を画面に伝える
                continue;
            }
            let can_login = err.can_login && self.account.auth != crate::config::AuthMode::External;
            self.set_auth(AuthState::Expired {
                reason: err.line.clone(),
                can_login,
            });
            // ログインして続きを促したのに、すぐまた認証エラーなら、ログインを繰り返さず人間に任せる
            let relapse = self
                .resumed_at
                .get(&name)
                .is_some_and(|t| t.elapsed() < Duration::from_secs(180));
            if relapse {
                self.set_auth(AuthState::Expired {
                    reason: format!(
                        "ログインし直しても {name} の認証エラーが続いています。エージェントの再起動が必要かもしれません（{}）",
                        err.line
                    ),
                    can_login,
                });
            } else if can_login {
                self.start_login(c, "認証切れを見つけたので、ログインを始めます");
            }
        }
    }

    /// 認証が戻ったら、止まっていたエージェントに続きを促す（送信待ちに入れる）。
    pub(super) fn resume_stalled(&mut self) {
        let names: Vec<String> = self.auth_stalled.drain().collect();
        for name in &names {
            if self.agent(name).is_some_and(|a| a.live) {
                self.check(self.board.enqueue(name, auth::RESUME));
                self.resumed_at.insert(name.clone(), Instant::now());
                self.awaiting_work.insert(name.clone());
                self.auth_scan.remove(name);
            }
        }
        if !names.is_empty() {
            self.log(format!(
                "認証が戻りました。{} に続きを促します",
                names.join(", ")
            ));
        }
        self.set_auth(self.auth.clone());
    }
}
