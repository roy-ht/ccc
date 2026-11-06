//! Task Board の保存層。
//!
//! ccc2 本体（GUI とオーケストレーター）と、エージェント向け MCP サーバーの両方が
//! 同じ SQLite ファイルを開く。書き込みは WAL で並行に行い、相手の書き込みは
//! `data_version` の変化で気づく（`Board::data_version`）。

pub mod exchange;
pub mod files;
mod level;
mod model;
mod schema;
pub mod text;

pub use exchange::{Exchange, Link, LinkOrigin};
pub use level::Level;
pub use model::*;

use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};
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

const FOCUS_KEY: &str = "main_focus";

/// `path` の SQLite の版が `first` より前（0 は新しいファイルなので除く）なら、
/// `<名前>.<label>.bak.db` に退避する（-wal / -shm も）。作りの変わった古い DB を消さずに残すため。
pub(crate) fn set_aside_old(path: &Path, first: i64, label: &str) -> Result<()> {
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
    let bak = path.with_file_name(format!("{stem}.{label}.bak.db"));
    std::fs::rename(path, &bak).map_err(|e| Error::Invalid(format!("{}: {e}", bak.display())))?;
    for ext in ["-wal", "-shm"] {
        let side = PathBuf::from(format!("{}{ext}", path.display()));
        if side.exists() {
            let _ = std::fs::rename(&side, PathBuf::from(format!("{}{ext}", bak.display())));
        }
    }
    Ok(())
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
        set_aside_old(path, schema::FIRST_EPIC_VERSION, "v3")?;
        let conn = Connection::open(path)?;
        Self::init(conn)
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
        schema::migrate(&conn)?;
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
        if t.title.trim().is_empty() {
            return Err(Error::Invalid("title is empty".into()));
        }
        for d in &t.depends_on {
            self.get_epic(*d)?;
        }
        if let Some(p) = t.project_id {
            self.get_project(p)?;
        }
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO epics (title, goal, state, machine, cwd, worktree, base, depends_on,
                                permission_mode, created_by, created_at, updated_at, project_id)
             VALUES (?1, ?2, 'pending', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11)",
            params![
                t.title.trim(),
                t.goal,
                t.machine,
                t.cwd,
                t.worktree as i64,
                t.base,
                serde_json::to_string(&t.depends_on).unwrap(),
                t.permission_mode,
                t.created_by,
                now,
                t.project_id
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.add_message(&NewMessage {
            epic_id: Some(id),
            kind: MessageKind::System,
            author: t.created_by.clone(),
            body: format!("Epic を作成しました: {}", t.title.trim()),
            reference: None,
            notify_main: false,
        })?;
        self.get_epic(id)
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
        Ok(())
    }

    pub fn set_epic_agent(&self, id: i64, agent: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET agent = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, agent, now_ms()],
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

    /// 依存がすべて完了している待機中の Epic。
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
        ready.sort_by_key(|t| t.id);
        Ok(ready)
    }

    // ---- Epic の中の作業（Task）・再開の情報 -------------------------------

    /// Epic に作業を足す。番号は Epic ごとの連番。
    pub fn add_task(&self, epic_id: i64, title: &str, detail: &str, by: &str) -> Result<Task> {
        self.get_epic(epic_id)?;
        if title.trim().is_empty() {
            return Err(Error::Invalid("title is empty".into()));
        }
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
        let seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM tasks WHERE epic_id = ?1",
            [epic_id],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO tasks (epic_id, seq, title, detail, state, created_by, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'todo', ?5, ?6, ?6)",
            params![epic_id, seq, title.trim(), detail, by, now],
        )?;
        tx.execute(
            "UPDATE epics SET updated_at = ?2 WHERE id = ?1",
            params![epic_id, now],
        )?;
        tx.commit()?;
        self.get_task(epic_id, seq)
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

    pub fn update_task(&self, epic_id: i64, seq: i64, u: &TaskUpdate) -> Result<Task> {
        let t = self.get_task(epic_id, seq)?;
        let now = now_ms();
        self.conn.execute(
            "UPDATE tasks SET state = ?3, title = ?4, detail = ?5, handoff = ?6, updated_at = ?7
             WHERE epic_id = ?1 AND seq = ?2",
            params![
                epic_id,
                seq,
                u.state.unwrap_or(t.state).as_str(),
                u.title.as_deref().map(str::trim).unwrap_or(&t.title),
                u.detail.as_deref().unwrap_or(&t.detail),
                u.handoff.as_deref().unwrap_or(&t.handoff),
                now
            ],
        )?;
        self.conn.execute(
            "UPDATE epics SET updated_at = ?2 WHERE id = ?1",
            params![epic_id, now],
        )?;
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
    pub fn set_epic_handoff(&self, id: i64, handoff: &str) -> Result<()> {
        self.get_epic(id)?;
        self.conn.execute(
            "UPDATE epics SET handoff = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, handoff, now_ms()],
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
            "INSERT INTO projects (name, host, dir, color, created_at, updated_at, shared, copied)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7)",
            params![
                name,
                p.host.as_deref().map(str::trim),
                p.dir.trim(),
                color as i64,
                now,
                json_list(&p.shared),
                json_list(&p.copied)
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
            "UPDATE projects SET name = ?2, host = ?3, dir = ?4, updated_at = ?5, shared = ?6, copied = ?7
             WHERE id = ?1",
            params![
                id,
                name,
                p.host.as_deref().map(str::trim),
                p.dir.trim(),
                now_ms(),
                json_list(&p.shared),
                json_list(&p.copied)
            ],
        )?;
        self.get_project(id)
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

    pub fn propose_bundle(&self, b: &NewBundle) -> Result<Bundle> {
        if b.change_ids.is_empty() {
            return Err(Error::Invalid("bundle has no changes".into()));
        }
        for id in &b.change_ids {
            let c = self.get_change(*id)?;
            if c.repo != b.repo {
                return Err(Error::Invalid(format!(
                    "change #{id} is in another repository"
                )));
            }
        }
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO bundles (repo, title, note, change_ids, state, auto, created_by, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'proposed', ?5, ?6, ?7, ?7)",
            params![
                b.repo,
                b.title,
                b.note,
                serde_json::to_string(&b.change_ids).unwrap(),
                b.auto as i64,
                b.created_by,
                now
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

    pub fn set_bundle_state(
        &self,
        id: i64,
        state: BundleState,
        branch: Option<&str>,
        note: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE bundles SET state = ?2, branch = COALESCE(?3, branch), result = COALESCE(?4, result),
                    updated_at = ?5 WHERE id = ?1",
            params![id, state.as_str(), branch, note, now_ms()],
        )?;
        Ok(())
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
