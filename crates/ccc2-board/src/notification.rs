//! 人間への通知の台帳（macOS の通知・Slack の Webhook）。
//!
//! - 出来事 1 つにつき 1 行。`key` が同じで片付いていない行は 1 つだけ（重ねて通知しない）
//! - 通知の先ごとに、出した時刻を書く（負の値は「出さないと決めた」印: 設定で切っている・出す前に片付いた など）
//! - 片付いたら（Epic が実行中に戻った・承認した など）`resolved_at` を書く。macOS の通知は消す
//! - 文（`text`）は「どのアカウントの、どの Project の、どの番号（と Epic の題名）が、どんな状態か」だけ。中身は入れない

use super::*;
use rusqlite::Row;
use serde::{Deserialize, Serialize};

text_enum!(NotifyEvent {
    EpicReported => "epic_reported", "確認待ち（完了の報告）";
    EpicDone => "epic_done", "Epic の完了";
    EpicFailed => "epic_failed", "Epic の失敗";
    EpicCancelled => "epic_cancelled", "Epic の中止";
    Ask => "ask", "相談";
    Permission => "permission", "権限の確認";
    Question => "question", "人間への質問";
    Review => "review", "レビューの依頼";
    MainBlocked => "main_blocked", "Main session の確認・質問";
    // 名前（保存する値）は前の Bundle のもののまま（通知の設定を引き継ぐため）
    BundleProposed => "bundle_proposed", "マージの確認待ち";
    BundleDone => "bundle_done", "マージの完了";
    BundleFailed => "bundle_failed", "マージの失敗";
    Conflict => "conflict", "衝突";
    WorktreeKept => "worktree_kept", "worktree の片付けの判断待ち";
    AuthExpired => "auth_expired", "認証切れ";
    GithubAuth => "github_auth", "GitHub の認証";
    GithubApproval => "github_approval", "PR の送信の承認待ち";
    McpAuth => "mcp_auth", "MCP の同意";
});

impl NotifyEvent {
    /// 人間が何かしないと進まないもの（片付いたら通知を消す。片付いてから出すことはしない）。
    pub fn needs_action(self) -> bool {
        !matches!(
            self,
            NotifyEvent::EpicDone
                | NotifyEvent::EpicFailed
                | NotifyEvent::EpicCancelled
                | NotifyEvent::BundleDone
                | NotifyEvent::BundleFailed
        )
    }
}

/// 通知の先。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dest {
    Mac,
    Slack,
}

impl Dest {
    fn column(self) -> &'static str {
        match self {
            Dest::Mac => "mac_at",
            Dest::Slack => "slack_at",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub id: i64,
    pub key: String,
    pub event: NotifyEvent,
    pub epic_id: Option<i64>,
    pub bundle_id: Option<i64>,
    pub text: String,
    pub created_at: i64,
    pub mac_at: Option<i64>,
    pub slack_at: Option<i64>,
    pub resolved_at: Option<i64>,
}

impl Notification {
    const COLUMNS: &'static str =
        "id, key, event, epic_id, bundle_id, text, created_at, mac_at, slack_at, resolved_at";

    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let event: String = r.get(2)?;
        Ok(Notification {
            id: r.get(0)?,
            key: r.get(1)?,
            event: NotifyEvent::parse(&event).unwrap_or(NotifyEvent::Ask),
            epic_id: r.get(3)?,
            bundle_id: r.get(4)?,
            text: r.get(5)?,
            created_at: r.get(6)?,
            mac_at: r.get(7)?,
            slack_at: r.get(8)?,
            resolved_at: r.get(9)?,
        })
    }

    pub fn sent_at(&self, d: Dest) -> Option<i64> {
        match d {
            Dest::Mac => self.mac_at,
            Dest::Slack => self.slack_at,
        }
    }
}

/// 新しく台帳に書く出来事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewNotification {
    pub key: String,
    pub event: NotifyEvent,
    pub epic_id: Option<i64>,
    pub bundle_id: Option<i64>,
    pub text: String,
}

/// 「出さないと決めた」印（`mac_at` / `slack_at` に書く）。
pub const SKIPPED: i64 = -1;
/// 片付いたので macOS の通知を消した印（`mac_at` に書く）。
pub const DISMISSED: i64 = -2;

impl Board {
    /// 出来事を台帳に書く。同じ key の片付いていない行があれば何もしない（None）。
    /// `silent` なら、どの先にも出さない印を付けて書く（使い始めたときに、今ある状態を知らせないため）。
    pub fn notification_open(&self, n: &NewNotification, silent: bool) -> Result<Option<i64>> {
        let mark = silent.then_some(SKIPPED);
        let added = self.conn.execute(
            "INSERT OR IGNORE INTO notifications (key, event, epic_id, bundle_id, text, created_at, mac_at, slack_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![n.key, n.event.as_str(), n.epic_id, n.bundle_id, n.text, now_ms(), mark],
        )?;
        Ok((added > 0).then(|| self.conn.last_insert_rowid()))
    }

    /// 片付いていない行。
    pub fn notifications_open(&self) -> Result<Vec<Notification>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM notifications WHERE resolved_at IS NULL ORDER BY id",
                Notification::COLUMNS
            ),
            [],
            Notification::from_row,
        )
    }

    /// その先にまだ出していない行（片付いたものも含む。出すかは呼ぶ側が決める）。
    pub fn notifications_pending(&self, d: Dest) -> Result<Vec<Notification>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM notifications WHERE {} IS NULL ORDER BY id",
                Notification::COLUMNS,
                d.column()
            ),
            [],
            Notification::from_row,
        )
    }

    /// 片付いた後、まだ消していない macOS の通知（出したもの）。
    pub fn notifications_to_dismiss(&self) -> Result<Vec<Notification>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM notifications WHERE resolved_at IS NOT NULL AND mac_at > 0 ORDER BY id",
                Notification::COLUMNS
            ),
            [],
            Notification::from_row,
        )
    }

    /// 出した（`at` > 0）・出さないと決めた（`SKIPPED`）印を書く。
    pub fn notification_mark(&self, id: i64, d: Dest, at: i64) -> Result<()> {
        self.conn.execute(
            &format!("UPDATE notifications SET {} = ?2 WHERE id = ?1", d.column()),
            params![id, at],
        )?;
        Ok(())
    }

    pub fn notification_get(&self, id: i64) -> Result<Notification> {
        query_one(
            &self.conn,
            &format!(
                "SELECT {} FROM notifications WHERE id = ?1",
                Notification::COLUMNS
            ),
            [id],
            Notification::from_row,
            || format!("notification #{id}"),
        )
    }

    /// 片付いた印を書く。
    pub fn notification_resolve(&self, id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE notifications SET resolved_at = ?2 WHERE id = ?1 AND resolved_at IS NULL",
            params![id, now_ms()],
        )?;
        Ok(())
    }

    /// 片付いた行のうち、`before` より前に片付いたものを消す（台帳を大きくしない）。
    /// 消したい macOS の通知が残っている行（要対応で、まだ消していない）は残す。
    pub fn notifications_prune(&self, before: i64) -> Result<usize> {
        let info: Vec<String> = NotifyEvent::ALL
            .iter()
            .filter(|e| !e.needs_action())
            .map(|e| format!("'{}'", e.as_str()))
            .collect();
        Ok(self.conn.execute(
            &format!(
                "DELETE FROM notifications WHERE resolved_at IS NOT NULL AND resolved_at < ?1
                   AND (mac_at IS NULL OR mac_at <= 0 OR event IN ({}))",
                info.join(", ")
            ),
            [before],
        )?)
    }
}
