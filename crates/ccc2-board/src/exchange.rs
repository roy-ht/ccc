//! アカウントをまたぐ連携の台帳（`~/.ccc2/exchange.db`）。
//!
//! アカウントの Task Board は互いに分けたまま、引き継ぎと請け負いだけをここに記録する。
//! 1 件の連携は「元のアカウントのタスク（source）」の仕事の一部を「受けるアカウント（worker）」が
//! 自分の Task Board のタスクとして行う、という結び付き。
//!
//! 情報の流れの決まり（レベルは低い順に B → A → S）:
//! - 内容を読めるのは、相手のレベルが自分以下のとき（同じレベル同士は読める）
//! - 内容を書けるのは、相手のレベルが自分以上のとき（同じレベル同士は書ける）
//! - したがって受ける側は、必ず元と同じか上のレベル
//! - 受ける側から元へは、状態（受付・実行中・完了など）だけを返す。依頼の本文は元が書いたものだけを持つ

use crate::{Error, Result, now_ms};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// レベルの順位（B=1, A=2, S=3）。知らない値は最も低いものとして扱う。
pub fn level_rank(level: &str) -> u8 {
    match level.trim().to_ascii_uppercase().as_str() {
        "S" => 3,
        "A" => 2,
        _ => 1,
    }
}

/// `me` のレベルから `other` の内容を読めるか。
pub fn can_read(me: &str, other: &str) -> bool {
    level_rank(other) <= level_rank(me)
}

/// `me` のレベルから `other` へ内容を書けるか（引き継ぎを頼めるか）。
pub fn can_write(me: &str, other: &str) -> bool {
    level_rank(other) >= level_rank(me)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkOrigin {
    /// 元のアカウントが頼んだ（依頼の本文あり）
    Handoff,
    /// 受けるアカウントが自分から請け負った（本文なし）
    Take,
}

impl LinkOrigin {
    fn as_str(self) -> &'static str {
        match self {
            LinkOrigin::Handoff => "handoff",
            LinkOrigin::Take => "take",
        }
    }
    fn parse(s: &str) -> Self {
        if s == "take" {
            LinkOrigin::Take
        } else {
            LinkOrigin::Handoff
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            LinkOrigin::Handoff => "引き継ぎ",
            LinkOrigin::Take => "請け負い",
        }
    }
}

/// 連携の状態。受けた後は、受ける側のタスクの状態をそのまま映す。
pub const LINK_STATES: &[(&str, &str)] = &[
    ("requested", "受付待ち"),
    ("declined", "断られた"),
    ("withdrawn", "取り下げ"),
    ("pending", "待機"),
    ("running", "実行中"),
    ("needs_decision", "要判断"),
    ("done", "完了"),
    ("failed", "失敗"),
    ("cancelled", "中止"),
];

pub fn link_state_label(state: &str) -> &str {
    LINK_STATES
        .iter()
        .find(|(s, _)| *s == state)
        .map(|(_, l)| *l)
        .unwrap_or(state)
}

/// もう動かない状態か。
pub fn link_state_closed(state: &str) -> bool {
    matches!(
        state,
        "declined" | "withdrawn" | "done" | "failed" | "cancelled"
    )
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Link {
    pub id: i64,
    pub origin: LinkOrigin,
    pub source_account: String,
    pub source_task_id: Option<i64>,
    pub worker_account: String,
    pub worker_task_id: Option<i64>,
    /// 依頼のタイトルと本文（元のアカウントが書いたもの。請け負いでは空）
    pub title: String,
    pub body: String,
    pub state: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// 元の側に最後に知らせた状態
    pub source_seen: Option<String>,
}

impl Link {
    const COLUMNS: &'static str =
        "id, origin, source_account, source_task_id, worker_account, worker_task_id,
        title, body, state, created_at, updated_at, source_seen";

    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let origin: String = r.get(1)?;
        Ok(Link {
            id: r.get(0)?,
            origin: LinkOrigin::parse(&origin),
            source_account: r.get(2)?,
            source_task_id: r.get(3)?,
            worker_account: r.get(4)?,
            worker_task_id: r.get(5)?,
            title: r.get(6)?,
            body: r.get(7)?,
            state: r.get(8)?,
            created_at: r.get(9)?,
            updated_at: r.get(10)?,
            source_seen: r.get(11)?,
        })
    }

    pub fn state_label(&self) -> &str {
        link_state_label(&self.state)
    }

    pub fn is_closed(&self) -> bool {
        link_state_closed(&self.state)
    }
}

