//! 人間への状態の通知: 出来事を拾って台帳に書き、片付いたものに印を付け、macOS の通知と Slack へ配る。
//!
//! - 拾う元: Epic の状態（確認待ち・完了・失敗・中止）、やり取り（相談・レビューの依頼・マージの結果）、
//!   Change の状態（マージの確認待ち）、Change の衝突、このスレッドが直接知ったこと（権限の確認・質問で止まった、
//!   Main session が止まった、worktree を片付けずに残した、認証切れ）
//! - 使い始めたとき（台帳の続きの印が無いとき）は、今ある状態を黙って台帳に書くだけにする（古い出来事を知らせない）
//! - 文は crate::alerts::sentence（Epic の番号と題名・状態だけ。本文などの中身は入れない）
//! - 題名は Project の設定（notify_title_off）か、アカウントのレベル S なら入れない

use super::*;
use crate::alerts::{self, MacAlert, Subject};
use crate::config::NotifySettings;
use ccc2_board::{DISMISSED, Dest, NewNotification, Notification, NotifyEvent, SKIPPED};

const ALERT_EVERY: Duration = Duration::from_secs(2);
/// やり取りを読み進めた位置（meta の key）。
const CURSOR: &str = "notify_cursor";
/// 1 回に読むやり取りの数。
const BATCH: i64 = 500;
/// 要判断の出来事を、Epic の状態が追いつく前に片付けてしまわないための猶予。
const GRACE_MS: i64 = 5_000;
/// 一度にこれより多い macOS の通知は、1 つにまとめる。
const MAC_BURST: usize = 4;
/// 片付いた行を残しておく長さ。
const KEEP_MS: i64 = 7 * 24 * 3600 * 1000;

/// 片付いたか（台帳の行と、今の Board の状態から決める）。テストのため Orchestrator から切り離す。
pub(super) fn is_resolved(board: &Board, n: &Notification, now: i64) -> bool {
    use NotifyEvent as E;
    let epic = || n.epic_id.and_then(|id| board.get_epic(id).ok());
    match n.event {
        E::EpicReported | E::EpicDone | E::EpicFailed | E::EpicCancelled => {
            // key は epic:<番号>:<状態>
            let want = n.key.rsplit(':').next().and_then(EpicState::parse);
            epic().is_none_or(|e| Some(e.state) != want)
        }
        E::Ask | E::Permission | E::Question => {
            now - n.created_at > GRACE_MS
                && epic().is_none_or(|e| e.state != EpicState::NeedsDecision)
        }
        E::Review => n
            .key
            .strip_prefix("review:")
            .and_then(|r| r.parse().ok())
            .and_then(|id| board.get_review(id).ok())
            .is_none_or(|r| r.state != ReviewState::Requested),
        E::BundleProposed => n
            .key
            .strip_prefix("held:change:")
            .and_then(|c| c.parse().ok())
            .and_then(|id| board.get_change(id).ok())
            .is_none_or(|c| c.state != ChangeState::Held),
        E::Conflict => match n.key.strip_prefix("conflict:change:") {
            Some(c) => c
                .parse()
                .ok()
                .and_then(|id| board.get_change(id).ok())
                .is_none_or(|c| c.conflict.is_none()),
            None => true,
        },
        E::WorktreeKept => epic().is_none_or(|e| {
            !e.state.is_finished()
                || e.workdir
                    .as_deref()
                    .is_none_or(|w| !std::path::Path::new(w).exists())
        }),
        // このスレッドが直接片付ける（Main の状態・認証）。結果のお知らせはすぐ片付ける
        E::MainBlocked | E::AuthExpired | E::GithubAuth | E::GithubApproval | E::McpAuth => false,
        E::BundleDone | E::BundleFailed => true,
    }
}

/// Epic の状態から拾う出来事。
fn epic_event(s: EpicState) -> Option<NotifyEvent> {
    match s {
        EpicState::Reported => Some(NotifyEvent::EpicReported),
        EpicState::Done => Some(NotifyEvent::EpicDone),
        EpicState::Failed => Some(NotifyEvent::EpicFailed),
        EpicState::Cancelled => Some(NotifyEvent::EpicCancelled),
        _ => None,
    }
}

