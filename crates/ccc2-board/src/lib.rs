//! Task Board の保存層。
//!
//! ccc2 本体（GUI とオーケストレーター）と、エージェント向け MCP サーバーの両方が
//! 同じ SQLite ファイルを開く。書き込みは WAL で並行に行い、相手の書き込みは
//! `data_version` の変化で気づく（`Board::data_version`）。

pub mod chat;
mod cleanup;
pub mod exchange;
pub mod files;
mod level;
pub mod memory;
mod migrate;
mod model;
mod review;
mod schema;
pub mod text;

pub use chat::{ChatMessage, ChatRole, ChatStore};
pub use cleanup::{bad_cleanup_pattern, cleanup_matches, cleanup_matches_any};
pub use exchange::{Exchange, Link, LinkOrigin};
pub use level::Level;
pub use memory::{CommonRules, MemoryItem, RuleScope};
pub use model::*;
pub use review::{line_comments_text, valid_review_url};

use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) type Result<T> = std::result::Result<T, Error>;

/// 統合ツリーの作り直しの頼み（`meta` のキー。後ろにリポジトリの場所が付く）。
const STACK_REBUILD: &str = "stack.rebuild:";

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

const FOCUS_KEY: &str = "main_focus";

/// `path` の SQLite の版が `first` より前（0 は新しいファイルなので除く）なら、
/// `<名前>.v<版>.bak.db` に退避する（-wal / -shm も）。作りの変わった古い DB を消さずに残すため。
pub(crate) fn set_aside_old(path: &Path, first: i64) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let v: i64 = {
        let c = Connection::open(path)?;
        c.query_row("PRAGMA user_version", [], |r| r.get(0))?
    };
    if v == 0 || v >= first {
        return Ok(());
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let bak = path.with_file_name(format!("{stem}.v{v}.bak.db"));
    std::fs::rename(path, &bak).map_err(|e| Error::Invalid(format!("{}: {e}", bak.display())))?;
    for ext in ["-wal", "-shm"] {
        let side = PathBuf::from(format!("{}{ext}", path.display()));
        if side.exists() {
            let _ = std::fs::rename(&side, PathBuf::from(format!("{}{ext}", bak.display())));
        }
    }
    Ok(())
}

/// 開いた直後の準備（WAL への切り替え・表の作成）を、ほかのプロセスと重なって鍵が取れなければ少し待ってやり直す。
/// 切り替えの最中は busy_timeout が効かずにすぐ「locked」が返ることがあるため。
pub(crate) fn retry_locked<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let mut last = None;
    for _ in 0..100 {
        match f() {
            Err(Error::Db(e))
                if matches!(
                    e.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
                ) =>
            {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            r => return r,
        }
    }
    Err(Error::Db(last.expect("retried")))
}

/// 空白を除き、空のものを捨てて JSON の配列にする。
fn json_list(v: &[String]) -> String {
    let v: Vec<&str> = v
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    serde_json::to_string(&v).unwrap()
}

/// Project のディレクトリからの相対パスとして使えないなら、その理由。
/// `..` で外を指すのはよい（リポジトリの外のデータの置き場など）。
fn bad_relative(p: &str) -> Option<&'static str> {
    let p = p.trim();
    if p.is_empty() {
        return None; // 保存するときに捨てる
    }
    if p.starts_with('/') || p.starts_with('~') {
        return Some("Project のディレクトリからの相対パスで書いてください");
    }
    if p.split('/').all(|c| c.is_empty() || c == "." || c == "..") {
        return Some("ディレクトリそのものや、その上だけは指定できません");
    }
    if p.split('/').any(|c| c == ".git") {
        return Some(".git は指定できません");
    }
    None
}

