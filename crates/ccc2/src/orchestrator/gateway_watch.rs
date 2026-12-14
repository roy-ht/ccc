//! MCP の gateway の見張り（docs/ccc2-mcp-gateway.md）。
//!
//! - gateway を使うアカウントで動いていなければ起動する。落ちたら起動し直す（10 分に 3 回まで。同じポートと鍵）
//! - 設定で切られたら止める
//! - 人間のブラウザでの同意が要るサーバーが出たら、Main session に知らせ（`[ccc]`）、macOS の通知・Slack にも出す（中身は出さない）。
//!   同意が済んだら Main session に知らせる（待っていたエージェントに続きを促すため）
//! - 動いている gateway が今のアプリと違うビルド（アプリを作り直した後も古いものが動いている）なら、止めて同じポートと鍵で
//!   起動し直す（起動し直しの回数には数えない。同じアプリの印に対しては 1 回だけ。結果は gw/replaced.json とログ）
//! - 設定の `mcp_quiet` に載せたサーバー（人間が意図して同意していないもの）は、同意が要っても知らせない（起動・つなぎ直しのときも）

use super::alerts::Alerter;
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
    /// 入れ替えを試したときの今のアプリの印（同じ印に対しては試し直さない。アプリを作り直すとまた試す）
    replaced_for: Option<ccc2_gateway::Build>,
}

/// 入れ替えるか（`Some(理由)`）。同じアプリの印に対して一度試していれば入れ替えない。
pub(super) fn replace_reason(
    running: &Status,
    current: Option<&ccc2_gateway::Build>,
    tried: Option<&ccc2_gateway::Build>,
    now: i64,
) -> Option<String> {
    match crate::gateway::freshness(running.build.as_ref(), current, now) {
        crate::gateway::Freshness::Stale(why) => {
            (tried.is_none() || tried != current).then_some(why)
        }
        _ => None,
    }
}

/// 同意が要るサーバー（`<plugin>/<server>`）を、知らせるものと知らせを止めたもの（`mcp_quiet`）に分ける。
pub(super) fn consent_lists(
    s: &Status,
    account: &crate::config::Account,
) -> (Vec<String>, Vec<String>) {
    s.servers
        .iter()
        .filter(|x| matches!(x.auth, Auth::NeedsConsent { .. } | Auth::Pending { .. }))
        .map(|x| (x.key().label(), account.mcp_quiet_for(&x.plugin, &x.server)))
        .fold((vec![], vec![]), |(mut tell, mut hush), (k, q)| {
            if q {
                hush.push(k)
            } else {
                tell.push(k)
            }
            (tell, hush)
        })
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
            self.settle_consent(&[], &[]);
            return;
        }
        self.gw.stopped_for_off = false;
        let Some(status) = status else {
            self.start_gateway();
            return;
        };
        if self.replace_if_stale(&status) {
            return;
        }
        let (open, hushed) = consent_lists(&status, &self.account);
        self.settle_consent(&open, &hushed);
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

    /// 今のアプリと違うビルドの gateway なら入れ替える（裏のスレッドで）。入れ替えを始めたら true。
    fn replace_if_stale(&mut self, status: &Status) -> bool {
        if self.gw.starting.load(Ordering::SeqCst) {
            return false;
        }
        let current = crate::gateway::current_build();
        let Some(why) = replace_reason(
            status,
            current.as_ref(),
            self.gw.replaced_for.as_ref(),
            ccc2_board::now_ms(),
        ) else {
            return false;
        };
        self.gw.replaced_for = current;
        self.gw.started = true;
        self.gw.starting.store(true, Ordering::SeqCst);
        self.log(format!(
            "MCP の gateway（pid {}）は今のアプリと違うビルドなので入れ替えます: {why}",
            status.pid
        ));
        let (paths, account, flag, old_pid) = (
            self.paths.clone(),
            self.account.clone(),
            self.gw.starting.clone(),
            status.pid,
        );
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let r = crate::gateway::replace(&paths, &account, old_pid, Duration::from_secs(10));
            let rec = crate::gateway::Replaced {
                at: ccc2_board::now_ms(),
                ok: r.is_ok(),
                why,
                error: r.as_ref().err().cloned(),
                old_pid,
                new_pid: r.as_ref().map(|s| s.pid).unwrap_or(0),
            };
            let mut line = rec.line();
            if let Err(e) = rec.write(&paths) {
                line.push_str(&format!("（記録を書けません: {e}）"));
            }
            shared.lock().unwrap().log(line);
            flag.store(false, Ordering::SeqCst);
        });
        true
    }

    /// 同意が要るサーバーの知らせ（Main session・通知）を、今の状態に合わせる。
    fn settle_consent(&mut self, open: &[String], hushed: &[String]) {
        let mut seen = std::mem::take(&mut self.gw.consent);
        let r = settle_consent(&self.alerter(), &mut seen, open, hushed);
        self.gw.consent = seen;
        if let Err(e) = r {
            self.log(format!("MCP の同意の知らせを書けません: {e}"));
        }
    }
}