/// その先に出すか（設定・片付いたか・Slack を遅らせる時間）。None ならまだ決めない（遅らせている）。
pub(super) fn decide(
    s: &NotifySettings,
    d: Dest,
    n: &Notification,
    has_url: bool,
    now: i64,
) -> Option<bool> {
    if !s.wants(d, n.event) || (d == Dest::Slack && !has_url) {
        return Some(false);
    }
    if n.event.needs_action() && n.resolved_at.is_some() {
        return Some(false); // 出す前に片付いた
    }
    if d == Dest::Slack
        && n.event.needs_action()
        && now - n.created_at < s.slack_delay_min as i64 * 60_000
    {
        return None;
    }
    Some(true)
}

/// Task Board だけを使う通知の処理（オーケストレーターから切り離してテストする）。
pub(super) struct Alerter<'a> {
    pub board: &'a Board,
    /// アカウントの ID（macOS の通知の tag）と表示名（文の先頭）
    pub account_id: &'a str,
    pub account_label: &'a str,
    /// Epic の題名を文に入れない（アカウントのレベル S）
    pub hide_titles: bool,
}

impl Alerter<'_> {
    fn log_err<T, E: std::fmt::Display>(&self, r: Result<T, E>) -> Option<T> {
        r.map_err(|e| eprintln!("ccc2: 通知の台帳に書けません: {e}"))
            .ok()
    }

    /// Epic の Project の名前と、文に入れる Epic の題名（入れないときは None）。
    fn project_and_title(&self, epic_id: i64) -> (Option<String>, Option<String>) {
        let Ok(e) = self.board.get_epic(epic_id) else {
            return (None, None);
        };
        let p = e.project_id.and_then(|p| self.board.get_project(p).ok());
        let title_off = self.hide_titles || p.as_ref().is_some_and(|p| p.notify_title_off);
        (
            p.map(|p| p.name),
            (!title_off).then_some(e.title).filter(|t| !t.is_empty()),
        )
    }

    pub fn epic_subject(&self, id: i64) -> Subject {
        let (project, title) = self.project_and_title(id);
        Subject::Epic { project, id, title }
    }

    fn change_subject(&self, c: &Change) -> Subject {
        match c.epic_id {
            Some(e) => {
                let (project, title) = self.project_and_title(e);
                Subject::Change {
                    project,
                    id: c.id,
                    epic: Some((e, title)),
                }
            }
            None => Subject::Change {
                project: None,
                id: c.id,
                epic: None,
            },
        }
    }

    /// 出来事を台帳に書く（同じ key が片付いていなければ何もしない）。書いた行の番号。
    pub fn raise(
        &self,
        key: String,
        event: NotifyEvent,
        subject: &Subject,
        silent: bool,
    ) -> Option<i64> {
        let (epic_id, bundle_id) = match subject {
            Subject::Epic { id, .. } => (Some(*id), None),
            _ => (None, None),
        };
        let n = NewNotification {
            key,
            event,
            epic_id,
            bundle_id,
            text: alerts::sentence(self.account_label, event, subject),
        };
        self.log_err(self.board.notification_open(&n, silent))
            .flatten()
    }

    /// key の片付いていない行に、片付いた印を付ける。
    pub fn settle(&self, key: &str) {
        if let Ok(open) = self.board.notifications_open() {
            for n in open.iter().filter(|n| n.key == key) {
                self.log_err(self.board.notification_resolve(n.id));
            }
        }
    }

    /// 拾って片付ける（配るのは別）。`auth_blocked` は認証切れで止まっているか。
    pub fn collect(&self, auth_blocked: bool) {
        let silent = match self.board.get_meta(CURSOR) {
            Ok(Some(_)) => false,
            Ok(None) => {
                // 使い始め: 今までのやり取りは読まず、今ある状態は黙って書く
                let last = self.board.last_message_id().unwrap_or(0);
                self.log_err(self.board.set_meta(CURSOR, &last.to_string()));
                true
            }
            Err(_) => return,
        };
        self.collect_messages();
        self.collect_states(silent, auth_blocked);
        self.resolve(now_ms());
    }

    /// 前回の続きから、やり取りを読む。
    fn collect_messages(&self) {
        let after: i64 = self
            .board
            .get_meta(CURSOR)
            .ok()
            .flatten()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let Ok(msgs) = self.board.messages_after(after, BATCH) else {
            return;
        };
        let Some(last) = msgs.last().map(|m| m.id) else {
            return;
        };
        for m in &msgs {
            match (m.kind, m.epic_id) {
                (MessageKind::Ask, Some(e)) => {
                    self.raise(
                        format!("ask:{}", m.id),
                        NotifyEvent::Ask,
                        &self.epic_subject(e),
                        false,
                    );
                }
                (MessageKind::Review, Some(e)) => {
                    if let Some(r) = m.reference.as_deref().filter(|r| r.starts_with("review:")) {
                        self.raise(
                            r.to_string(),
                            NotifyEvent::Review,
                            &self.epic_subject(e),
                            false,
                        );
                    }
                }
                (MessageKind::Report | MessageKind::Decision, _) if m.author == "ccc" => {
                    // マージの結果（マージした・止まっている）。衝突は Change の状態から拾う
                    let Some(c) = m
                        .reference
                        .as_deref()
                        .and_then(|r| r.strip_prefix("change:"))
                        .and_then(|r| r.parse().ok())
                        .and_then(|id| self.board.get_change(id).ok())
                    else {
                        continue;
                    };
                    let ev = match m.kind {
                        MessageKind::Report => NotifyEvent::BundleDone,
                        _ if c.conflict.is_some() || c.state != ChangeState::Stacked => continue,
                        _ if c.blocked.is_some() => NotifyEvent::BundleFailed,
                        _ => continue,
                    };
                    let key = format!("merge-result:{}", m.id);
                    if let Some(id) = self.raise(key, ev, &self.change_subject(&c), false) {
                        // 結果のお知らせは片付けるものが無い
                        self.log_err(self.board.notification_resolve(id));
                    }
                }
                _ => {}
            }
        }
        self.log_err(self.board.set_meta(CURSOR, &last.to_string()));
    }

    /// Epic・Change・認証の状態から拾う。
    fn collect_states(&self, silent: bool, auth_blocked: bool) {
        if let Ok(epics) = self.board.list_epics() {
            for e in &epics {
                if let Some(ev) = epic_event(e.state) {
                    self.raise(
                        format!("epic:{}:{}", e.id, e.state.as_str()),
                        ev,
                        &self.epic_subject(e.id),
                        silent,
                    );
                }
            }
        }
        if let Ok(changes) = self.board.list_changes() {
            for c in changes.iter().filter(|c| c.state == ChangeState::Held) {
                self.raise(
                    format!("held:change:{}", c.id),
                    NotifyEvent::BundleProposed,
                    &self.change_subject(c),
                    silent,
                );
            }
        }
        if let Ok(changes) = self.board.list_changes() {
            for c in changes.iter().filter(|c| c.conflict.is_some()) {
                if let Some(e) = c.epic_id {
                    self.raise(
                        format!("conflict:change:{}", c.id),
                        NotifyEvent::Conflict,
                        &self.epic_subject(e),
                        silent,
                    );
                }
            }
        }
        // GitHub の連携: トークンの取り方の認証（再ログイン・ghtkn の unlock）と、PR の下書きの承認待ち。
        // 文には中身を入れない（どの取り方・どのブランチかも入れない）
        let mut gh_open: Vec<String> = vec![];
        if let Ok(list) = self.board.list_meta(ccc2_board::github::GH_SOURCE) {
            for (k, v) in list {
                let st = serde_json::from_str::<serde_json::Value>(&v).unwrap_or_default();
                if matches!(st["state"].as_str(), Some("needs_login") | Some("ghtkn")) {
                    gh_open.push(format!("github:{k}"));
                }
            }
        }
        if let Ok(drafts) = self.board.all_pr_drafts() {
            let mut fids: Vec<i64> = drafts
                .iter()
                .filter(|d| d.state == DraftState::Draft)
                .map(|d| d.feature_id)
                .collect();
            fids.dedup();
            for f in fids {
                gh_open.push(format!("github-approve:{f}"));
            }
        }
        // 他の人の PR のレビューの下書き: Epic Agent が完了を報告し、PR の今の先頭に対するものなら承認待ち
        if let Ok(targets) = self.board.pr_review_targets() {
            for t in targets {
                let reported = self
                    .board
                    .get_epic(t.epic_id)
                    .is_ok_and(|e| matches!(e.state, EpicState::Reported | EpicState::Done));
                let waiting = self.board.review_draft(t.epic_id).is_ok_and(|d| {
                    d.state == ccc2_board::ReviewDraftState::Draft
                        && !d.revisions.is_empty()
                        && !d.is_stale(&t.data.head_sha)
                });
                if reported && waiting {
                    gh_open.push(format!("github-review:{}", t.epic_id));
                }
            }
        }
        for key in &gh_open {
            let ev = if key.starts_with("github-approve:") || key.starts_with("github-review:") {
                NotifyEvent::GithubApproval
            } else {
                NotifyEvent::GithubAuth
            };
            self.raise(key.clone(), ev, &Subject::Account, silent);
        }
        if let Ok(open) = self.board.notifications_open() {
            for n in open.iter().filter(|n| {
                matches!(
                    n.event,
                    NotifyEvent::GithubAuth | NotifyEvent::GithubApproval
                ) && !gh_open.contains(&n.key)
            }) {
                self.log_err(self.board.notification_resolve(n.id));
            }
        }
        // 認証切れ（全部のエージェントが止まる）
        if auth_blocked {
            self.raise(
                "auth".into(),
                NotifyEvent::AuthExpired,
                &Subject::Account,
                silent,
            );
        } else {
            self.settle("auth");
        }
    }

    fn resolve(&self, now: i64) {
        let Ok(open) = self.board.notifications_open() else {
            return;
        };
        for n in open {
            if is_resolved(self.board, &n, now) {
                self.log_err(self.board.notification_resolve(n.id));
            }
        }
    }

    fn tag_of(&self, n: &Notification) -> String {
        let subject = match (
            n.epic_id,
            n.key
                .strip_prefix("held:change:")
                .and_then(|c| c.parse().ok()),
            n.event,
        ) {
            (Some(e), _, _) => Subject::Epic {
                project: None,
                id: e,
                title: None,
            },
            (_, Some(c), _) => Subject::Change {
                project: None,
                id: c,
                epic: None,
            },
            (_, _, NotifyEvent::MainBlocked) => Subject::Main,
            _ => Subject::Account,
        };
        alerts::tag(self.account_id, &subject, n.id)
    }

    /// macOS の通知の、出す・消すを決めて台帳に印を付ける。
    pub fn plan_mac(&self, s: &NotifySettings, now: i64) -> Vec<MacAlert> {
        let mut show: Vec<MacAlert> = vec![];
        if let Ok(pending) = self.board.notifications_pending(Dest::Mac) {
            for n in pending {
                if decide(s, Dest::Mac, &n, true, now) == Some(true) {
                    show.push(MacAlert::Show {
                        tag: self.tag_of(&n),
                        body: n.text.clone(),
                    });
                    self.log_err(self.board.notification_mark(n.id, Dest::Mac, now));
                } else {
                    self.log_err(self.board.notification_mark(n.id, Dest::Mac, SKIPPED));
                }
            }
        }
        if show.len() > MAC_BURST {
            // 起動し直したときなど、一度にたくさん出さない
            show = vec![MacAlert::Show {
                tag: alerts::tag(self.account_id, &Subject::Account, 0),
                body: format!(
                    "[{}] 通知が {} 件あります（ccc2 の画面で確かめてください）",
                    self.account_label,
                    show.len()
                ),
            }];
        }
        if let Ok(done) = self.board.notifications_to_dismiss() {
            for n in done {
                if n.event.needs_action() {
                    show.push(MacAlert::Dismiss {
                        tag: self.tag_of(&n),
                    });
                }
                self.log_err(self.board.notification_mark(n.id, Dest::Mac, DISMISSED));
            }
        }
        show
    }

    /// Slack に送る文を決めて台帳に印を付ける（遅らせているものは残す）。
    pub fn plan_slack(&self, s: &NotifySettings, has_url: bool, now: i64) -> Vec<String> {
        let Ok(pending) = self.board.notifications_pending(Dest::Slack) else {
            return vec![];
        };
        let mut lines = vec![];
        for n in pending {
            match decide(s, Dest::Slack, &n, has_url, now) {
                Some(true) => {
                    lines.push(n.text.clone());
                    self.log_err(self.board.notification_mark(n.id, Dest::Slack, now));
                }
                Some(false) => {
                    self.log_err(self.board.notification_mark(n.id, Dest::Slack, SKIPPED));
                }
                None => {}
            }
        }
        lines
    }

    /// まだ Slack の先を決めていない出来事があるか（あるときだけ URL があるかを確かめる）。
    pub fn slack_pending(&self) -> bool {
        self.board
            .notifications_pending(Dest::Slack)
            .is_ok_and(|v| !v.is_empty())
    }

    /// Prune
    pub fn prune(&self, now: i64) {
        self.log_err(self.board.notifications_prune(now - KEEP_MS));
    }
}

