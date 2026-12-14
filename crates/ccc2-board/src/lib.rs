//! Task Board の保存層。
//!
//! ccc2 本体（GUI とオーケストレーター）と、エージェント向け MCP サーバーの両方が
//! 同じ SQLite ファイルを開く。書き込みは WAL で並行に行い、相手の書き込みは
//! `data_version` の変化で気づく（`Board::data_version`）。

mod artifact;
pub mod background;
pub mod chat;
pub mod chat_search;
mod cleanup;
mod criteria;
mod db;
mod decision;
mod epic;
pub mod exchange;
mod feature;
pub mod files;
pub mod github;
mod keepalive;
mod level;
pub mod memory;
mod message;
mod meta;
mod migrate;
#[macro_use]
mod model;
pub mod form;
mod notification;
pub mod plugins;
pub mod pr_assets;
pub mod pr_comments;
pub mod pr_review;
pub mod pr_verdict;
pub mod price;
mod project;
mod review;
mod schema;
mod stack;
mod task;
pub mod text;
pub mod topic;
mod usage;

pub use background::{BgKind, BgTask};
pub use chat::{
    ChatMessage, ChatRole, ChatStore, Part, SystemKind, split_reminders, strip_pasted_tags,
    without_reminders,
};
pub use cleanup::{bad_cleanup_pattern, cleanup_matches, cleanup_matches_any};
pub use epic::{AUTO_RESUME_LIMIT, auto_resume_blocker, bad_branch_name, finished_epic_text};
pub use exchange::{Exchange, Link, LinkOrigin};
pub use form::{Form, FormAnswer, FormSpec, FormState, Pick, QuestionKind, SectionAnswer};
pub use github::{
    DraftKind, DraftState, GithubSettings, NewPrDraft, PrDraft, PrRead, PrThread, SendRequest,
    ThreadIn,
};
pub use level::Level;
pub use memory::{CommonRules, MemoryItem, RuleScope, RuleTarget};
pub use model::*;
pub use notification::{DISMISSED, Dest, NewNotification, Notification, NotifyEvent, SKIPPED};
pub use pr_review::{
    FetchState, NewReviewComment, PrInfoData, PrReviewTarget, ReviewComment, ReviewDraft,
    ReviewDraftState, ReviewEvent, ReviewSendRequest, Side,
};
pub use project::{INSTRUCTIONS_MAX_CHARS, check_local_dir, check_local_dir_place};
pub use review::{line_comments_text, valid_review_url};
pub use stack::branch_label;

