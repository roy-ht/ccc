use rusqlite::Connection;

pub(crate) const VERSION: i64 = 4;

/// これより前の版（Task を単位にしていた版）の DB は、開くときに退避して作り直す。
pub(crate) const FIRST_EPIC_VERSION: i64 = 4;

const V1: &str = "
CREATE TABLE epics (
    id              INTEGER PRIMARY KEY,
    title           TEXT NOT NULL,
    goal            TEXT NOT NULL DEFAULT '',
    state           TEXT NOT NULL,
    agent           TEXT,
    machine         TEXT,
    cwd             TEXT NOT NULL DEFAULT '',
    worktree        INTEGER NOT NULL DEFAULT 0,
    base            TEXT,
    depends_on      TEXT NOT NULL DEFAULT '[]',
    permission_mode TEXT,
    workdir         TEXT,
    branch          TEXT,
    base_rev        TEXT,
    summary         TEXT,
    result_path     TEXT,
    created_by      TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL,
    finished_at     INTEGER
);
CREATE TABLE messages (
    id          INTEGER PRIMARY KEY,
    epic_id     INTEGER REFERENCES epics(id),
    kind        TEXT NOT NULL,
    author      TEXT NOT NULL,
    body        TEXT NOT NULL,
    reference   TEXT,
    notify_main INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL
);
CREATE INDEX messages_epic ON messages(epic_id);
CREATE INDEX messages_reference ON messages(reference);
CREATE INDEX messages_notify ON messages(notify_main);
CREATE TABLE outbox (
    id          INTEGER PRIMARY KEY,
    target      TEXT NOT NULL,
    text        TEXT NOT NULL,
    attempts    INTEGER NOT NULL DEFAULT 0,
    last_error  TEXT,
    dropped     INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL,
    sent_at     INTEGER
);
CREATE TABLE agents (
    name        TEXT PRIMARY KEY,
    role        TEXT NOT NULL,
    epic_id     INTEGER,
    live        INTEGER NOT NULL,
    status      TEXT,
    status_kind TEXT,
    status_msg  TEXT,
    address     TEXT,
    updated_at  INTEGER NOT NULL
);
CREATE TABLE changes (
    id          INTEGER PRIMARY KEY,
    epic_id     INTEGER REFERENCES epics(id),
    repo        TEXT NOT NULL,
    branch      TEXT NOT NULL,
    base_rev    TEXT NOT NULL,
    head_rev    TEXT NOT NULL,
    change_id   TEXT NOT NULL UNIQUE,
    title       TEXT NOT NULL,
    state       TEXT NOT NULL,
    conflict    TEXT,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE TABLE bundles (
    id          INTEGER PRIMARY KEY,
    repo        TEXT NOT NULL,
    title       TEXT NOT NULL,
    note        TEXT NOT NULL DEFAULT '',
    change_ids  TEXT NOT NULL,
    state       TEXT NOT NULL,
    auto        INTEGER NOT NULL DEFAULT 0,
    branch      TEXT,
    result      TEXT,
    created_by  TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

/// Project（作業の対象: ローカルのディレクトリ、またはリモートの接続先＋ディレクトリ）。
/// Epic はどれか 1 つの Project に属する（v1 で作った Epic は Project なし）。
const V2: &str = "
CREATE TABLE projects (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    host        TEXT,
    dir         TEXT NOT NULL,
    color       INTEGER NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
ALTER TABLE epics ADD COLUMN project_id INTEGER REFERENCES projects(id);
CREATE INDEX epics_project ON epics(project_id);
";

/// Project の worktree に持ち込むもの（Project のディレクトリからの相対パスの JSON 配列）。
/// - shared: 共有するディレクトリ（worktree にはシンボリックリンクを置く。生成物を本来の場所に出すため）
/// - copied: 複製するファイル（worktree を作るときに複製する。.env など）
const V3: &str = "
ALTER TABLE projects ADD COLUMN shared TEXT NOT NULL DEFAULT '[]';
ALTER TABLE projects ADD COLUMN copied TEXT NOT NULL DEFAULT '[]';
";

/// Epic の中の作業（Task）と、Epic を再開するための情報。
/// - epics.handoff: Epic Agent が書き残す、作業を再開するのに必要十分な情報
/// - epics.session_id: Epic Agent の claude の会話の ID（起こし直すときに --resume で続ける）
/// - tasks: Epic の中の作業。番号（seq）は Epic ごとの連番で、「#11.3」のように呼ぶ
const V4: &str = "
ALTER TABLE epics ADD COLUMN handoff TEXT NOT NULL DEFAULT '';
ALTER TABLE epics ADD COLUMN session_id TEXT;
CREATE TABLE tasks (
    id          INTEGER PRIMARY KEY,
    epic_id     INTEGER NOT NULL REFERENCES epics(id),
    seq         INTEGER NOT NULL,
    title       TEXT NOT NULL,
    detail      TEXT NOT NULL DEFAULT '',
    state       TEXT NOT NULL,
    handoff     TEXT NOT NULL DEFAULT '',
    created_by  TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    UNIQUE(epic_id, seq)
);
CREATE INDEX tasks_epic ON tasks(epic_id);
";

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current >= VERSION {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    if current < 1 {
        tx.execute_batch(V1)?;
    }
    if current < 2 {
        tx.execute_batch(V2)?;
    }
    if current < 3 {
        tx.execute_batch(V3)?;
    }
    if current < 4 {
        tx.execute_batch(V4)?;
    }
    tx.pragma_update(None, "user_version", VERSION)?;
    tx.commit()?;
    Ok(())
}