impl Orchestrator {
    pub(super) fn alerter(&self) -> Alerter<'_> {
        Alerter {
            board: &self.board,
            account_id: &self.account.id,
            account_label: self.account.label(),
            hide_titles: self.account.level == ccc2_board::Level::S,
        }
    }

    pub(super) fn raise(&self, key: String, event: NotifyEvent, subject: &Subject, silent: bool) {
        self.alerter().raise(key, event, subject, silent);
    }

    pub(super) fn epic_subject(&self, id: i64) -> Subject {
        self.alerter().epic_subject(id)
    }

    /// 定期処理: 拾う → 片付ける → 配る。
    pub(super) fn alerts(&mut self) {
        if !due(&mut self.last_alerts, ALERT_EVERY) {
            return;
        }
        let settings = crate::config::notify_settings_at(&crate::config::root());
        let now = now_ms();
        let prune = due(&mut self.last_alert_prune, Duration::from_secs(3600));
        let a = self.alerter();
        a.collect(self.auth.blocks());
        let mac = a.plan_mac(&settings, now);
        // URL があるかは送る出来事があるときだけ確かめる（Keychain を読むのはプロセスで 1 回）
        let has_url = settings.slack
            && a.slack_pending()
            && ccc2_secrets::Store::default()
                .slack_webhook()
                .is_ok_and(|u| u.is_some());
        let lines = a.plan_slack(&settings, has_url, now);
        if prune {
            a.prune(now);
        }
        if !mac.is_empty() {
            self.shared().mac_alerts.extend(mac);
        }
        if lines.is_empty() {
            return;
        }
        let shared = self.shared.clone();
        let count = lines.len();
        alerts::send_slack(
            lines,
            Box::new(move |r| {
                if let Err(e) = r {
                    // 理由だけを残す（URL・文は残さない）。送れなくても ccc2 の動作は止めない
                    shared
                        .lock()
                        .unwrap()
                        .log(format!("Slack へ通知（{count} 件）を送れませんでした: {e}"));
                }
            }),
        );
    }

    /// Main session の状態から、止まった・動き出したを台帳に書く。
    pub(super) fn alert_main_status(&self, status: Option<&Status>) {
        let a = self.alerter();
        // ログインのエラーの印（kind=auth）は確認待ちではない（認証の扱いに任せる。runtime.rs の epic_status と同じ）
        if status.is_some_and(|s| {
            s.state == "blocked" && !crate::prompt::is_login_error(s.kind.as_deref())
        }) {
            a.raise(
                "main-blocked".into(),
                NotifyEvent::MainBlocked,
                &Subject::Main,
                false,
            );
        } else {
            a.settle("main-blocked");
        }
    }
}