/// 同意の知らせを `open`（知らせるサーバー。知らせを止めたものは入れない）に合わせる。
/// 新しく出たものは Main session への `[ccc]` と通知（macOS・Slack）、消えたものは「済みました」と通知の片付け。
/// `seen` は前の回に知らせたサーバー（書き換える）。`hushed` は同意待ちのまま知らせを止めたもの
/// （前に知らせていても「済みました」とは言わずに、黙って外す）。
pub(super) fn settle_consent(
    al: &Alerter,
    seen: &mut HashSet<String>,
    open: &[String],
    hushed: &[String],
) -> Result<(), String> {
    seen.retain(|k| !hushed.contains(k));
    let added: Vec<String> = open
        .iter()
        .filter(|k| !seen.contains(*k))
        .cloned()
        .collect();
    let done: Vec<String> = seen.iter().filter(|k| !open.contains(k)).cloned().collect();
    for k in open {
        al.raise(
            format!("mcp-auth:{k}"),
            NotifyEvent::McpAuth,
            &Subject::Account,
            false,
        );
    }
    if let Ok(list) = al.board.notifications_open() {
        for n in list
            .iter()
            .filter(|n| n.event == NotifyEvent::McpAuth)
            // 知らせを止めたものでも、Main session が mcp_auth_request で頼んだ知らせは同意が済むまで残す
            .filter(|n| {
                !open
                    .iter()
                    .chain(hushed)
                    .any(|k| n.key == format!("mcp-auth:{k}"))
            })
        {
            let _ = al.board.notification_resolve(n.id);
        }
    }
    *seen = open.iter().cloned().collect();
    if let Some(text) = consent_message(&added, &done) {
        let m = crate::msg::ccc_msg(None, MessageKind::System, text).notify(true);
        al.board.add_message(&m).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccc2_gateway::{Conn, ServerStatus};

    /// 見張りの判断: 今のアプリと違うビルドなら入れ替える。同じアプリの印で一度試したら試し直さない
    /// （入れ替えても古いままのときに繰り返さない）。アプリを作り直せばまた試す
    #[test]
    fn stale_gateway_is_replaced_once_per_app_build() {
        let now = 1_800_000_000_000;
        let app = |size| ccc2_gateway::Build {
            exe: "/Applications/ccc2.app/Contents/MacOS/ccc2".into(),
            size,
            mtime: now - 60_000,
            version: "0.1.0".into(),
        };
        let old = Status {
            pid: 9,
            ..Default::default()
        };
        let cur = app(100);
        let why = replace_reason(&old, Some(&cur), None, now).unwrap();
        assert!(why.contains("古いビルド"));
        assert!(replace_reason(&old, Some(&cur), Some(&cur), now).is_none());
        assert!(replace_reason(&old, Some(&app(101)), Some(&cur), now).is_some());
        let same = Status {
            build: Some(cur.clone()),
            ..old.clone()
        };
        assert!(replace_reason(&same, Some(&cur), None, now).is_none());
        assert!(replace_reason(&old, None, None, now).is_none());
    }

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
        let account = crate::config::Account::new("work", 0);
        assert_eq!(consent_lists(&s, &account).0, vec!["acme-bridge/wiki"]);
        let m = consent_message(&["acme-bridge/wiki".into()], &[]).unwrap();
        assert!(m.contains("acme-bridge/wiki") && m.contains("ブラウザで同意する"));
        let m = consent_message(&[], &["acme-bridge/wiki".into()]).unwrap();
        assert!(m.contains("同意が済みました"));
        assert!(consent_message(&[], &[]).is_none());
    }

    fn waiting(plugin: &str, server: &str) -> ServerStatus {
        ServerStatus {
            plugin: plugin.into(),
            server: server.into(),
            auth: Auth::NeedsConsent { reason: "x".into() },
            ..Default::default()
        }
    }

    /// Main session に知らせるやり取り（[ccc] で届くもの）の本文。
    fn told(board: &Board) -> Vec<String> {
        board
            .messages_after(0, 100)
            .unwrap()
            .into_iter()
            .filter(|m| m.notify_main != 0)
            .map(|m| m.body)
            .collect()
    }

    /// 知らせを止めたサーバー（mcp_quiet。サーバーごと・plugin ごと）は、同意待ちでも Main session に [ccc] を送らず、
    /// 通知の台帳にも出さない。止めていないものは今までどおり知らせる
    #[test]
    fn quiet_servers_are_not_told_to_the_main_session() {
        let board = Board::open_in_memory().unwrap();
        let al = Alerter {
            board: &board,
            account_id: "work",
            account_label: "work",
            hide_titles: false,
        };
        let mut account = crate::config::Account::new("work", 0);
        account.mcp_quiet = vec!["acme-chat/*".into(), "acme-bridge/wiki".into()];
        let s = Status {
            servers: vec![
                waiting("acme-chat", "chat"),
                waiting("acme-chat", "files"),
                waiting("acme-bridge", "wiki"),
                waiting("acme-bridge", "db"),
            ],
            ..Default::default()
        };
        let mut seen = HashSet::new();
        // 起動の後の最初の見回り
        let open = consent_lists(&s, &account).0;
        assert_eq!(open, vec!["acme-bridge/db"]);
        settle_consent(&al, &mut seen, &open, &[]).unwrap();
        let out = told(&board);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].contains("acme-bridge/db"), "{}", out[0]);
        assert!(!out[0].contains("acme-chat") && !out[0].contains("acme-bridge/wiki"));
        let keys: Vec<String> = board
            .notifications_open()
            .unwrap()
            .into_iter()
            .map(|n| n.key)
            .collect();
        assert_eq!(keys, vec!["mcp-auth:acme-bridge/db"]);

        // 知らせた後に止めた: 「済みました」とは言わない（同意は済んでいない）
        account.mcp_quiet.push("acme-bridge/db".into());
        let (open, hushed) = consent_lists(&s, &account);
        assert!(open.is_empty());
        assert_eq!(hushed.len(), 4);
        settle_consent(&al, &mut seen, &open, &hushed).unwrap();
        assert!(seen.is_empty());
        assert_eq!(told(&board).len(), 1, "済みましたを送らない");
        // 止めたサーバーの知らせ（mcp_auth_request で頼んだもの）は、同意待ちの間は片付けない。済めば片付ける
        assert_eq!(board.notifications_open().unwrap().len(), 1);
        let s2 = Status {
            servers: vec![ServerStatus {
                auth: Auth::Ok { expires_at: None },
                ..waiting("acme-bridge", "db")
            }],
            ..Default::default()
        };
        let (open, hushed) = consent_lists(&s2, &account);
        settle_consent(&al, &mut seen, &open, &hushed).unwrap();
        assert!(board.notifications_open().unwrap().is_empty());
        assert_eq!(told(&board).len(), 1);

        // gateway が起動し直して（つなぎ直し）同じ状態を書いても、止めたものは知らせない
        let mut seen = HashSet::new();
        let before = told(&board).len();
        let (open, hushed) = consent_lists(&s, &account);
        settle_consent(&al, &mut seen, &open, &hushed).unwrap();
        assert_eq!(told(&board).len(), before);
    }
}
