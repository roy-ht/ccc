use rusqlite::Connection;

pub(crate) const VERSION: i64 = 2;

const V1: &str = "
CREATE TABLE tasks (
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
    task_id     INTEGER REFERENCES tasks(id),
    kind        TEXT NOT NULL,
    author      TEXT NOT NULL,
    body        TEXT NOT NULL,
    reference   TEXT,
    notify_main INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL
);
CREATE INDEX messages_task ON messages(task_id);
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
    task_id     INTEGER,
    live        INTEGER NOT NULL,
    status      TEXT,
    status_kind TEXT,
    status_msg  TEXT,
    address     TEXT,
    updated_at  INTEGER NOT NULL
);
CREATE TABLE changes (
    id          INTEGER PRIMARY KEY,
    task_id     INTEGER REFERENCES tasks(id),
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
/// タスクはどれか 1 つの Project に属する（v1 で作ったタスクは Project なし）。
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
ALTER TABLE tasks ADD COLUMN project_id INTEGER REFERENCES projects(id);
CREATE INDEX tasks_project ON tasks(project_id);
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
    tx.pragma_update(None, "user_version", VERSION)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
pub(crate) const V1_FOR_TEST: &str = V1;