const SCHEMA: &str = "
CREATE TABLE links (
    id              INTEGER PRIMARY KEY,
    origin          TEXT NOT NULL,
    source_account  TEXT NOT NULL,
    source_task_id  INTEGER,
    worker_account  TEXT NOT NULL,
    worker_task_id  INTEGER,
    title           TEXT NOT NULL DEFAULT '',
    body            TEXT NOT NULL DEFAULT '',
    state           TEXT NOT NULL,
    -- 受ける側の Main session に依頼を知らせたか
    worker_notified INTEGER NOT NULL DEFAULT 0,
    -- 元の側に最後に知らせた状態
    source_seen     TEXT,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE INDEX links_source ON links(source_account);
CREATE INDEX links_worker ON links(worker_account);
";

pub struct Exchange {
    conn: Connection,
}

impl Exchange {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| Error::Invalid(format!("{}: {e}", dir.display())))?;
        }
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v < 1 {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "user_version", 1)?;
            tx.commit()?;
        }
        Ok(Exchange { conn })
    }

    pub fn data_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }

    fn insert(&self, l: &Link) -> Result<Link> {
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO links (origin, source_account, source_task_id, worker_account, worker_task_id,
                                title, body, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            params![
                l.origin.as_str(),
                l.source_account,
                l.source_task_id,
                l.worker_account,
                l.worker_task_id,
                l.title,
                l.body,
                l.state,
                now
            ],
        )?;
        self.get(self.conn.last_insert_rowid())
    }

    /// 引き継ぎを頼む（元の側が書く）。`levels` は (元のレベル, 受ける側のレベル)。
    #[allow(clippy::too_many_arguments)]
    pub fn request_handoff(
        &self,
        source_account: &str,
        source_level: &str,
        source_task_id: Option<i64>,
        worker_account: &str,
        worker_level: &str,
        title: &str,
        body: &str,
    ) -> Result<Link> {
        if source_account == worker_account {
            return Err(Error::Invalid("自分のアカウントには引き継げません".into()));
        }
        if !can_write(source_level, worker_level) {
            return Err(Error::Invalid(format!(
                "レベル {source_level} からレベル {worker_level} へは引き継げません（内容を下のレベルへ渡すことになるため）"
            )));
        }
        if title.trim().is_empty() {
            return Err(Error::Invalid("title が空です".into()));
        }
        self.insert(&Link {
            id: 0,
            origin: LinkOrigin::Handoff,
            source_account: source_account.into(),
            source_task_id,
            worker_account: worker_account.into(),
            worker_task_id: None,
            title: title.trim().into(),
            body: body.into(),
            state: "requested".into(),
            created_at: 0,
            updated_at: 0,
            source_seen: None,
        })
    }

    /// 請け負う（受ける側が書く。本文は持たない）。
    #[allow(clippy::too_many_arguments)]
    pub fn record_take(
        &self,
        source_account: &str,
        source_level: &str,
        source_task_id: i64,
        worker_account: &str,
        worker_level: &str,
        worker_task_id: i64,
        state: &str,
    ) -> Result<Link> {
        if source_account == worker_account {
            return Err(Error::Invalid(
                "自分のアカウントのタスクは請け負えません".into(),
            ));
        }
        if !can_read(worker_level, source_level) {
            return Err(Error::Invalid(format!(
                "レベル {worker_level} からレベル {source_level} のタスクは読めないため、請け負えません"
            )));
        }
        self.insert(&Link {
            id: 0,
            origin: LinkOrigin::Take,
            source_account: source_account.into(),
            source_task_id: Some(source_task_id),
            worker_account: worker_account.into(),
            worker_task_id: Some(worker_task_id),
            title: String::new(),
            body: String::new(),
            state: state.into(),
            created_at: 0,
            updated_at: 0,
            source_seen: None,
        })
    }

    pub fn get(&self, id: i64) -> Result<Link> {
        self.conn
            .query_row(
                &format!("SELECT {} FROM links WHERE id = ?1", Link::COLUMNS),
                [id],
                Link::from_row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("link #{id}")))
    }

    /// そのアカウントが関わる連携（元・受ける側のどちらでも）。新しい順。
    pub fn for_account(&self, account: &str) -> Result<Vec<Link>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM links WHERE source_account = ?1 OR worker_account = ?1 ORDER BY id DESC",
            Link::COLUMNS
        ))?;
        let rows = st.query_map([account], Link::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// 受ける側が依頼を受けた（自分のタスクを作った）。
    pub fn accept(
        &self,
        id: i64,
        worker_account: &str,
        worker_task_id: i64,
        state: &str,
    ) -> Result<Link> {
        let l = self.get(id)?;
        if l.worker_account != worker_account {
            return Err(Error::Invalid(format!(
                "link #{id} は自分あての依頼ではありません"
            )));
        }
        if l.state != "requested" {
            return Err(Error::Invalid(format!(
                "link #{id} は{}です",
                l.state_label()
            )));
        }
        self.conn.execute(
            "UPDATE links SET worker_task_id = ?2, state = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, worker_task_id, state, now_ms()],
        )?;
        self.get(id)
    }

    /// 受ける側が断る。理由は書かない（内容を元へ渡さないため）。
    pub fn decline(&self, id: i64, worker_account: &str) -> Result<Link> {
        let l = self.get(id)?;
        if l.worker_account != worker_account || l.state != "requested" {
            return Err(Error::Invalid(format!("link #{id} は断れません")));
        }
        self.set_state(id, "declined")
    }

    /// 元の側が取り下げる（まだ受けられていないときだけ）。
    pub fn withdraw(&self, id: i64, source_account: &str) -> Result<Link> {
        let l = self.get(id)?;
        if l.source_account != source_account || l.state != "requested" {
            return Err(Error::Invalid(format!(
                "link #{id} は取り下げられません（受付待ちのものだけ）"
            )));
        }
        self.set_state(id, "withdrawn")
    }

    /// 状態を変える（受ける側のタスクの状態を映すときなど）。変わらなければ何もしない。
    pub fn set_state(&self, id: i64, state: &str) -> Result<Link> {
        self.conn.execute(
            "UPDATE links SET state = ?2, updated_at = ?3 WHERE id = ?1 AND state != ?2",
            params![id, state, now_ms()],
        )?;
        self.get(id)
    }

    /// 受ける側の Main session にまだ知らせていない依頼。
    pub fn unnotified_requests(&self, worker_account: &str) -> Result<Vec<Link>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM links WHERE worker_account = ?1 AND state = 'requested' AND worker_notified = 0 ORDER BY id",
            Link::COLUMNS
        ))?;
        let rows = st.query_map([worker_account], Link::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn mark_worker_notified(&self, id: i64) -> Result<()> {
        self.conn
            .execute("UPDATE links SET worker_notified = 1 WHERE id = ?1", [id])?;
        Ok(())
    }

    /// 元の側にまだ知らせていない状態の変化。
    pub fn unseen_by_source(&self, source_account: &str) -> Result<Vec<Link>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM links WHERE source_account = ?1 AND (source_seen IS NULL OR source_seen != state) ORDER BY id",
            Link::COLUMNS
        ))?;
        let rows = st.query_map([source_account], Link::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn mark_source_seen(&self, id: i64, state: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE links SET source_seen = ?2 WHERE id = ?1",
            params![id, state],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert!(can_read("S", "B") && can_read("A", "A") && !can_read("B", "A"));
        assert!(can_write("B", "S") && can_write("A", "A") && !can_write("S", "A"));
        assert_eq!(level_rank("x"), 1);
    }

    #[test]
    fn handoff_flow() {
        let x = Exchange::open_in_memory().unwrap();
        // 下へは頼めない・自分へは頼めない
        assert!(
            x.request_handoff("a1", "A", Some(1), "b1", "B", "t", "b")
                .is_err()
        );
        assert!(
            x.request_handoff("b1", "B", Some(1), "b1", "B", "t", "b")
                .is_err()
        );
        // 同じレベルへは頼める
        assert!(
            x.request_handoff("b1", "B", None, "b2", "B", "t", "b")
                .is_ok()
        );

        let l = x
            .request_handoff("b1", "B", Some(7), "a1", "A", "調査", "本文")
            .unwrap();
        assert_eq!(x.unnotified_requests("a1").unwrap().len(), 1);
        x.mark_worker_notified(l.id).unwrap();
        assert!(x.unnotified_requests("a1").unwrap().is_empty());
        // 他のアカウントは受けられない
        assert!(x.accept(l.id, "s1", 3, "pending").is_err());
        let l = x.accept(l.id, "a1", 3, "pending").unwrap();
        assert_eq!(l.worker_task_id, Some(3));
        // 受けた後は取り下げも断りもできない
        assert!(x.withdraw(l.id, "b1").is_err());
        assert!(x.decline(l.id, "a1").is_err());

        let unseen = x.unseen_by_source("b1").unwrap();
        assert!(unseen.iter().any(|u| u.id == l.id && u.state == "pending"));
        for u in unseen {
            x.mark_source_seen(u.id, &u.state).unwrap();
        }
        x.set_state(l.id, "done").unwrap();
        let unseen = x.unseen_by_source("b1").unwrap();
        assert_eq!(unseen.len(), 1);
        assert!(unseen[0].is_closed());
    }

    #[test]
    fn take_needs_read_access() {
        let x = Exchange::open_in_memory().unwrap();
        assert!(
            x.record_take("a1", "A", 1, "b1", "B", 2, "pending")
                .is_err()
        );
        let l = x
            .record_take("b1", "B", 1, "s1", "S", 2, "pending")
            .unwrap();
        assert_eq!(l.origin, LinkOrigin::Take);
        assert!(l.body.is_empty());
        assert_eq!(x.for_account("b1").unwrap().len(), 1);
        assert_eq!(x.for_account("s1").unwrap().len(), 1);
    }
}