impl Board {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| Error::Invalid(format!("{}: {e}", dir.display())))?;
        }
        set_aside_old(path, schema::FIRST_VERSION)?;
        retry_locked(|| Self::init(Connection::open(path)?))
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    /// 読むだけで開く（別のアカウントの Task Board を読むとき）。版が古ければ Err。
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v < schema::VERSION {
            return Err(Error::Invalid(
                "Task Board の版が古いため読めません（そのアカウントを一度 ccc2 で開くと新しくなります）".into(),
            ));
        }
        Ok(Board { conn })
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        schema::LAYOUT.apply(&conn)?;
        Ok(Board { conn })
    }

    /// 他の接続が書き込むと変わる値。UI はこれを見て読み直す。
    pub fn data_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }

    // ---- Epic ----------------------------------------------------------

    pub fn create_epic(&self, t: &NewEpic) -> Result<Epic> {
        // 手動の Epic はタイトルが空でよい（Epic Agent が人間と決めて書く）
        if t.title.trim().is_empty() && !t.manual {
            return Err(Error::Invalid("title is empty".into()));
        }
        for d in &t.depends_on {
            self.get_epic(*d)?;
        }
        if let Some(p) = t.project_id {
            self.get_project(p)?;
        }
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO epics (title, goal, state, priority, machine, cwd, base, depends_on,
                                permission_mode, created_by, created_at, updated_at, project_id,
                                origin_account, origin_epic_id, origin_link_id, manual)
             VALUES (?1, ?2, 'pending', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                t.title.trim(),
                t.goal,
                t.priority.as_str(),
                t.machine,
                t.cwd,
                t.base,
                serde_json::to_string(&t.depends_on).unwrap(),
                t.permission_mode,
                t.created_by,
                now,
                t.project_id,
                t.origin.as_ref().map(|o| o.account.clone()),
                t.origin.as_ref().and_then(|o| o.epic_id),
                t.origin.as_ref().map(|o| o.link_id),
                t.manual,
            ],
        )?;
        let id = tx.last_insert_rowid();
        for (i, c) in t
            .criteria
            .iter()
            .map(|c| c.trim())
            .filter(|c| !c.is_empty())
            .enumerate()
        {
            tx.execute(
                "INSERT INTO criteria (epic_id, seq, text, created_by, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, i as i64 + 1, c, t.created_by, now],
            )?;
        }
        tx.commit()?;
        self.add_message(&NewMessage {
            epic_id: Some(id),
            kind: MessageKind::System,
            author: t.created_by.clone(),
            body: if t.manual {
                "手動の Epic を作成しました（Epic Agent が人間と対話して、目的・完了条件を決めます）".into()
            } else {
                format!("Epic を作成しました: {}", t.title.trim())
            },
            reference: None,
            notify_main: false,
        })?;
        self.get_epic(id)
    }

    /// 手動の Epic を作る（人間が画面で Project を選んだとき）。作業ディレクトリは Project のディレクトリ。
    /// Main session には、作られたことを知らせる（Main session を通さずに作るため）。
    pub fn create_manual_epic(&self, project_id: i64) -> Result<Epic> {
        let p = self.get_project(project_id)?;
        let new = NewEpic {
            machine: p.host.clone(),
            cwd: p.dir.clone(),
            ..NewEpic::manual(p.id)
        };
        let t = self.create_epic(&new)?;
        self.add_message(&NewMessage {
            epic_id: Some(t.id),
            kind: MessageKind::Judgment,
            author: "human".into(),
            body: format!(
                "人間が {} に手動の Epic #{} を作りました。Epic Agent は人間と直接対話して進めます（目的・完了条件は Epic Agent が人間と決めて書きます）。指示や確認は求められたときだけで構いません。",
                p.name, t.id
            ),
            reference: None,
            notify_main: true,
        })?;
        Ok(t)
    }

    pub fn get_epic(&self, id: i64) -> Result<Epic> {
        self.conn
            .query_row(
                &format!("SELECT {} FROM epics WHERE id = ?1", Epic::COLUMNS),
                [id],
                Epic::from_row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("epic #{id}")))
    }

    pub fn list_epics(&self) -> Result<Vec<Epic>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM epics ORDER BY id DESC",
            Epic::COLUMNS
        ))?;
        let rows = st.query_map([], Epic::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn set_epic_state(&self, id: i64, state: EpicState) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE epics SET state = ?2, updated_at = ?3,
                    finished_at = CASE WHEN ?2 IN ('done','failed','cancelled') THEN ?3 ELSE NULL END
             WHERE id = ?1",
            params![id, state.as_str(), now_ms()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("epic #{id}")));
        }
        if state.is_finished() {
            self.withdraw_reviews(id, None, &format!("Epic が{}になりました", state.label()))?;
        }
        Ok(())
    }

    pub fn set_epic_agent(&self, id: i64, agent: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET agent = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, agent, now_ms()],
        )?;
        Ok(())
    }

    pub fn set_epic_priority(&self, id: i64, priority: Priority) -> Result<()> {
        self.get_epic(id)?;
        self.conn.execute(
            "UPDATE epics SET priority = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, priority.as_str(), now_ms()],
        )?;
        Ok(())
    }

    pub fn set_epic_title(&self, id: i64, title: &str) -> Result<()> {
        if title.trim().is_empty() {
            return Err(Error::Invalid("title is empty".into()));
        }
        self.get_epic(id)?;
        self.conn.execute(
            "UPDATE epics SET title = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, title.trim(), now_ms()],
        )?;
        Ok(())
    }

    /// Epic の目的（goal）を書き換える（手動の Epic で、人間と合意した目的を Epic Agent が書く）。
    pub fn set_epic_goal(&self, id: i64, goal: &str) -> Result<()> {
        if goal.trim().is_empty() {
            return Err(Error::Invalid("goal is empty".into()));
        }
        self.get_epic(id)?;
        self.conn.execute(
            "UPDATE epics SET goal = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, goal.trim(), now_ms()],
        )?;
        Ok(())
    }

    pub fn set_epic_workdir(
        &self,
        id: i64,
        workdir: &str,
        branch: Option<&str>,
        base_rev: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET workdir = ?2, branch = ?3, base_rev = ?4, updated_at = ?5 WHERE id = ?1",
            params![id, workdir, branch, base_rev, now_ms()],
        )?;
        Ok(())
    }

    pub fn set_epic_result(&self, id: i64, summary: &str, result_path: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET summary = ?2, result_path = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, summary, result_path, now_ms()],
        )?;
        Ok(())
    }

    /// worktree に置いた共有・複製のものを覚える。
    pub fn set_worktree_extras(&self, id: i64, extras: &[String]) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET worktree_extras = ?2 WHERE id = ?1",
            params![id, serde_json::to_string(extras).unwrap()],
        )?;
        Ok(())
    }

    /// 完了後の worktree の後始末を済ませたか。
    pub fn set_worktree_done(&self, id: i64, done: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET worktree_done = ?2 WHERE id = ?1",
            params![id, done as i64],
        )?;
        Ok(())
    }

    /// 残ったファイルがあっても worktree を片付けるよう頼む（false で取り消す）。
    pub fn set_cleanup_requested(&self, id: i64, requested: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET cleanup_requested = ?2 WHERE id = ?1",
            params![id, requested as i64],
        )?;
        Ok(())
    }

    /// 成果を変更スタックに積んだか。
    pub fn set_change_registered(&self, id: i64, registered: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET change_registered = ?2 WHERE id = ?1",
            params![id, registered as i64],
        )?;
        Ok(())
    }

    /// 区切りの Change を積むよう頼む（Epic Agent の change_checkpoint）。
    pub fn request_checkpoint(&self, id: i64, title: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET checkpoint_request = ?2 WHERE id = ?1",
            params![id, title.trim()],
        )?;
        Ok(())
    }

    /// 頼まれている区切りを取り出す（取り出したら消える）。
    pub fn take_checkpoint_request(&self, id: i64) -> Result<Option<String>> {
        let tx = self.conn.unchecked_transaction()?;
        let title: Option<String> = tx
            .query_row(
                "SELECT checkpoint_request FROM epics WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        tx.execute(
            "UPDATE epics SET checkpoint_request = NULL WHERE id = ?1",
            [id],
        )?;
        tx.commit()?;
        Ok(title.filter(|t| !t.trim().is_empty()))
    }

    /// 区切りを積んだ数を覚える。
    pub fn set_checkpoint_count(&self, id: i64, n: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET checkpoint_count = ?2 WHERE id = ?1",
            params![id, n],
        )?;
        Ok(())
    }

    /// アカウント間の依頼を受けて作った Epic の出どころを覚える（link を作った後で書く）。
    pub fn set_epic_origin(&self, id: i64, o: &Origin) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET origin_account = ?2, origin_epic_id = ?3, origin_link_id = ?4 WHERE id = ?1",
            params![id, o.account, o.epic_id, o.link_id],
        )?;
        Ok(())
    }

    /// リモートでの実行が未対応である旨を知らせた。
    pub fn set_remote_notified(&self, id: i64) -> Result<()> {
        self.conn
            .execute("UPDATE epics SET remote_notified = 1 WHERE id = ?1", [id])?;
        Ok(())
    }

    /// 完了した Epic を開き直す。待機に戻し、worktree の後始末と変更スタックへの登録をやり直す。
    /// この Epic の最後の Change がまだ積み上げ中なら、この後の成果はその Change に足す。
    /// 既に PR になっている（取り込み済み・取り下げを含む）なら、新しい Change として積むために
    /// 成果の起点をその Change の先頭まで進める。失敗・中止の Epic は `retry_epic_by`（やり直す）を使う。
    pub fn reopen_epic(&self, id: i64) -> Result<Epic> {
        let e = self.get_epic(id)?;
        if e.state != EpicState::Done {
            return Err(Error::Invalid(format!(
                "Epic #{id} は{}です（開き直せるのは完了した Epic だけ。失敗・中止の Epic はやり直せます）",
                e.state.label()
            )));
        }
        self.reset_to_pending(id)?;
        self.get_epic(id)
    }

    /// 終わった Epic を待機に戻す（開き直し・やり直しで共通）。Task はそのまま残す。
    /// この Epic の最後の Change が既に PR になっていれば、次の成果は新しい Change にする。
    fn reset_to_pending(&self, id: i64) -> Result<()> {
        let last = self
            .list_changes()?
            .into_iter()
            .filter(|c| c.epic_id == Some(id))
            .max_by_key(|c| c.id);
        let new_change = last
            .filter(|c| c.state != ChangeState::Stacked)
            .map(|c| c.head_rev);
        let new_change = new_change.as_deref();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE epics SET state = 'pending', agent = NULL, finished_at = NULL, worktree_done = 0,
                    cleanup_requested = 0, change_registered = 0, updated_at = ?2
             WHERE id = ?1",
            params![id, now_ms()],
        )?;
        if let Some(head) = new_change {
            tx.execute(
                "UPDATE epics SET change_round = change_round + 1, base_rev = ?2 WHERE id = ?1",
                params![id, head],
            )?;
        }
        tx.execute(
            "UPDATE criteria SET state = 'open', updated_at = ?2 WHERE epic_id = ?1 AND state = 'unmet'",
            params![id, now_ms()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Epic を開き直し、その記録を残して、起こし直した Epic Agent に理由を届ける。
    /// 人間が開き直したときは Main session にも知らせる。
    pub fn reopen_epic_by(&self, id: i64, by: &str, reason: &str) -> Result<Epic> {
        let e = self.reopen_epic(id)?;
        let who = who_label(by);
        let reason = reason.trim();
        self.add_message(&NewMessage {
            epic_id: Some(id),
            kind: if by == "human" {
                MessageKind::Judgment
            } else {
                MessageKind::System
            },
            author: by.into(),
            body: format!(
                "{who}が Epic を開き直しました。{reason}{}",
                if e.change_round > 0 {
                    "（前の Change は PR になっているので、追加の成果は新しい Change にします）"
                } else {
                    ""
                }
            ),
            reference: None,
            notify_main: by == "human",
        })?;
        self.enqueue(
            &e.agent_name(),
            &format!("[ccc] {who}が Epic #{id} を開き直しました。理由と続けてやること: {reason}"),
        )?;
        Ok(e)
    }

    /// Epic が失敗・中止した理由（最後の「失敗」のやり取り。無ければ Epic Agent が書いた結果）。
    pub fn failure_reason(&self, id: i64) -> Result<Option<String>> {
        let e = self.get_epic(id)?;
        let last = self
            .messages_for_epic(id)?
            .into_iter()
            .rev()
            .find(|m| {
                m.kind == MessageKind::Failure
                    || (e.state == EpicState::Cancelled
                        && matches!(m.kind, MessageKind::Judgment | MessageKind::System)
                        && m.body.contains("中止しました"))
            })
            .map(|m| m.body);
        Ok(last
            .or(if e.state == EpicState::Failed {
                e.summary
            } else {
                None
            })
            .filter(|s| !s.trim().is_empty()))
    }

    /// 失敗・中止した Epic をやり直す。同じ Epic 番号・worktree・ブランチのまま待機に戻し、
    /// ccc2 が Epic Agent を起こし直す（同時に動かせる数を超えていれば、優先度の順に待つ）。
    /// Task は終わったものも途中のものもそのまま残す。理由・追加の指示は任意で、書けば記録に残す。
    /// 起こし直した Epic Agent には、まず止まった箇所を調べるよう起動時の入力で伝える（`retry_brief`）。
    /// worktree が片付けられているなど、続けられないときはエラーで理由を返す。
    pub fn retry_epic_by(&self, id: i64, by: &str, reason: &str) -> Result<Epic> {
        let e = self.get_epic(id)?;
        let from = match e.state {
            EpicState::Failed => "失敗",
            EpicState::Cancelled => "中止",
            st => {
                return Err(Error::Invalid(format!(
                    "Epic #{id} は{}です（やり直せるのは失敗・中止した Epic だけ{}）",
                    st.label(),
                    if st == EpicState::Done {
                        "。完了した Epic は開き直せます"
                    } else {
                        ""
                    }
                )));
            }
        };
        if let Some(w) = e.workdir.as_deref()
            && (e.worktree_done || !Path::new(w).is_dir())
        {
            return Err(Error::Invalid(format!(
                "Epic #{id} の worktree（{w}）は片付けられているため、やり直せません（途中の成果はブランチ {} に残っています。続けるなら、それを base にした新しい Epic を作ってください）",
                e.branch.as_deref().unwrap_or("-")
            )));
        }
        if e.workdir.is_none() && !Path::new(&e.cwd).is_dir() {
            return Err(Error::Invalid(format!(
                "Epic #{id} の作業ディレクトリ（{}）が無いため、やり直せません",
                e.cwd
            )));
        }
        let failure = self.failure_reason(id)?;
        let reason = reason.trim();
        let mut brief = format!("この Epic は{from}した後、やり直しになりました。");
        if let Some(f) = &failure {
            brief.push_str(&format!("\n{from}の理由: {f}"));
        }
        if !reason.is_empty() {
            brief.push_str(&format!("\nやり直しの理由と追加の指示: {reason}"));
        }
        self.reset_to_pending(id)?;
        self.conn.execute(
            "UPDATE epics SET retry_brief = ?2 WHERE id = ?1",
            params![id, brief],
        )?;
        let who = who_label(by);
        let mut body = format!("{who}が{from}した Epic をやり直しました。");
        if !reason.is_empty() {
            body.push_str(&format!("理由と追加の指示: {reason}"));
        }
        self.add_message(&NewMessage {
            epic_id: Some(id),
            kind: if by == "human" {
                MessageKind::Judgment
            } else {
                MessageKind::System
            },
            author: by.into(),
            body,
            reference: None,
            notify_main: by == "human",
        })?;
        self.get_epic(id)
    }

    /// やり直しの説明を起動時の入力で渡し終えた。
    pub fn clear_retry_brief(&self, id: i64) -> Result<()> {
        self.conn
            .execute("UPDATE epics SET retry_brief = NULL WHERE id = ?1", [id])?;
        Ok(())
    }

    /// 依存がすべて完了している待機中の Epic（優先度の高い順、同じなら番号順）。
    pub fn ready_epics(&self) -> Result<Vec<Epic>> {
        let all = self.list_epics()?;
        let done: std::collections::HashSet<i64> = all
            .iter()
            .filter(|t| t.state == EpicState::Done)
            .map(|t| t.id)
            .collect();
        let mut ready: Vec<Epic> = all
            .into_iter()
            .filter(|t| {
                t.state == EpicState::Pending && t.depends_on.iter().all(|d| done.contains(d))
            })
            .collect();
        ready.sort_by_key(|t| (t.priority.rank(), t.id));
        Ok(ready)
    }

    // ---- 完了条件 --------------------------------------------------------

    pub fn list_criteria(&self, epic_id: i64) -> Result<Vec<Criterion>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM criteria WHERE epic_id = ?1 ORDER BY seq",
            Criterion::COLUMNS
        ))?;
        let rows = st.query_map([epic_id], Criterion::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// すべての Epic の完了条件（画面の一覧用）。
    pub fn all_criteria(&self) -> Result<Vec<Criterion>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM criteria ORDER BY epic_id, seq",
            Criterion::COLUMNS
        ))?;
        let rows = st.query_map([], Criterion::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// 完了条件を足す（Main session）。番号を返す。
    pub fn add_criterion(&self, epic_id: i64, text: &str, by: &str) -> Result<Criterion> {
        let e = self.get_epic(epic_id)?;
        if e.state.is_finished() {
            return Err(Error::Invalid(format!(
                "Epic #{epic_id} は{}です",
                e.state.label()
            )));
        }
        if text.trim().is_empty() {
            return Err(Error::Invalid("条件が空です".into()));
        }
        let tx = self.conn.unchecked_transaction()?;
        let seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM criteria WHERE epic_id = ?1",
            [epic_id],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO criteria (epic_id, seq, text, created_by, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![epic_id, seq, text.trim(), by, now_ms()],
        )?;
        tx.commit()?;
        Ok(self
            .list_criteria(epic_id)?
            .into_iter()
            .find(|c| c.seq == seq)
            .expect("inserted"))
    }

    /// 完了の報告で、条件ごとの結果を書く（Epic Agent）。すべての条件について書く必要がある。
    /// 見送り済みの条件は変えない。
    pub fn report_criteria(&self, epic_id: i64, results: &[CriterionResult]) -> Result<()> {
        let criteria = self.list_criteria(epic_id)?;
        let missing: Vec<String> = criteria
            .iter()
            .filter(|c| c.state != CriterionState::Waived)
            .filter(|c| !results.iter().any(|r| r.seq == c.seq))
            .map(|c| c.seq.to_string())
            .collect();
        if !missing.is_empty() {
            return Err(Error::Invalid(format!(
                "完了条件 {} の結果がありません",
                missing.join(", ")
            )));
        }
        if let Some(r) = results
            .iter()
            .find(|r| !criteria.iter().any(|c| c.seq == r.seq))
        {
            return Err(Error::Invalid(format!("完了条件 {} はありません", r.seq)));
        }
        if let Some(r) = results.iter().find(|r| r.note.trim().is_empty()) {
            return Err(Error::Invalid(format!(
                "完了条件 {} の根拠（note）を書いてください",
                r.seq
            )));
        }
        let tx = self.conn.unchecked_transaction()?;
        let now = now_ms();
        for r in results {
            tx.execute(
                "UPDATE criteria SET state = ?3, note = ?4, updated_at = ?5
                 WHERE epic_id = ?1 AND seq = ?2 AND state != 'waived'",
                params![
                    epic_id,
                    r.seq,
                    if r.met { "met" } else { "unmet" },
                    r.note.trim(),
                    now
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 満たしていない条件を見送る（Main session が閉じるとき）。理由が要る。
    pub fn waive_criterion(&self, epic_id: i64, seq: i64, reason: &str) -> Result<()> {
        if reason.trim().is_empty() {
            return Err(Error::Invalid(format!(
                "完了条件 {seq} を見送る理由を書いてください"
            )));
        }
        let n = self.conn.execute(
            "UPDATE criteria SET state = 'waived', note = ?3, updated_at = ?4 WHERE epic_id = ?1 AND seq = ?2",
            params![epic_id, seq, reason.trim(), now_ms()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("完了条件 {seq}")));
        }
        Ok(())
    }

    // ---- Epic の中の作業（Task）・再開の情報 -------------------------------

    /// Epic に作業を足す。番号は Epic ごとの連番。
    pub fn add_task(&self, epic_id: i64, title: &str, detail: &str, by: &str) -> Result<Task> {
        self.add_task_with(
            epic_id,
            &NewTask {
                title: title.into(),
                detail: detail.into(),
                created_by: by.into(),
                ..NewTask::default()
            },
        )
    }

    /// 完了条件などを付けて、Epic に作業を足す。
    pub fn add_task_with(&self, epic_id: i64, t: &NewTask) -> Result<Task> {
        self.get_epic(epic_id)?;
        if t.title.trim().is_empty() {
            return Err(Error::Invalid("title is empty".into()));
        }
        let covers = self.check_covers(epic_id, &t.covers)?;
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
        let seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM tasks WHERE epic_id = ?1",
            [epic_id],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO tasks (epic_id, seq, title, detail, state, created_by, created_at, updated_at, goal, covers)
             VALUES (?1, ?2, ?3, ?4, 'todo', ?5, ?6, ?6, ?7, ?8)",
            params![
                epic_id,
                seq,
                t.title.trim(),
                t.detail,
                t.created_by,
                now,
                t.goal.trim(),
                serde_json::to_string(&covers).unwrap()
            ],
        )?;
        tx.execute(
            "UPDATE epics SET updated_at = ?2 WHERE id = ?1",
            params![epic_id, now],
        )?;
        tx.commit()?;
        self.get_task(epic_id, seq)
    }

    /// Task が覆う Epic の完了条件の番号を確かめる（無い番号は Err。重複は除いて並べる）。
    fn check_covers(&self, epic_id: i64, covers: &[i64]) -> Result<Vec<i64>> {
        if covers.is_empty() {
            return Ok(vec![]);
        }
        let criteria = self.list_criteria(epic_id)?;
        let mut v = covers.to_vec();
        v.sort();
        v.dedup();
        if let Some(n) = v.iter().find(|n| !criteria.iter().any(|c| c.seq == **n)) {
            return Err(Error::Invalid(format!("完了条件 {n} はありません")));
        }
        Ok(v)
    }

    /// Task で満たした Epic の完了条件。条件を覆う Task（取り下げたものは除く）がすべて done なら、
    /// その Task の結果を根拠として「満たした」とみなす。見送った条件と、覆う Task の無い条件は含めない。
    pub fn criteria_from_tasks(&self, epic_id: i64) -> Result<Vec<CriterionResult>> {
        let tasks = self.list_tasks(epic_id)?;
        let mut out = vec![];
        for c in self.list_criteria(epic_id)? {
            if c.state == CriterionState::Waived {
                continue;
            }
            let by: Vec<&Task> = tasks
                .iter()
                .filter(|t| t.state != TaskState::Dropped && t.covers.contains(&c.seq))
                .collect();
            if by.is_empty() || by.iter().any(|t| t.state != TaskState::Done) {
                continue;
            }
            let note = by
                .iter()
                .map(|t| {
                    let r = if t.result.is_empty() {
                        "完了"
                    } else {
                        t.result.as_str()
                    };
                    format!("Task {}「{}」: {r}", t.label(), t.title)
                })
                .collect::<Vec<_>>()
                .join(" / ");
            out.push(CriterionResult {
                seq: c.seq,
                met: true,
                note,
            });
        }
        Ok(out)
    }

    pub fn get_task(&self, epic_id: i64, seq: i64) -> Result<Task> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {} FROM tasks WHERE epic_id = ?1 AND seq = ?2",
                    Task::COLUMNS
                ),
                [epic_id, seq],
                Task::from_row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("task #{epic_id}.{seq}")))
    }

    /// Task を更新する。待ち以外の状態にしたら、待っている理由は消す。
    pub fn update_task(&self, epic_id: i64, seq: i64, u: &TaskUpdate) -> Result<Task> {
        let t = self.get_task(epic_id, seq)?;
        let state = u.state.unwrap_or(t.state);
        let wait_reason = if state == TaskState::Waiting {
            u.wait_reason.as_deref().unwrap_or(&t.wait_reason).trim()
        } else {
            ""
        };
        if state == TaskState::Waiting && wait_reason.is_empty() {
            return Err(Error::Invalid(
                "待ちにするときは、何を待っているか（wait_reason）を書いてください".into(),
            ));
        }
        let goal = u.goal.as_deref().map(str::trim).unwrap_or(&t.goal);
        let result = u.result.as_deref().map(str::trim).unwrap_or(&t.result);
        // 完了条件のある Task を done にするときは、確かめた結果が要る
        if state == TaskState::Done
            && t.state != TaskState::Done
            && !goal.is_empty()
            && result.is_empty()
        {
            return Err(Error::Invalid(format!(
                "Task {} の完了条件「{goal}」を確かめた結果（result）を書いてください",
                t.label()
            )));
        }
        let covers = match &u.covers {
            Some(c) => self.check_covers(epic_id, c)?,
            None => t.covers.clone(),
        };
        let now = now_ms();
        self.conn.execute(
            "UPDATE tasks SET state = ?3, title = ?4, detail = ?5, wait_reason = ?6, assignee = ?7,
                    handoff = ?8, updated_at = ?9, goal = ?10, result = ?11, covers = ?12
             WHERE epic_id = ?1 AND seq = ?2",
            params![
                epic_id,
                seq,
                state.as_str(),
                u.title.as_deref().map(str::trim).unwrap_or(&t.title),
                u.detail.as_deref().unwrap_or(&t.detail),
                wait_reason,
                u.assignee.as_deref().map(str::trim).unwrap_or(&t.assignee),
                u.handoff.as_ref().unwrap_or(&t.handoff).to_json(),
                now,
                goal,
                result,
                serde_json::to_string(&covers).unwrap()
            ],
        )?;
        self.conn.execute(
            "UPDATE epics SET updated_at = ?2 WHERE id = ?1",
            params![epic_id, now],
        )?;
        if state.is_closed() {
            self.withdraw_reviews(
                epic_id,
                Some(seq),
                &format!("Task が{}になりました", state.label()),
            )?;
        }
        self.get_task(epic_id, seq)
    }

    /// Epic の作業（番号順）。
    pub fn list_tasks(&self, epic_id: i64) -> Result<Vec<Task>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM tasks WHERE epic_id = ?1 ORDER BY seq",
            Task::COLUMNS
        ))?;
        let rows = st.query_map([epic_id], Task::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// すべての Epic の作業（画面の一覧用）。
    pub fn all_tasks(&self) -> Result<Vec<Task>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM tasks ORDER BY epic_id, seq",
            Task::COLUMNS
        ))?;
        let rows = st.query_map([], Task::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// 「#11.3」「11.3」を (11, 3) に。
    pub fn parse_task_ref(s: &str) -> Option<(i64, i64)> {
        let (e, t) = s.trim().trim_start_matches('#').split_once('.')?;
        Some((e.parse().ok()?, t.parse().ok()?))
    }

    /// Epic を再開するための情報を書き残す。
    pub fn set_epic_handoff(&self, id: i64, handoff: &Handoff) -> Result<()> {
        self.get_epic(id)?;
        self.conn.execute(
            "UPDATE epics SET handoff = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, handoff.to_json(), now_ms()],
        )?;
        Ok(())
    }

    /// Epic Agent の claude の会話の ID を覚える。
    pub fn set_epic_session(&self, id: i64, session_id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET session_id = ?2 WHERE id = ?1 AND COALESCE(session_id, '') != ?2",
            params![id, session_id],
        )?;
        Ok(())
    }

    // ---- 成果物 ----------------------------------------------------------

    pub fn add_artifact(&self, a: &NewArtifact) -> Result<Artifact> {
        self.get_epic(a.epic_id)?;
        if let Some(seq) = a.task_seq {
            self.get_task(a.epic_id, seq)?;
        }
        if a.location.trim().is_empty() {
            return Err(Error::Invalid("成果物の場所（location）が空です".into()));
        }
        // 同じ場所を書き直したら、説明だけ新しくする
        let existing: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM artifacts WHERE epic_id = ?1 AND kind = ?2 AND location = ?3",
                params![a.epic_id, a.kind.as_str(), a.location.trim()],
                |r| r.get(0),
            )
            .optional()?;
        let id = match existing {
            Some(id) => {
                self.conn.execute(
                    "UPDATE artifacts SET note = ?2, task_seq = COALESCE(?3, task_seq) WHERE id = ?1",
                    params![id, a.note.trim(), a.task_seq],
                )?;
                id
            }
            None => {
                self.conn.execute(
                    "INSERT INTO artifacts (epic_id, task_seq, kind, location, note, created_by, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        a.epic_id,
                        a.task_seq,
                        a.kind.as_str(),
                        a.location.trim(),
                        a.note.trim(),
                        a.created_by,
                        now_ms()
                    ],
                )?;
                self.conn.last_insert_rowid()
            }
        };
        self.conn
            .query_row(
                &format!("SELECT {} FROM artifacts WHERE id = ?1", Artifact::COLUMNS),
                [id],
                Artifact::from_row,
            )
            .map_err(Into::into)
    }

    pub fn list_artifacts(&self, epic_id: i64) -> Result<Vec<Artifact>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM artifacts WHERE epic_id = ?1 ORDER BY id",
            Artifact::COLUMNS
        ))?;
        let rows = st.query_map([epic_id], Artifact::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---- 利用量 ----------------------------------------------------------

    /// エージェントの起動を記録する（同じエージェントの前の起動は終わったことにする）。
    pub fn start_run(&self, agent: &str, epic_id: Option<i64>) -> Result<i64> {
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE usage_runs SET ended_at = ?2 WHERE agent = ?1 AND ended_at IS NULL",
            params![agent, now],
        )?;
        tx.execute(
            "INSERT INTO usage_runs (agent, epic_id, started_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
            params![agent, epic_id, now],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    /// エージェントが止まった。
    pub fn end_run(&self, agent: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE usage_runs SET ended_at = ?2 WHERE agent = ?1 AND ended_at IS NULL",
            params![agent, now_ms()],
        )?;
        Ok(())
    }

    /// 今の起動の番号（無ければ作る。ccc2 を起動し直したときなど、起動を見ていないこともあるため）。
    fn open_run(&self, agent: &str, epic_id: Option<i64>) -> Result<i64> {
        let id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM usage_runs WHERE agent = ?1 AND ended_at IS NULL ORDER BY id DESC LIMIT 1",
                [agent],
                |r| r.get(0),
            )
            .optional()?;
        match id {
            Some(id) => Ok(id),
            None => self.start_run(agent, epic_id),
        }
    }

    /// statusLine の値（claude のプロセスごとの累計）を記録する。前に読んだ値からの増えた分を、
    /// 起動ごとの合計と、その日の合計に足す。値が減っていたら claude が起動し直したとみなし、
    /// 今の値をそのまま増えた分とする。
    pub fn record_usage(&self, agent: &str, epic_id: Option<i64>, s: &UsageSample) -> Result<()> {
        let run = self.open_run(agent, epic_id)?;
        let (last_cost, last_ms): (f64, i64) = self.conn.query_row(
            "SELECT last_cost_usd, last_duration_ms FROM usage_runs WHERE id = ?1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let d_cost = if s.cost_usd >= last_cost {
            s.cost_usd - last_cost
        } else {
            s.cost_usd
        };
        let d_ms = if s.duration_ms >= last_ms {
            s.duration_ms - last_ms
        } else {
            s.duration_ms
        };
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE usage_runs SET cost_usd = cost_usd + ?2, duration_ms = duration_ms + ?3,
                    last_cost_usd = ?4, last_duration_ms = ?5,
                    session_id = COALESCE(?6, session_id), model = COALESCE(?7, model),
                    context_max_pct = CASE WHEN ?8 IS NULL THEN context_max_pct
                                           ELSE MAX(COALESCE(context_max_pct, 0), ?8) END,
                    updated_at = ?9
             WHERE id = ?1",
            params![
                run,
                d_cost,
                d_ms,
                s.cost_usd,
                s.duration_ms,
                s.session_id,
                s.model,
                s.context_pct,
                now
            ],
        )?;
        if d_cost > 0.0 || d_ms > 0 {
            tx.execute(
                "INSERT INTO usage_daily (day, agent, epic_id, cost_usd, duration_ms)
                 VALUES (date(?1 / 1000, 'unixepoch', 'localtime'), ?2, ?3, ?4, ?5)
                 ON CONFLICT(day, agent) DO UPDATE SET cost_usd = cost_usd + ?4, duration_ms = duration_ms + ?5",
                params![now, agent, epic_id, d_cost, d_ms],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 応答 1 回分のトークン数を足す（API の中継から）。
    pub fn add_tokens(&self, agent: &str, epic_id: Option<i64>, t: Tokens) -> Result<()> {
        let run = self.open_run(agent, epic_id)?;
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE usage_runs SET input_tokens = input_tokens + ?2, output_tokens = output_tokens + ?3,
                    cache_read_tokens = cache_read_tokens + ?4, cache_write_tokens = cache_write_tokens + ?5,
                    updated_at = ?6
             WHERE id = ?1",
            params![run, t.input, t.output, t.cache_read, t.cache_write, now],
        )?;
        tx.execute(
            "INSERT INTO usage_daily (day, agent, epic_id, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens)
             VALUES (date(?1 / 1000, 'unixepoch', 'localtime'), ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(day, agent) DO UPDATE SET input_tokens = input_tokens + ?4,
                 output_tokens = output_tokens + ?5, cache_read_tokens = cache_read_tokens + ?6,
                 cache_write_tokens = cache_write_tokens + ?7",
            params![now, agent, epic_id, t.input, t.output, t.cache_read, t.cache_write],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Epic の起動ごとの利用量（古い順）。
    pub fn runs_for_epic(&self, epic_id: i64) -> Result<Vec<UsageRun>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM usage_runs WHERE epic_id = ?1 ORDER BY id",
            UsageRun::COLUMNS
        ))?;
        let rows = st.query_map([epic_id], UsageRun::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Epic ごとの利用量の合計（画面の一覧用）。
    pub fn usage_by_epic(&self) -> Result<std::collections::HashMap<i64, UsageTotal>> {
        let mut st = self.conn.prepare(
            "SELECT epic_id, SUM(cost_usd), SUM(duration_ms), SUM(input_tokens), SUM(output_tokens),
                    SUM(cache_read_tokens), SUM(cache_write_tokens), COUNT(*)
             FROM usage_runs WHERE epic_id IS NOT NULL GROUP BY epic_id",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                UsageTotal {
                    cost_usd: r.get(1)?,
                    duration_ms: r.get(2)?,
                    tokens: Tokens {
                        input: r.get(3)?,
                        output: r.get(4)?,
                        cache_read: r.get(5)?,
                        cache_write: r.get(6)?,
                    },
                    runs: r.get(7)?,
                },
            ))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// 日ごとの利用量（新しい日から `days` 日分）。
    pub fn usage_days(&self, days: i64) -> Result<Vec<UsageDay>> {
        let mut st = self.conn.prepare(
            "SELECT day, agent, epic_id, cost_usd, duration_ms, input_tokens, output_tokens,
                    cache_read_tokens, cache_write_tokens
             FROM usage_daily
             WHERE day >= date(?1 / 1000, 'unixepoch', 'localtime', ?2)
             ORDER BY day DESC, agent",
        )?;
        let rows = st.query_map(
            params![now_ms(), format!("-{} days", days.max(1) - 1)],
            |r| {
                Ok(UsageDay {
                    day: r.get(0)?,
                    agent: r.get(1)?,
                    epic_id: r.get(2)?,
                    cost_usd: r.get(3)?,
                    duration_ms: r.get(4)?,
                    tokens: Tokens {
                        input: r.get(5)?,
                        output: r.get(6)?,
                        cache_read: r.get(7)?,
                        cache_write: r.get(8)?,
                    },
                })
            },
        )?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---- Project ---------------------------------------------------------

    fn check_project(p: &NewProject) -> Result<()> {
        let name = p.name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            return Err(Error::Invalid(
                "Project の名前は 1〜40 文字にしてください".into(),
            ));
        }
        if name.chars().any(|c| c.is_whitespace() || c == '#') {
            return Err(Error::Invalid(
                "Project の名前に空白と # は使えません（「<名前>の #11」のように呼ぶため）".into(),
            ));
        }
        if let Some(h) = &p.host
            && (h.trim().is_empty() || h.chars().any(char::is_whitespace))
        {
            return Err(Error::Invalid("接続先に空白は使えません".into()));
        }
        let dir = p.dir.trim();
        let ok = dir.starts_with('/') || (p.host.is_some() && dir.starts_with("~"));
        if !ok {
            return Err(Error::Invalid(
                "ディレクトリは絶対パスで指定してください（リモートは ~ から始めてもよい）".into(),
            ));
        }
        for (what, list) in [
            ("共有するディレクトリ", &p.shared),
            ("複製するファイル", &p.copied),
        ] {
            for e in list {
                if let Some(why) = bad_relative(e) {
                    return Err(Error::Invalid(format!(
                        "{what}「{e}」は使えません（{why}）"
                    )));
                }
            }
        }
        for e in p.cleanup.iter().filter(|e| !e.trim().is_empty()) {
            if let Some(why) = bad_cleanup_pattern(e) {
                return Err(Error::Invalid(format!(
                    "片付けで消してよいもの「{e}」は使えません（{why}）"
                )));
            }
        }
        Ok(())
    }

    fn name_taken(&self, name: &str, except: Option<i64>) -> Result<bool> {
        let id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM projects WHERE name = ?1 COLLATE NOCASE",
                [name],
                |r| r.get(0),
            )
            .optional()?;
        Ok(id.is_some_and(|id| Some(id) != except))
    }

    pub fn create_project(&self, p: &NewProject) -> Result<Project> {
        Self::check_project(p)?;
        let name = p.name.trim();
        if self.name_taken(name, None)? {
            return Err(Error::Invalid(format!("Project「{name}」は既にあります")));
        }
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0))?;
        let color = PROJECT_COLORS[n as usize % PROJECT_COLORS.len()];
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO projects (name, host, dir, color, created_at, updated_at, shared, copied, cleanup)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7, ?8)",
            params![
                name,
                p.host.as_deref().map(str::trim),
                p.dir.trim(),
                color as i64,
                now,
                json_list(&p.shared),
                json_list(&p.copied),
                json_list(&p.cleanup)
            ],
        )?;
        self.get_project(self.conn.last_insert_rowid())
    }

    pub fn update_project(&self, id: i64, p: &NewProject) -> Result<Project> {
        Self::check_project(p)?;
        self.get_project(id)?;
        let name = p.name.trim();
        if self.name_taken(name, Some(id))? {
            return Err(Error::Invalid(format!("Project「{name}」は既にあります")));
        }
        self.conn.execute(
            "UPDATE projects SET name = ?2, host = ?3, dir = ?4, updated_at = ?5, shared = ?6, copied = ?7,
             cleanup = ?8 WHERE id = ?1",
            params![
                id,
                name,
                p.host.as_deref().map(str::trim),
                p.dir.trim(),
                now_ms(),
                json_list(&p.shared),
                json_list(&p.copied),
                json_list(&p.cleanup)
            ],
        )?;
        self.get_project(id)
    }

    /// 「片付けで消してよいもの」にパターンを足す。足したら true（すでにあれば false）。
    pub fn add_project_cleanup(&self, id: i64, pattern: &str) -> Result<bool> {
        let p = self.get_project(id)?;
        let pattern = cleanup::normalize_cleanup_pattern(pattern);
        if let Some(why) = bad_cleanup_pattern(&pattern) {
            return Err(Error::Invalid(format!(
                "片付けで消してよいもの「{pattern}」は使えません（{why}）"
            )));
        }
        if p.cleanup.contains(&pattern) {
            return Ok(false);
        }
        let mut list = p.cleanup;
        list.push(pattern);
        self.set_project_cleanup(id, &list)?;
        Ok(true)
    }

    /// 「片付けで消してよいもの」からパターンを除く。除いたら true（無ければ false）。
    pub fn remove_project_cleanup(&self, id: i64, pattern: &str) -> Result<bool> {
        let p = self.get_project(id)?;
        let pattern = cleanup::normalize_cleanup_pattern(pattern);
        let list: Vec<String> = p
            .cleanup
            .iter()
            .filter(|e| **e != pattern)
            .cloned()
            .collect();
        if list.len() == p.cleanup.len() {
            return Ok(false);
        }
        self.set_project_cleanup(id, &list)?;
        Ok(true)
    }

    fn set_project_cleanup(&self, id: i64, list: &[String]) -> Result<()> {
        self.conn.execute(
            "UPDATE projects SET cleanup = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, json_list(list), now_ms()],
        )?;
        Ok(())
    }

    /// 消す。終わっていない Epic があれば消さない。終わった Epic は Project なしになる。
    pub fn delete_project(&self, id: i64) -> Result<()> {
        let p = self.get_project(id)?;
        let active = self
            .list_epics()?
            .iter()
            .filter(|t| t.project_id == Some(id) && !t.state.is_finished())
            .count();
        if active > 0 {
            return Err(Error::Invalid(format!(
                "Project「{}」には終わっていない Epic が {active} 件あります",
                p.name
            )));
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE epics SET project_id = NULL WHERE project_id = ?1",
            [id],
        )?;
        tx.execute("DELETE FROM projects WHERE id = ?1", [id])?;
        tx.commit()?;
        if self.main_focus()?.is_some_and(|(f, _)| f.id == id) {
            self.set_meta(FOCUS_KEY, "")?;
        }
        Ok(())
    }

    pub fn get_project(&self, id: i64) -> Result<Project> {
        self.conn
            .query_row(
                &format!("SELECT {} FROM projects WHERE id = ?1", Project::COLUMNS),
                [id],
                Project::from_row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("project #{id}")))
    }

    /// 名前で探す（大文字・小文字は区別しない）。
    pub fn find_project(&self, name: &str) -> Result<Project> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {} FROM projects WHERE name = ?1 COLLATE NOCASE",
                    Project::COLUMNS
                ),
                [name.trim()],
                Project::from_row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("Project「{}」", name.trim())))
    }

    pub fn list_projects(&self) -> Result<Vec<Project>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM projects ORDER BY id",
            Project::COLUMNS
        ))?;
        let rows = st.query_map([], Project::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Main session が今どの Project について動いているか（宣言した、または触った Project）。
    pub fn set_main_focus(&self, project_id: i64) -> Result<()> {
        self.get_project(project_id)?;
        self.set_meta(FOCUS_KEY, &format!("{project_id} {}", now_ms()))
    }

    /// Main session の今の対象と、それが決まった時刻。
    pub fn main_focus(&self) -> Result<Option<(Project, i64)>> {
        let Some(v) = self.get_meta(FOCUS_KEY)? else {
            return Ok(None);
        };
        let mut it = v.split_whitespace();
        let (Some(id), Some(at)) = (
            it.next().and_then(|s| s.parse::<i64>().ok()),
            it.next().and_then(|s| s.parse::<i64>().ok()),
        ) else {
            return Ok(None);
        };
        Ok(self.get_project(id).ok().map(|p| (p, at)))
    }

    // ---- やり取り --------------------------------------------------------

    pub fn add_message(&self, m: &NewMessage) -> Result<Message> {
        self.conn.execute(
            "INSERT INTO messages (epic_id, kind, author, body, reference, notify_main, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                m.epic_id,
                m.kind.as_str(),
                m.author,
                m.body,
                m.reference,
                if m.notify_main { 1 } else { 0 },
                now_ms()
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        if let Some(t) = m.epic_id {
            self.conn.execute(
                "UPDATE epics SET updated_at = ?2 WHERE id = ?1",
                params![t, now_ms()],
            )?;
        }
        self.get_message(id)
    }

    pub fn get_message(&self, id: i64) -> Result<Message> {
        self.conn
            .query_row(
                &format!("SELECT {} FROM messages WHERE id = ?1", Message::COLUMNS),
                [id],
                Message::from_row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("message #{id}")))
    }

    pub fn messages_for_epic(&self, epic_id: i64) -> Result<Vec<Message>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM messages WHERE epic_id = ?1 ORDER BY id",
            Message::COLUMNS
        ))?;
        let rows = st.query_map([epic_id], Message::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// 参照（`epic:3` など）に紐づく質問と回答。
    pub fn messages_for_reference(&self, reference: &str) -> Result<Vec<Message>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM messages WHERE reference = ?1
                OR reference IN (SELECT 'msg:' || id FROM messages WHERE reference = ?1)
             ORDER BY id",
            Message::COLUMNS
        ))?;
        let rows = st.query_map([reference], Message::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn recent_messages(&self, limit: i64) -> Result<Vec<Message>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM messages ORDER BY id DESC LIMIT ?1",
            Message::COLUMNS
        ))?;
        let rows = st.query_map([limit], Message::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Main session にまだ知らせていないもの。
    pub fn pending_main_notifications(&self) -> Result<Vec<Message>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM messages WHERE notify_main = 1 ORDER BY id",
            Message::COLUMNS
        ))?;
        let rows = st.query_map([], Message::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn mark_main_notified(&self, ids: &[i64]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for id in ids {
            tx.execute("UPDATE messages SET notify_main = 2 WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    // ---- 送信待ち --------------------------------------------------------

    pub fn enqueue(&self, target: &str, text: &str) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO outbox (target, text, created_at) VALUES (?1, ?2, ?3)",
            params![target, text, now_ms()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// 宛先ごとに、まだ送れていないもの（古い順）。
    pub fn pending_outbox(&self) -> Result<Vec<OutboxItem>> {
        let mut st = self.conn.prepare(
            "SELECT id, target, text, attempts, last_error, created_at FROM outbox
             WHERE sent_at IS NULL AND dropped = 0 ORDER BY id",
        )?;
        let rows = st.query_map([], |r| {
            Ok(OutboxItem {
                id: r.get(0)?,
                target: r.get(1)?,
                text: r.get(2)?,
                attempts: r.get(3)?,
                last_error: r.get(4)?,
                created_at: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn outbox_sent(&self, id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET sent_at = ?2 WHERE id = ?1",
            params![id, now_ms()],
        )?;
        Ok(())
    }

    pub fn outbox_failed(&self, id: i64, error: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET attempts = attempts + 1, last_error = ?2 WHERE id = ?1",
            params![id, error],
        )?;
        Ok(())
    }

    /// 宛先が無くなった（Epic が終わった）ものは捨てる。
    pub fn outbox_drop_target(&self, target: &str) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE outbox SET dropped = 1 WHERE target = ?1 AND sent_at IS NULL",
            [target],
        )?)
    }

    // ---- エージェントの状態（実行基盤の写し） -----------------------------

    pub fn upsert_agent(&self, a: &Agent) -> Result<()> {
        self.conn.execute(
            "INSERT INTO agents (name, role, epic_id, live, status, status_kind, status_msg, address, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(name) DO UPDATE SET role = ?2, epic_id = ?3, live = ?4, status = ?5,
                 status_kind = ?6, status_msg = ?7, address = ?8, updated_at = ?9",
            params![
                a.name,
                a.role,
                a.epic_id,
                a.live as i64,
                a.status,
                a.status_kind,
                a.status_msg,
                a.address,
                now_ms()
            ],
        )?;
        Ok(())
    }

    pub fn list_agents(&self) -> Result<Vec<Agent>> {
        let mut st = self.conn.prepare(
            "SELECT name, role, epic_id, live, status, status_kind, status_msg, address, updated_at
             FROM agents ORDER BY name",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Agent {
                name: r.get(0)?,
                role: r.get(1)?,
                epic_id: r.get(2)?,
                live: r.get::<_, i64>(3)? != 0,
                status: r.get(4)?,
                status_kind: r.get(5)?,
                status_msg: r.get(6)?,
                address: r.get(7)?,
                updated_at: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---- 変更スタック ----------------------------------------------------

    pub fn add_change(&self, c: &NewChange) -> Result<Change> {
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO changes (epic_id, repo, branch, base_rev, head_rev, change_id, title, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'stacked', ?8, ?8)
             ON CONFLICT(change_id) DO UPDATE SET head_rev = ?5, base_rev = ?4, branch = ?3, updated_at = ?8",
            params![c.epic_id, c.repo, c.branch, c.base_rev, c.head_rev, c.change_id, c.title, now],
        )?;
        self.conn
            .query_row(
                &format!(
                    "SELECT {} FROM changes WHERE change_id = ?1",
                    Change::COLUMNS
                ),
                [&c.change_id],
                Change::from_row,
            )
            .map_err(Into::into)
    }

    pub fn list_changes(&self) -> Result<Vec<Change>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM changes ORDER BY id",
            Change::COLUMNS
        ))?;
        let rows = st.query_map([], Change::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn get_change(&self, id: i64) -> Result<Change> {
        self.conn
            .query_row(
                &format!("SELECT {} FROM changes WHERE id = ?1", Change::COLUMNS),
                [id],
                Change::from_row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("change #{id}")))
    }

    pub fn set_change_state(
        &self,
        id: i64,
        state: ChangeState,
        conflict: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE changes SET state = ?2, conflict = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, state.as_str(), conflict, now_ms()],
        )?;
        Ok(())
    }

    pub fn set_change_conflict(&self, id: i64, conflict: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE changes SET conflict = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, conflict, now_ms()],
        )?;
        Ok(())
    }

    /// Change を取り下げる（理由は必須）。ブランチは消さない。
    /// - 取り下げられるのは積み上げ中の Change だけ（取り込み済み・取り下げ済み・PR 用ブランチを作った Change は拒む）
    /// - 承認済みの Bundle（PR 用ブランチ・マージを作っている最中）に入っているものは拒む
    /// - 提案中・失敗の Bundle からは外す（空になった Bundle は却下にする）
    /// - 競合の解消の Epic が進めている Change は拒む（先にその Epic を中止する）
    ///
    /// 取り下げの記録を Change の Epic のやり取りに残し、統合ツリーの作り直しを頼む（`take_stack_rebuilds`）。
    /// `by` は `human`（画面）か `main`（Main session）。人間が取り下げたときは Main session に知らせる。
    pub fn drop_change(&self, id: i64, reason: &str, by: &str) -> Result<Change> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(Error::Invalid("取り下げる理由を書いてください".into()));
        }
        let c = self.get_change(id)?;
        if c.state != ChangeState::Stacked {
            return Err(Error::Invalid(format!(
                "Change #{id} は{}です（取り下げられるのは積み上げ中の Change だけ）",
                c.state.label()
            )));
        }
        let resolve = format!("resolve:{id}");
        if let Some(e) = self
            .list_epics()?
            .into_iter()
            .find(|e| e.base.as_deref() == Some(resolve.as_str()) && !e.state.is_finished())
        {
            return Err(Error::Invalid(format!(
                "Change #{id} の競合の解消を Epic #{} が進めています（取り下げるなら、先にその Epic を中止してください）",
                e.id
            )));
        }
        let bundles: Vec<Bundle> = self
            .list_bundles()?
            .into_iter()
            .filter(|b| b.change_ids.contains(&id))
            .collect();
        if let Some(b) = bundles
            .iter()
            .find(|b| matches!(b.state, BundleState::Approved | BundleState::Created))
        {
            return Err(Error::Invalid(format!(
                "Change #{id} は Bundle #{}（{}）に入っています",
                b.id,
                b.state.label()
            )));
        }
        let who = if by == "human" {
            "人間"
        } else {
            "Main session"
        };
        let tx = self.conn.unchecked_transaction()?;
        let mut removed = Vec::new();
        for b in bundles
            .iter()
            .filter(|b| matches!(b.state, BundleState::Proposed | BundleState::Failed))
        {
            let rest: Vec<i64> = b.change_ids.iter().copied().filter(|x| *x != id).collect();
            if rest.is_empty() {
                tx.execute(
                    "UPDATE bundles SET change_ids = '[]', state = 'rejected', result = ?2, updated_at = ?3 WHERE id = ?1",
                    params![
                        b.id,
                        format!("Change #{id} を取り下げたため、中身が無くなりました"),
                        now_ms()
                    ],
                )?;
                removed.push(format!("Bundle #{}（空になったので却下）", b.id));
            } else {
                tx.execute(
                    "UPDATE bundles SET change_ids = ?2, updated_at = ?3 WHERE id = ?1",
                    params![b.id, serde_json::to_string(&rest).unwrap(), now_ms()],
                )?;
                removed.push(format!("Bundle #{}", b.id));
            }
        }
        tx.execute(
            "UPDATE changes SET state = 'dropped', conflict = NULL, updated_at = ?2 WHERE id = ?1",
            params![id, now_ms()],
        )?;
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, '1') ON CONFLICT(key) DO UPDATE SET value = '1'",
            [format!("{STACK_REBUILD}{}", c.repo)],
        )?;
        tx.commit()?;
        self.add_message(&NewMessage {
            epic_id: c.epic_id,
            kind: if by == "human" {
                MessageKind::Judgment
            } else {
                MessageKind::System
            },
            author: by.into(),
            body: format!(
                "{who}が Change #{id}「{}」を取り下げました。理由: {reason}（ブランチ {} は残します）{}",
                c.title,
                c.branch,
                if removed.is_empty() {
                    String::new()
                } else {
                    format!("。{} から外しました", removed.join("・"))
                }
            ),
            reference: Some(format!("change:{id}")),
            notify_main: by == "human",
        })?;
        self.get_change(id)
    }

    /// 統合ツリーの作り直しを頼まれたリポジトリ（取り下げなど）を受け取り、頼みを消す。
    pub fn take_stack_rebuilds(&self) -> Result<Vec<String>> {
        let mut st = self
            .conn
            .prepare("SELECT key FROM meta WHERE key LIKE ?1 ORDER BY key")?;
        let keys: Vec<String> = st
            .query_map([format!("{STACK_REBUILD}%")], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        for k in &keys {
            self.conn.execute("DELETE FROM meta WHERE key = ?1", [k])?;
        }
        Ok(keys
            .into_iter()
            .map(|k| k[STACK_REBUILD.len()..].to_string())
            .collect())
    }

    /// Bundle に入れる Change を確かめる（Main session の提案と、人間が画面で作るときで共通）。
    /// - 1 件以上で、同じ Change が重なっていない
    /// - すべて Bundle と同じリポジトリ（Bundle はリポジトリごと）
    /// - 取り込み済み・取り下げた Change を含まない（`ChangeState::unbundlable_reason`）
    pub fn check_bundle_changes(&self, repo: &str, ids: &[i64]) -> Result<Vec<Change>> {
        if ids.is_empty() {
            return Err(Error::Invalid(
                "Bundle に入れる Change を選んでください".into(),
            ));
        }
        let mut out: Vec<Change> = Vec::new();
        for id in ids {
            if out.iter().any(|c| c.id == *id) {
                return Err(Error::Invalid(format!("Change #{id} が重なっています")));
            }
            let c = self.get_change(*id)?;
            if c.repo != repo {
                return Err(Error::Invalid(format!(
                    "Change #{id} は別のリポジトリ（{}）の Change です（Bundle はリポジトリごとに作ります）",
                    c.repo
                )));
            }
            if let Some(why) = c.state.unbundlable_reason() {
                return Err(Error::Invalid(format!("Change #{id} は{why}")));
            }
            out.push(c);
        }
        Ok(out)
    }

    pub fn propose_bundle(&self, b: &NewBundle) -> Result<Bundle> {
        self.check_bundle_changes(&b.repo, &b.change_ids)?;
        self.insert_bundle(b, BundleState::Proposed)
    }

    /// 人間が変更スタックの画面で選んだ Change から Bundle を作る。
    /// 画面で作ること自体が人間の判断なので、提案中を経ずに承認済みで作る
    /// （オーケストレーターがすぐに PR 用ブランチを作るか、分岐元へマージする）。
    /// やり取りに人間の判断として残し、Main session に知らせる。
    pub fn create_bundle_by_human(&self, b: &NewBundle) -> Result<Bundle> {
        let title = b.title.trim();
        if title.is_empty() {
            return Err(Error::Invalid("Bundle のタイトルを書いてください".into()));
        }
        self.check_bundle_changes(&b.repo, &b.change_ids)?;
        let bundle = self.insert_bundle(
            &NewBundle {
                title: title.into(),
                auto: false,
                created_by: "human".into(),
                ..b.clone()
            },
            BundleState::Approved,
        )?;
        let ids: Vec<String> = bundle.change_ids.iter().map(|i| format!("#{i}")).collect();
        self.add_message(&NewMessage {
            epic_id: None,
            kind: MessageKind::Judgment,
            author: "human".into(),
            body: format!(
                "人間が画面で Change {} を選んで Bundle #{}「{}」を作り、承認しました（{}）。",
                ids.join("・"),
                bundle.id,
                bundle.title,
                match bundle.mode {
                    BundleMode::Pr => "PR 用ブランチを作る",
                    BundleMode::Merge => "分岐元のブランチへマージする",
                }
            ),
            reference: Some(format!("bundle:{}", bundle.id)),
            notify_main: true,
        })?;
        Ok(bundle)
    }

    fn insert_bundle(&self, b: &NewBundle, state: BundleState) -> Result<Bundle> {
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO bundles (repo, title, note, change_ids, state, auto, created_by, created_at, updated_at, mode)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)",
            params![
                b.repo,
                b.title,
                b.note,
                serde_json::to_string(&b.change_ids).unwrap(),
                state.as_str(),
                b.auto as i64,
                b.created_by,
                now,
                b.mode.as_str()
            ],
        )?;
        self.get_bundle(self.conn.last_insert_rowid())
    }

    pub fn get_bundle(&self, id: i64) -> Result<Bundle> {
        self.conn
            .query_row(
                &format!("SELECT {} FROM bundles WHERE id = ?1", Bundle::COLUMNS),
                [id],
                Bundle::from_row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("bundle #{id}")))
    }

    pub fn list_bundles(&self) -> Result<Vec<Bundle>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM bundles ORDER BY id DESC",
            Bundle::COLUMNS
        ))?;
        let rows = st.query_map([], Bundle::from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// 承認したときに行うことを変える（提案中・失敗したものだけ）。
    pub fn set_bundle_mode(&self, id: i64, mode: BundleMode) -> Result<()> {
        let b = self.get_bundle(id)?;
        if !matches!(b.state, BundleState::Proposed | BundleState::Failed) {
            return Err(Error::Invalid(format!(
                "bundle #{id} is already {}",
                b.state.as_str()
            )));
        }
        self.conn.execute(
            "UPDATE bundles SET mode = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, mode.as_str(), now_ms()],
        )?;
        Ok(())
    }

    /// Bundle の状態を変える。作り終えた（ブランチ作成済み・マージ済み）ら、失敗の理由を消す。
    pub fn set_bundle_state(
        &self,
        id: i64,
        state: BundleState,
        branch: Option<&str>,
        note: Option<&str>,
    ) -> Result<()> {
        let done = matches!(state, BundleState::Created | BundleState::Merged);
        self.conn.execute(
            "UPDATE bundles SET state = ?2, branch = COALESCE(?3, branch), result = COALESCE(?4, result),
                    failure = CASE WHEN ?6 THEN NULL ELSE failure END, updated_at = ?5 WHERE id = ?1",
            params![id, state.as_str(), branch, note, now_ms(), done],
        )?;
        Ok(())
    }

    /// Bundle を失敗にし、理由の種類と説明を記録する。
    pub fn fail_bundle(&self, id: i64, failure: BundleFailure, note: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE bundles SET state = 'failed', failure = ?2, result = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, failure.as_str(), note, now_ms()],
        )?;
        Ok(())
    }

    /// 失敗した Bundle を、同じ Bundle のまま再挑戦する（新しい Bundle は作らない）。
    /// - 人間（`by` = `human`）: 画面のボタンを押すこと自体が承認なので、承認済みにする（すぐに作り直す）
    /// - Main session: 承認待ち（提案中）に戻す。人間がもう一度承認してから作り直す
    ///   （`auto` の Bundle は人間の事前の許可があるので、そのまま作り直す）
    ///
    /// 衝突の印が残っている Change を含むときは断る（先に change_resolve で解消する）。
    /// 失敗の理由（`failure`）は前回の理由として残す。やり取りに記録を残す。
    pub fn retry_bundle(&self, id: i64, by: &str) -> Result<Bundle> {
        let b = self.get_bundle(id)?;
        if b.state != BundleState::Failed {
            return Err(Error::Invalid(format!(
                "Bundle #{id} は{}です（再挑戦できるのは失敗した Bundle だけ）",
                b.state.label()
            )));
        }
        if b.change_ids.is_empty() {
            return Err(Error::Invalid(format!(
                "Bundle #{id} には Change がありません"
            )));
        }
        for cid in &b.change_ids {
            let c = self.get_change(*cid)?;
            if c.state == ChangeState::Dropped {
                return Err(Error::Invalid(format!(
                    "Change #{cid} は取り下げられています"
                )));
            }
            if let Some(f) = &c.conflict {
                return Err(Error::Invalid(format!(
                    "Change #{cid}「{}」が衝突したままです（{f}）。先に change_resolve({cid}) で競合を解消してください",
                    c.title
                )));
            }
        }
        let human = by == "human";
        let state = if human {
            BundleState::Approved
        } else {
            BundleState::Proposed
        };
        self.conn.execute(
            "UPDATE bundles SET state = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, state.as_str(), now_ms()],
        )?;
        let why = b
            .failure
            .map(|f| format!("（前回の失敗: {}）", f.label()))
            .unwrap_or_default();
        self.add_message(&NewMessage {
            epic_id: None,
            kind: if human {
                MessageKind::Judgment
            } else {
                MessageKind::System
            },
            author: by.into(),
            body: if human {
                format!("人間が Bundle #{id} の再挑戦を承認しました{why}。同じ Bundle のまま作り直します。")
            } else if b.auto {
                format!("Main session が Bundle #{id} を再挑戦にしました{why}。事前の許可があるため、承認を待たずに作り直します。")
            } else {
                format!("Main session が Bundle #{id} を承認待ちに戻しました（再挑戦）{why}。人間が承認すると作り直します。")
            },
            reference: Some(format!("bundle:{id}")),
            notify_main: false,
        })?;
        self.get_bundle(id)
    }

    // ---- 設定値 ----------------------------------------------------------

    /// この Task Board に固有の短い ID（ブランチ名などに使い、別の Board と衝突しないようにする）。
    pub fn board_id(&self) -> Result<String> {
        if let Some(id) = self.get_meta("board_id")? {
            return Ok(id);
        }
        let seed = format!(
            "{}:{}:{:?}",
            now_ms(),
            std::process::id(),
            std::time::Instant::now()
        );
        let h = seed.bytes().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100000001b3)
        });
        let id = format!("{:06x}", h & 0xffffff);
        self.conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('board_id', ?1)",
            [&id],
        )?;
        Ok(self.get_meta("board_id")?.unwrap_or(id))
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;

/// やり取りに書く、操作した人の呼び名。
fn who_label(by: &str) -> &'static str {
    if by == "human" {
        "人間"
    } else {
        "Main session"
    }
}