use db::{query_list, query_one};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Db(rusqlite::Error),
    NotFound(String),
    Invalid(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Db(e) => write!(f, "db: {e}"),
            Error::NotFound(s) => write!(f, "not found: {s}"),
            Error::Invalid(s) => write!(f, "invalid: {s}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub struct Board {
    conn: Connection,
}

impl Board {
    pub fn open(path: &Path) -> Result<Self> {
        db::open_file(path, Some(schema::FIRST_VERSION), Self::init)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    /// 読むだけで開く（別のアカウントの Task Board を読むとき）。版が古ければ Err。
    /// seatbelt の中（-wal・-shm を作れない）で、書き手が閉じていて -wal が無ければ、本体だけを読む（`immutable=1`）。
    /// 書き手が閉じたときは -wal を本体へ書き戻して消すので、本体だけで最新になる。
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let open = |conn: Connection| -> Result<(Connection, i64)> {
            conn.busy_timeout(db::BUSY_TIMEOUT)?;
            let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            Ok((conn, v))
        };
        let wal = std::path::PathBuf::from(format!("{}-wal", path.display()));
        let (conn, v) = match Connection::open_with_flags(path, flags)
            .map_err(Error::from)
            .and_then(open)
        {
            Ok(x) => x,
            Err(e) if !path.is_file() || wal.exists() => return Err(e),
            Err(_) => open(Connection::open_with_flags(
                immutable_uri(path),
                flags | rusqlite::OpenFlags::SQLITE_OPEN_URI,
            )?)?,
        };
        if v < schema::VERSION {
            return Err(Error::Invalid(
                "Task Board のバージョンが古いため読めません（そのアカウントを一度 ccc2 で開くと新しくなります）".into(),
            ));
        }
        Ok(Board { conn })
    }

    fn init(conn: Connection) -> Result<Self> {
        db::use_wal(&conn)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        schema::LAYOUT.apply(&conn)?;
        let b = Board { conn };
        b.fill_api_costs()?;
        Ok(b)
    }

    /// 書き込みをまとめる。`f` が Err を返したら（途中までの書き込みも含めて）何も残さない。
    /// 入れ子にしてよい（中の Board の関数が自分でまとめている書き込みも、外側と一緒に取り消される）。
    pub fn transaction<T, E: From<Error>>(
        &self,
        f: impl FnOnce() -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        // 外側では、あとで書き込みに切り替えるときに待たされて失敗しないよう、初めから書き込みの錠を取る
        let tx = if self.conn.is_autocommit() {
            Tx::begin(&self.conn, "BEGIN IMMEDIATE", "COMMIT", "ROLLBACK")?
        } else {
            self.tx()?
        };
        let out = f()?;
        tx.commit()?;
        Ok(out)
    }

    /// Board の中で書き込みをまとめる。SAVEPOINT なので、`transaction` の中からも呼べる。
    pub(crate) fn tx(&self) -> Result<Tx<'_>> {
        Tx::begin(
            &self.conn,
            "SAVEPOINT ccc2_tx",
            "RELEASE ccc2_tx",
            "ROLLBACK TO ccc2_tx; RELEASE ccc2_tx",
        )
    }

    /// 他の接続が書き込むと変わる値。UI はこれを見て読み直す。
    pub fn data_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }
}

/// まとめた書き込み。`commit` しないまま捨てると、中の書き込みを取り消す。
pub(crate) struct Tx<'a> {
    conn: &'a Connection,
    commit: &'static str,
    rollback: &'static str,
    done: bool,
}

impl<'a> Tx<'a> {
    fn begin(
        conn: &'a Connection,
        begin: &str,
        commit: &'static str,
        rollback: &'static str,
    ) -> Result<Self> {
        conn.execute_batch(begin)?;
        Ok(Tx {
            conn,
            commit,
            rollback,
            done: false,
        })
    }

    pub(crate) fn commit(mut self) -> Result<()> {
        self.conn.execute_batch(self.commit)?;
        self.done = true;
        Ok(())
    }
}

impl std::ops::Deref for Tx<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.conn
    }
}

impl Drop for Tx<'_> {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.conn.execute_batch(self.rollback);
        }
    }
}

#[cfg(test)]
mod tests;

/// 人間か Main session が操作した記録。人間なら判断として残し、Main session に知らせる。
fn by_message(
    epic_id: Option<i64>,
    by: &str,
    body: String,
    reference: Option<String>,
) -> NewMessage {
    let human = by == "human";
    NewMessage {
        epic_id,
        kind: if human {
            MessageKind::Judgment
        } else {
            MessageKind::System
        },
        author: by.into(),
        body,
        reference,
        notify_main: human,
    }
}

/// やり取りに書く、操作した人の呼び名。
fn who_label(by: &str) -> &'static str {
    if by == "human" {
        "人間"
    } else {
        "Main session"
    }
}

/// 本体だけを読む SQLite の URI（`file:<パス>?immutable=1`。パスの記号は % で逃がす）。
fn immutable_uri(path: &Path) -> String {
    let mut s = String::from("file:");
    for b in path.display().to_string().bytes() {
        if b.is_ascii_alphanumeric() || b"/._-~".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s.push_str("?immutable=1");
    s
}

#[cfg(test)]
mod read_only_tests {
    use super::*;

    #[test]
    fn immutable_uri_escapes_symbols() {
        assert_eq!(
            immutable_uri(Path::new("/a b/c?#%.db")),
            "file:/a%20b/c%3F%23%25.db?immutable=1"
        );
    }
}
