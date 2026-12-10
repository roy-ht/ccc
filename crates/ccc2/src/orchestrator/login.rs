//! 認証の確かめ・ログイン・認証切れで止まったエージェントの再開。

use super::*;
use crate::auth_retry;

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
            // 画面で見つからなくても、claude がログインのエラーの印（blocked・kind=auth）を出していれば止まっている。
            // 画面の文言が変わっても取りこぼさないよう、その印の文で同じ扱いにする（一時的な 403 とみなして促し直す）
            let reported = self.agent(&name).and_then(|a| a.status).filter(|s| {
                s.state == "blocked" && crate::prompt::is_login_error(s.kind.as_deref())
            });
            let reported_msg = reported.as_ref().and_then(|s| s.msg.clone());
            let on_screen = auth::find_error(&screen);
            let from_status = on_screen.is_none() && reported.is_some();
            let found = on_screen.or_else(|| {
                reported.map(|s| auth::AuthError {
                    line: s
                        .msg
                        .filter(|m| !m.trim().is_empty())
                        .unwrap_or_else(|| "Please run /login（状態の報告 kind=auth）".into()),
                    can_login: true,
                })
            });
            let Some(err) = found else {
                // エラーなしで応答を終えた（ネットワークにつながっている目安）
                if self.auth_retry.cleared(&name, Instant::now()) {
                    self.log(format!("{name}: 403 から戻りました"));
                }
                if self.auth_missing.remove(&name) {
                    missing_auth_cleared(&self.alerter(), &name);
                    self.log(format!("{name}: 認証の欠落の 401 から戻りました"));
                }
                continue;
            };
            // 認証の欠落の 401: 促しても・ログインしても直らない。理由と立て直しの手順を 1 回だけ知らせる
            let detail = format!("{} {}", err.line, reported_msg.as_deref().unwrap_or(""));
            if auth_retry::is_missing_auth(&detail) {
                self.auth_retry.forget(&name);
                if self.auth_missing.insert(name.clone()) {
                    // 文の詳しい方（状態の報告の文には上流の返事が入る）
                    let line = reported_msg
                        .filter(|m| m.contains("401"))
                        .unwrap_or_else(|| err.line.clone());
                    let text = missing_auth_found(&self.board, &self.alerter(), &name, &line);
                    self.log(text);
                }
                continue;
            }
            let mut gave_up = None;
            if (auth_retry::is_transient(&err.line) || from_status)
                && !self.auth_stalled.contains(&name)
                && !self.auth.blocks()
            {
                match self
                    .auth_retry
                    .found(&name, Instant::now(), &self.retry_policy())
                {
                    auth_retry::Found::AlreadyWaiting => continue,
                    auth_retry::Found::Wait { next, delay } => {
                        // 途中の促しは記録だけにする（Main にも人間にも知らせない）
                        self.log(format!(
                            "{name}: 「{}」で止まりました。{} 後に続きを促します（{next} 回目）",
                            err.line,
                            auth_retry::human(delay)
                        ));
                        continue;
                    }
                    auth_retry::Found::GiveUp { tried } => gave_up = Some(tried),
                }
            }
            if !self.auth_stalled.insert(name.clone()) {
                continue; // 既に止まっている扱い
            }
            self.log(format!("{name}: 認証エラー「{}」", err.line));
            if let Some(epic_id) = launch::epic_id_of_agent(&name) {
                let tried = gave_up
                    .filter(|n| *n > 0)
                    .map(|n| format!("{n} 回続きを促しても直りません。"))
                    .unwrap_or_default();
                self.post(ccc_msg(
                    Some(epic_id),
                    MessageKind::System,
                    format!(
                        "認証エラーで止まっています（{}）。{tried}認証をやり直した後に続きを促します。",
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

    pub(super) fn retry_policy(&self) -> auth_retry::Policy {
        auth_retry::Policy {
            delays_secs: self.account.auth_retry_delays_secs.clone(),
            max: self.account.auth_retry_max,
        }
    }

    /// 403 で止まったエージェントに、待ち時間が過ぎたら続きを促す（送信待ちに入れる）。
    /// 促したことは Epic のやり取りに記録として残す（Main には知らせない）。
    pub(super) fn retry_auth(&mut self) {
        let policy = self.retry_policy();
        for due in self.auth_retry.take_due(Instant::now(), &policy) {
            let name = due.name;
            if !self.agent(&name).is_some_and(|a| a.live) {
                self.auth_retry.forget(&name);
                continue;
            }
            self.check(self.board.enqueue(&name, auth_retry::PROMPT));
            self.awaiting_work.insert(name.clone());
            self.auth_scan.remove(&name);
            let text = format!(
                "API のエラー（403 · Please run /login）で止まっていたので、続きを促しました（{}/{} 回目。止まってから {}）。",
                due.nth,
                policy.max,
                auth_retry::human(due.waited)
            );
            self.log(format!("{name}: {text}"));
            if let Some(epic_id) = launch::epic_id_of_agent(&name) {
                self.post(ccc_msg(Some(epic_id), MessageKind::System, text));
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

/// 認証の欠落の 401 で止まったことを知らせる: Epic Agent なら Epic のやり取りに書いて Main に知らせ、
/// 人間には通知（認証切れの種類。Epic か Main session あて）を出す。書いた文を返す。
pub(super) fn missing_auth_found(
    board: &Board,
    al: &super::alerts::Alerter,
    name: &str,
    line: &str,
) -> String {
    let text = auth_retry::missing_auth_notice(name, line);
    let subject = match launch::epic_id_of_agent(name) {
        Some(epic_id) => {
            if let Err(e) = board.add_message(
                &ccc_msg(Some(epic_id), MessageKind::System, text.clone()).notify(true),
            ) {
                eprintln!("ccc2: Task Board に書けません: {e}");
            }
            al.epic_subject(epic_id)
        }
        None => crate::alerts::Subject::Main,
    };
    al.raise(
        missing_auth_key(name),
        NotifyEvent::AuthExpired,
        &subject,
        false,
    );
    text
}

/// 認証の欠落から戻った（人間への通知を片付ける）。
pub(super) fn missing_auth_cleared(al: &super::alerts::Alerter, name: &str) {
    al.settle(&missing_auth_key(name));
}

fn missing_auth_key(name: &str) -> String {
    format!("auth-missing:{name}")
}
