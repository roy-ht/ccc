//! MCP の gateway の見張り（docs/ccc2-mcp-gateway.md）。
//!
//! - gateway を使うアカウントで動いていなければ起動する。落ちたら起動し直す（10 分に 3 回まで。同じポートと鍵）
//! - 設定で切られたら止める
//! - 人間のブラウザでの同意が要るサーバーが出たら、Main session に知らせ（`[ccc]`）、macOS の通知・Slack にも出す（中身は出さない）。
//!   同意が済んだら Main session に知らせる（待っていたエージェントに続きを促すため）

use super::*;
use crate::alerts::Subject;
use ccc2_board::NotifyEvent;
use ccc2_gateway::{Auth, Status};
use std::sync::atomic::{AtomicBool, Ordering};

const EVERY: Duration = Duration::from_secs(5);
const RESTART_LIMIT: usize = 3;
const RESTART_WINDOW: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(super) struct GwWatch {
    last: Option<Instant>,
    /// 起動のスレッドが動いている
    starting: Arc<AtomicBool>,
    restarts: Vec<Instant>,
    /// 同意が要ると Main session に知らせたサーバー（`<plugin>/<server>`）
    consent: HashSet<String>,
    /// 設定で切られたので止めた（何度も止めない）
    stopped_for_off: bool,
    /// 一度は起動した（次からは起動し直しとして数える）
    started: bool,
    /// 起動し直しの上限に達したと記録した
    gave_up: bool,
}

/// 同意が要るサーバー（`<plugin>/<server>`）。
pub(super) fn needs_consent(s: &Status) -> Vec<String> {
    s.servers
        .iter()
        .filter(|x| matches!(x.auth, Auth::NeedsConsent { .. } | Auth::Pending { .. }))
        .map(|x| x.key().label())
        .collect()
}

/// Main session に送る文（同意が要る・済んだ）。値は入れない。
pub(super) fn consent_message(added: &[String], done: &[String]) -> Option<String> {
    let mut s = String::new();
    if !added.is_empty() {
        s.push_str(&format!(
            "MCP の gateway: {} は人間のブラウザでの同意が要ります。人間に「設定 → plugin の MCP の欄で『ブラウザで同意する』を押してください」と伝えてください（状態は mcp_status で読めます。同意が済むまで、その道具の呼び出しはエラーになります）。",
            added.join("・")
        ));
    }
    if !done.is_empty() {
        if !s.is_empty() {
            s.push('\n');
        }
        s.push_str(&format!(
            "MCP の gateway: {} の同意が済みました（または不要になりました）。この MCP を待っていたエージェントがいれば、続きを促してください。",
            done.join("・")
        ));
    }
    (!s.is_empty()).then_some(s)
}

impl Orchestrator {
    pub(super) fn watch_gateway(&mut self) {
        if !due(&mut self.gw.last, EVERY) {
            return;
        }
        let status = crate::gateway::status(&self.paths);
        if !self.account.mcp_gateway {
            if status.is_some() && !self.gw.stopped_for_off {
                self.gw.stopped_for_off = true;
                let _ = crate::gateway::stop(&self.paths);
                self.log("MCP の gateway を止めました（設定で切られたため）");
            }
            self.settle_consent(&[]);
            return;
        }
        self.gw.stopped_for_off = false;
        let Some(status) = status else {
            self.start_gateway();
            return;
        };
        let now_open = needs_consent(&status);
        self.settle_consent(&now_open);
    }

    /// 起動する（裏のスレッドで。起動を待つ間も他の処理を止めない）。
    fn start_gateway(&mut self) {
        if self.gw.starting.load(Ordering::SeqCst) {
            return;
        }
        self.gw.restarts.retain(|t| t.elapsed() < RESTART_WINDOW);
        // 最初の起動は数えない（起動し直しを 10 分に 3 回まで）
        let restarting = self.gw.started;
        if restarting {
            if self.gw.restarts.len() >= RESTART_LIMIT {
                if !self.gw.gave_up {
                    self.gw.gave_up = true;
                    self.log("MCP の gateway が続けて止まるので、起動し直すのをやめました（記録: gw/gateway.log。設定の MCP の欄の「起動する」でやり直せます）");
                }
                return;
            }
            self.gw.restarts.push(Instant::now());
        }
        self.gw.started = true;
        self.gw.gave_up = false;
        self.gw.starting.store(true, Ordering::SeqCst);
        let (paths, account, flag) = (
            self.paths.clone(),
            self.account.clone(),
            self.gw.starting.clone(),
        );
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let r = crate::gateway::ensure_running(&paths, &account);
            let msg = match r {
                Ok(s) if restarting => {
                    format!("MCP の gateway を起動し直しました（ポート {}）", s.port)
                }
                Ok(s) => format!("MCP の gateway を起動しました（ポート {}）", s.port),
                Err(e) => format!("MCP の gateway を起動できません: {e}"),
            };
            shared.lock().unwrap().log(msg);
            flag.store(false, Ordering::SeqCst);
        });
    }

    /// 同意が要るサーバーの知らせ（Main session・通知）を、今の状態に合わせる。
    fn settle_consent(&mut self, open: &[String]) {
        let added: Vec<String> = open
            .iter()
            .filter(|k| !self.gw.consent.contains(*k))
            .cloned()
            .collect();
        let done: Vec<String> = self
            .gw
            .consent
            .iter()
            .filter(|k| !open.contains(k))
            .cloned()
            .collect();
        for k in open {
            self.raise(
                format!("mcp-auth:{k}"),
                NotifyEvent::McpAuth,
                &Subject::Account,
                false,
            );
        }
        if let Ok(list) = self.board.notifications_open() {
            for n in list
                .iter()
                .filter(|n| n.event == NotifyEvent::McpAuth)
                .filter(|n| !open.iter().any(|k| n.key == format!("mcp-auth:{k}")))
            {
                let _ = self.board.notification_resolve(n.id);
            }
        }
        if let Some(text) = consent_message(&added, &done) {
            let m = crate::msg::ccc_msg(None, MessageKind::System, text).notify(true);
            if let Err(e) = self.board.add_message(&m) {
                self.log(format!("MCP の同意の知らせを書けません: {e}"));
            }
        }
        self.gw.consent = open.iter().cloned().collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccc2_gateway::{Conn, ServerStatus};

    #[test]
    fn consent_needs_are_listed_and_worded_without_values() {
        let s = Status {
            servers: vec![
                ServerStatus {
                    plugin: "acme-bridge".into(),
                    server: "wiki".into(),
                    auth: Auth::NeedsConsent { reason: "x".into() },
                    ..Default::default()
                },
                ServerStatus {
                    plugin: "acme-bridge".into(),
                    server: "db".into(),
                    auth: Auth::Ok { expires_at: None },
                    conn: Conn::Connected { at: 1 },
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(needs_consent(&s), vec!["acme-bridge/wiki"]);
        let m = consent_message(&["acme-bridge/wiki".into()], &[]).unwrap();
        assert!(m.contains("acme-bridge/wiki") && m.contains("ブラウザで同意する"));
        let m = consent_message(&[], &["acme-bridge/wiki".into()]).unwrap();
        assert!(m.contains("同意が済みました"));
        assert!(consent_message(&[], &[]).is_none());
    }
}
