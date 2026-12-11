//! 会話の履歴（specs/ccc2/chat.md 3 章）。
//!
//! claude の会話の記録（transcript の JSONL）から**会話の本文だけ**を少しずつ取り込み、
//! アカウントごとの `chat.db` に残す（claude は古い transcript を消すため）。
//!
//! - 取り込むのは、人間・ccc2 の入力の文章と、claude の返答の文章。道具は名前だけを残し、引数や結果は残さない。
//!   ただし ccc2 の道具の引数・結果からは、会話欄のラベルに使う Project の名前と Epic の番号だけを残す（topic.rs）
//! - claude が作業している途中に送られた入力は、user の行ではなく `queued_command` の attachment の行に残る。
//!   人間（`origin.kind` が `human`）の入力だけをこの行から取り込み、送った時刻の位置に置く。
//!   道具の結果に付けて写された同じ文（`The user sent a new message while you were working: ...`）は
//!   user の行の中の tool_result にあるので取り込まない（2 回出さない）
//! - サブエージェントの会話（isSidechain）と、claude の内部向けの行（isMeta）は取り込まない
//! - claude が user の発言として差し込む知らせは、人間の発言にせず「システム」（`ChatRole::System`）にする。
//!   見分けは行の印で行う: 会話の要約は `isCompactSummary`、裏の作業の知らせは `origin.kind` が `task-notification`。
//!   人間の文に混ざった `<system-reminder>` には印が無いので、文字列で分ける（`split_reminders`）。
//!   印を残していなかった頃に取り込んだ行は、読み出すときに先頭の決まった文で見分ける（`legacy_system`）
//! - 知らない種類の行は読み飛ばす。書きかけの行（改行で終わっていない）は次に回す
//! - 同じ行（uuid）は 1 回だけ（`--resume` で前の会話が新しい記録に写されても重ならない）
//!
//! Task Board とは別のファイルにする（量が多く、Task Board の版の作り直しで消したくないため）。

use crate::background::BgTask;
use crate::db::query_list;
use crate::topic::ToolTopic;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// 会話の履歴の作り。版 1 を基準に固定し、それより後の変更は `steps` に足す（migrate.rs の決まり）。
pub(crate) const LAYOUT: crate::migrate::Layout = crate::migrate::Layout {
    name: "会話の履歴",
    base_version: 1,
    base: BASE,
    // 版 2: 裏の作業（background.rs）
    // 版 3: 道具の話題の材料（topic.rs の ToolTopic の JSON。空なら無し）。前から取り込んでいた記録は、
    //       topics_done = 0 のものを次の取り込みで最初から読み直して埋める（backfill_topics）
    steps: &[
        crate::background::STEP_TABLES,
        "ALTER TABLE chat_messages ADD COLUMN topic TEXT NOT NULL DEFAULT '';
         ALTER TABLE chat_files ADD COLUMN topics_done INTEGER NOT NULL DEFAULT 0;
         UPDATE chat_files SET topics_done = 1 WHERE offset = 0;",
        // 版 4: 画面に出さない行（キャッシュを保つ入力とその返事。docs/ccc2-cache-keepalive.md）。
        //       返事の行は parentUuid で前の行につながるので、隠した行の uuid を覚えて後の取り込みでもたどる
        "CREATE TABLE chat_hidden (uuid TEXT PRIMARY KEY);",
    ],
};

/// ccc2 がキャッシュを保つために送る入力（docs/ccc2-cache-keepalive.md）。会話の画面・未読・話題・直近の会話に出さない。
pub const KEEPALIVE_PROMPT: &str = "[ccc] keepalive";

/// 版 1 の表（**書き換えない**）。
const BASE: &str = "
CREATE TABLE IF NOT EXISTS chat_messages (
    id          INTEGER PRIMARY KEY,
    agent       TEXT NOT NULL,
    epic_id     INTEGER,
    session_id  TEXT,
    uuid        TEXT NOT NULL UNIQUE,
    role        TEXT NOT NULL,
    text        TEXT NOT NULL,
    created_at  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS chat_messages_agent ON chat_messages(agent, id);
CREATE TABLE IF NOT EXISTS chat_files (
    path        TEXT PRIMARY KEY,
    agent       TEXT NOT NULL,
    epic_id     INTEGER,
    offset      INTEGER NOT NULL DEFAULT 0,
    updated_at  INTEGER NOT NULL
);
";

/// 会話の 1 件。
#[derive(Debug, Clone, PartialEq)]
pub struct ChatMessage {
    pub id: i64,
    pub agent: String,
    pub epic_id: Option<i64>,
    pub role: ChatRole,
    pub text: String,
    /// 書かれた時刻（ミリ秒）
    pub created_at: i64,
    /// 道具（Tool）の話題の材料（ccc2 の道具の Project・Epic。topic.rs）。
    /// claude の返事（Assistant）に付いているものは、thread_post で別の Project に書いた発言の札
    pub topic: Option<ToolTopic>,
}

/// 誰の発言か。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRole {
    /// 人間が書いたもの（TUI に直接打ったもの・ccc2 の入力欄から送ったもの）
    Human,
    /// ccc2 が送ったもの（`[ccc]` で始まる知らせ・指示）
    Ccc,
    /// claude の返答
    Assistant,
    /// claude が道具を使った（名前だけ）
    Tool,
    /// claude が user の発言として会話に差し込んだ知らせ（人間の発言ではない）
    System(SystemKind),
}

/// claude が差し込む知らせの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemKind {
    /// 会話の要約（文脈が尽きて続きから始めたときの `This session is being continued ...`）
    Summary,
    /// 裏で動かした作業が終わった知らせ（`<task-notification>`）
    TaskNotice,
    /// 発言に付く補足（`<system-reminder>`）
    Reminder,
}

impl SystemKind {
    /// 閉じた状態で出す短い見出し。
    pub fn title(self) -> &'static str {
        match self {
            SystemKind::Summary => "会話の要約",
            SystemKind::TaskNotice => "作業完了の知らせ",
            SystemKind::Reminder => "補足（system-reminder）",
        }
    }
}

impl ChatRole {
    fn as_str(self) -> &'static str {
        match self {
            ChatRole::Human => "human",
            ChatRole::Ccc => "ccc",
            ChatRole::Assistant => "assistant",
            ChatRole::Tool => "tool",
            ChatRole::System(SystemKind::Summary) => "system:summary",
            ChatRole::System(SystemKind::TaskNotice) => "system:task",
            ChatRole::System(SystemKind::Reminder) => "system:reminder",
        }
    }

    fn parse(s: &str) -> ChatRole {
        match s {
            "ccc" => ChatRole::Ccc,
            "assistant" => ChatRole::Assistant,
            "tool" => ChatRole::Tool,
            "system:summary" => ChatRole::System(SystemKind::Summary),
            "system:task" => ChatRole::System(SystemKind::TaskNotice),
            "system:reminder" => ChatRole::System(SystemKind::Reminder),
            _ => ChatRole::Human,
        }
    }
}

pub struct ChatStore {
    conn: Connection,
}

/// transcript の 1 行から取り出したもの。
#[derive(Debug, PartialEq)]
struct Entry {
    uuid: String,
    session_id: Option<String>,
    created_at: i64,
    role: ChatRole,
    text: String,
    topic: Option<ToolTopic>,
}

impl ChatStore {
    pub fn open(path: &Path) -> crate::Result<ChatStore> {
        crate::db::open_file(path, Some(LAYOUT.base_version), Self::init)
    }

    pub fn open_in_memory() -> crate::Result<ChatStore> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> crate::Result<ChatStore> {
        crate::db::use_wal(&conn)?;
        LAYOUT.apply(&conn)?;
        Ok(ChatStore { conn })
    }

    /// 取り込む transcript を覚える（エージェントと結びつける）。
    pub fn watch(&self, path: &str, agent: &str, epic_id: Option<i64>) -> crate::Result<()> {
        self.conn.execute(
            "INSERT INTO chat_files (path, agent, epic_id, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(path) DO UPDATE SET agent = ?2, epic_id = ?3",
            params![path, agent, epic_id, crate::now_ms()],
        )?;
        Ok(())
    }

    /// 覚えている transcript の、前回より後ろを取り込む。取り込んだ件数を返す。
    pub fn ingest_all(&self) -> crate::Result<usize> {
        self.ingest_all_at(crate::now_ms())
    }

    /// `ingest_all` の本体。古い裏の作業の記録を消す基準の時刻を `now` で渡す
    /// （試験は記録の時刻で固定する。壁時計だと、記録が古くなった日から消えて結果が変わる）。
    pub(crate) fn ingest_all_at(&self, now: i64) -> crate::Result<usize> {
        let files: Vec<(String, String, Option<i64>, i64)> = {
            query_list(
                &self.conn,
                "SELECT path, agent, epic_id, offset FROM chat_files",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?
        };
        let mut n = 0;
        for (path, agent, epic, offset) in files {
            self.backfill_topics(&path, offset)?;
            n += self.ingest_file(&path, &agent, epic, offset)?;
        }
        crate::background::prune(&self.conn, now)?;
        Ok(n)
    }

    /// エージェントが待っている裏の作業（`since` より後に始まり、まだ終わっていないもの）。
    pub fn background(&self, agent: &str, since: i64, now: i64) -> crate::Result<Vec<BgTask>> {
        Ok(crate::background::pending(&self.conn, agent, since, now)?)
    }

    /// 動いているエージェントの端末を覚え、その端末で動き始めた時刻（ミリ秒）を返す。
    /// 端末が変わった（起動し直した）ら、今を新しい始まりにする（前のプロセスの裏の作業は数えない）。
    pub fn agent_live_since(&self, agent: &str, address: &str, now: i64) -> crate::Result<i64> {
        Ok(crate::background::live_since(
            &self.conn, agent, address, now,
        )?)
    }

    /// エージェントが止まったことを覚える（次に動いたときは、そこからを始まりにする）。
    pub fn agent_stopped(&self, agent: &str) -> crate::Result<()> {
        Ok(crate::background::forget_agent(&self.conn, agent)?)
    }

    /// 話題の材料を残していなかった頃に取り込んだ記録（`offset` まで）を読み直し、材料だけを埋める（1 回だけ）。
    /// 裏の作業の事実は読み直さない（同じものを 2 回数えないため）。
    fn backfill_topics(&self, path: &str, offset: i64) -> crate::Result<()> {
        let done: i64 = self
            .conn
            .query_row(
                "SELECT topics_done FROM chat_files WHERE path = ?1",
                [path],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(1);
        if done != 0 {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        if let Ok(mut f) = std::fs::File::open(path) {
            let mut buf = vec![];
            if f.read_to_end(&mut buf).is_ok() {
                let end = (offset.max(0) as usize).min(buf.len());
                for line in buf[..end].split(|b| *b == b'\n') {
                    let Ok(v) = serde_json::from_slice::<Value>(line) else {
                        continue;
                    };
                    for e in parse_value(&v).into_iter().filter(|e| e.topic.is_some()) {
                        let topic = e.topic.as_ref().map(ToolTopic::to_db).unwrap_or_default();
                        // 道具の行は前から有る（材料を足す）。結果の行は新しく入れる（読み出すときは時刻の順）
                        tx.execute(
                            "UPDATE chat_messages SET topic = ?2 WHERE uuid = ?1",
                            params![e.uuid, topic],
                        )?;
                        let agent_epic: Option<(String, Option<i64>)> = tx
                            .query_row(
                                "SELECT agent, epic_id FROM chat_files WHERE path = ?1",
                                [path],
                                |r| Ok((r.get(0)?, r.get(1)?)),
                            )
                            .optional()?;
                        if let Some((agent, epic)) = agent_epic {
                            tx.execute(
                                "INSERT OR IGNORE INTO chat_messages (agent, epic_id, session_id, uuid, role, text, created_at, topic)
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                                params![agent, epic, e.session_id, e.uuid, e.role.as_str(), e.text, e.created_at, topic],
                            )?;
                        }
                    }
                }
            }
        }
        tx.execute(
            "UPDATE chat_files SET topics_done = 1 WHERE path = ?1",
            [path],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn ingest_file(
        &self,
        path: &str,
        agent: &str,
        epic: Option<i64>,
        offset: i64,
    ) -> crate::Result<usize> {
        let Ok(mut f) = std::fs::File::open(path) else {
            return Ok(0);
        };
        let len = f.metadata().map(|m| m.len() as i64).unwrap_or(0);
        // 小さくなっていたら（作り直された）最初から
        let start = if len < offset { 0 } else { offset };
        if len == start {
            return Ok(0);
        }
        if f.seek(SeekFrom::Start(start as u64)).is_err() {
            return Ok(0);
        }
        let mut buf = vec![];
        if f.read_to_end(&mut buf).is_err() {
            return Ok(0);
        }
        // 改行で終わる分だけ（書きかけの行は次に回す）
        let Some(last_nl) = buf.iter().rposition(|b| *b == b'\n') else {
            return Ok(0);
        };
        let tx = self.conn.unchecked_transaction()?;
        let mut n = 0;
        for line in buf[..=last_nl].split(|b| *b == b'\n') {
            let Ok(v) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            let session = v["sessionId"].as_str();
            for f in crate::background::facts(&v) {
                crate::background::apply(&tx, agent, session, &f)?;
            }
            if hide_keepalive(&tx, &v)? {
                continue;
            }
            for e in parse_value(&v) {
                let topic = e.topic.as_ref().map(ToolTopic::to_db).unwrap_or_default();
                n += tx.execute(
                    "INSERT OR IGNORE INTO chat_messages (agent, epic_id, session_id, uuid, role, text, created_at, topic)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![agent, epic, e.session_id, e.uuid, e.role.as_str(), e.text, e.created_at, topic],
                )?;
            }
        }
        tx.execute(
            "UPDATE chat_files SET offset = ?2, updated_at = ?3 WHERE path = ?1",
            params![path, start + last_nl as i64 + 1, crate::now_ms()],
        )?;
        tx.commit()?;
        Ok(n)
    }

    /// エージェントの会話（古い順に、新しい方から `limit` 件）。
    pub fn messages(&self, agent: &str, limit: i64) -> crate::Result<Vec<ChatMessage>> {
        query_list(&self.conn, "SELECT id, agent, epic_id, role, text, created_at, topic FROM
               (SELECT * FROM chat_messages WHERE agent = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2)
             ORDER BY created_at, id", params![agent, limit], row_message)
    }

    /// `before`（会話の 1 件）より前の、話題の材料のある道具の行（新しい順に `limit` 件）。
    /// 読み込んだ範囲より前に決まった Main session の対象を知るために使う。
    pub fn topics_before(
        &self,
        agent: &str,
        before: &ChatMessage,
        limit: i64,
    ) -> crate::Result<Vec<ToolTopic>> {
        let rows: Vec<String> = query_list(
            &self.conn,
            "SELECT topic FROM chat_messages WHERE agent = ?1 AND topic <> '' AND role = 'tool'
               AND (created_at < ?2 OR (created_at = ?2 AND id < ?3))
             ORDER BY created_at DESC, id DESC LIMIT ?4",
            params![agent, before.created_at, before.id, limit],
            |r| r.get(0),
        )?;
        Ok(rows.iter().filter_map(|s| ToolTopic::from_db(s)).collect())
    }

    /// エージェントの会話の、最後の更新の印（画面が読み直すかどうかを決める）。
    pub fn last_id(&self, agent: &str) -> crate::Result<i64> {
        Ok(self
            .conn
            .query_row(
                "SELECT MAX(id) FROM chat_messages WHERE agent = ?1",
                [agent],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten()
            .unwrap_or(0))
    }
}

/// chat_messages の行（id, agent, epic_id, role, text, created_at, topic の順）を会話の 1 件にする。
/// 古い取り込みの見分け（legacy_system・貼り付けの包みの知らせ）もここで行う（会話欄と検索で同じにする）。
pub(crate) fn row_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<ChatMessage> {
    let text: String = r.get(4)?;
    let (role, text) = match ChatRole::parse(&r.get::<_, String>(3)?) {
        // 貼り付けの包みを見分けていなかった頃に人間の発言として取り込んだ知らせも ccc2 からにする
        ChatRole::Human => match legacy_system(&text) {
            Some(kind) => (ChatRole::System(kind), text),
            None => input_role_text(&text),
        },
        role => (role, text),
    };
    Ok(ChatMessage {
        id: r.get(0)?,
        agent: r.get(1)?,
        epic_id: r.get(2)?,
        role,
        text,
        created_at: r.get(5)?,
        topic: ToolTopic::from_db(&r.get::<_, String>(6)?),
    })
}

/// transcript の 1 行（読んだもの）から、取り込む本文を取り出す。
fn parse_value(v: &Value) -> Vec<Entry> {
    let kind = v["type"].as_str().unwrap_or("");
    if !matches!(kind, "user" | "assistant" | "attachment")
        || v["isSidechain"].as_bool() == Some(true)
        || v["isMeta"].as_bool() == Some(true)
    {
        return vec![];
    }
    let Some(uuid) = v["uuid"].as_str() else {
        return vec![];
    };
    let created_at = v["timestamp"].as_str().and_then(parse_time).unwrap_or(0);
    let session_id = v["sessionId"].as_str().map(str::to_string);
    let entry = |i: usize, role, text: String| Entry {
        uuid: if i == 0 {
            uuid.to_string()
        } else {
            format!("{uuid}#{i}")
        },
        session_id: session_id.clone(),
        created_at,
        role,
        text,
        topic: None,
    };
    let content = &v["message"]["content"];
    let mut out = vec![];
    if kind == "attachment" {
        let Some((text, system)) = queued_prompt(&v["attachment"]) else {
            return vec![];
        };
        let text = text.trim();
        if text.is_empty() || is_internal(text) {
            return vec![];
        }
        let (role, text) = match system {
            Some(r) => (r, text.to_string()),
            None => input_role_text(text),
        };
        out.push(entry(0, role, text));
    } else if kind == "user" {
        // ccc2 の道具の結果からは、話題の材料（作った Epic の番号など）だけを残す（本文は残さない）
        if let Value::Array(a) = content {
            for (i, b) in a.iter().enumerate() {
                if b["type"] != "tool_result" {
                    continue;
                }
                if let Some(t) = crate::topic::from_tool_result(&input_text(&b["content"])) {
                    out.push(Entry {
                        uuid: format!("{uuid}#r{i}"),
                        topic: Some(t),
                        ..entry(i, ChatRole::Tool, String::new())
                    });
                }
            }
        }
        let text = input_text(content);
        // 人間が先頭に `/名前 本文` と書いて呼んだ skill は、claude が包んで記録する。人間の入力として取り込む
        let text = command_input(text.trim()).unwrap_or(text);
        let text = text.trim();
        if text.is_empty() || is_internal(text) {
            return out;
        }
        let (role, text) = if v["isCompactSummary"].as_bool() == Some(true) {
            (ChatRole::System(SystemKind::Summary), text.to_string())
        } else if v["origin"]["kind"] == "task-notification" {
            (ChatRole::System(SystemKind::TaskNotice), text.to_string())
        } else {
            input_role_text(text)
        };
        out.push(entry(0, role, text));
    } else if let Value::Array(a) = content {
        for (i, b) in a.iter().enumerate() {
            match b["type"].as_str() {
                Some("text") => {
                    let t = b["text"].as_str().unwrap_or("").trim();
                    if !t.is_empty() {
                        out.push(entry(i, ChatRole::Assistant, t.to_string()));
                    }
                }
                Some("tool_use") | Some("server_tool_use") => {
                    let name = b["name"].as_str().unwrap_or("").to_string();
                    // Main が別の Project に書いた発言（thread_post）は、その Project の札の付いた返事として残す
                    if let Some((project, text)) = crate::topic::thread_post(&name, &b["input"]) {
                        out.push(Entry {
                            topic: Some(ToolTopic {
                                project: Some(project),
                                epics: vec![],
                            }),
                            ..entry(i, ChatRole::Assistant, text)
                        });
                        continue;
                    }
                    let topic = crate::topic::from_tool_use(&name, &b["input"]);
                    out.push(Entry {
                        topic,
                        ..entry(i, ChatRole::Tool, name)
                    });
                }
                _ => {}
            }
        }
    }
    out
}

/// キャッシュを保つ入力（`KEEPALIVE_PROMPT`）の行と、それに続く返事の回の行なら、隠す印を付けて true。
/// 返事の回は、隠した行を parentUuid でたどり、次の本物の入力（人間・`[ccc]` の入力）の手前までとする。
fn hide_keepalive(tx: &rusqlite::Transaction, v: &Value) -> crate::Result<bool> {
    let Some(uuid) = v["uuid"].as_str() else {
        return Ok(false);
    };
    let input = new_input_text(v);
    let hide = match input.as_deref() {
        Some(t) => {
            let t = t.trim();
            t == KEEPALIVE_PROMPT || unwrap_pasted(t) == Some(KEEPALIVE_PROMPT)
        }
        None => match v["parentUuid"].as_str() {
            Some(p) => tx
                .query_row("SELECT 1 FROM chat_hidden WHERE uuid = ?1", [p], |_| Ok(()))
                .optional()?
                .is_some(),
            None => false,
        },
    };
    if hide {
        tx.execute(
            "INSERT OR IGNORE INTO chat_hidden (uuid) VALUES (?1)",
            [uuid],
        )?;
    }
    Ok(hide)
}

/// 行が新しい入力（人間・ccc2 の入力・claude の知らせ。道具の結果・補足は除く）なら、その本文。
fn new_input_text(v: &Value) -> Option<String> {
    if v["isMeta"].as_bool() == Some(true) || v["isSidechain"].as_bool() == Some(true) {
        return None;
    }
    match v["type"].as_str() {
        Some("attachment") => queued_prompt(&v["attachment"]).map(|(t, _)| t),
        Some("user") => {
            // 要約・裏の作業の知らせも、返事の回の続きではなく新しい入力として扱う
            let content = &v["message"]["content"];
            if let Value::Array(a) = content
                && a.iter().any(|b| b["type"] == "tool_result")
            {
                return None;
            }
            let t = input_text(content);
            (!t.trim().is_empty()).then_some(t)
        }
        _ => None,
    }
}

/// 入力の本文（文字列か、text の塊の並び。画像などの塊は除く）。
fn input_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// 入力が ccc2 からか人間からか（`[ccc]` で始まれば ccc2）と、取り込む本文。
/// 長い知らせは claude の入力欄に貼り付けとして入り、記録では全体が `<pasted_content id="…">` で包まれる。
/// 包みの中身が `[ccc]` で始まるものも ccc2 からとし、本文は包みを外したものにする。
fn input_role_text(text: &str) -> (ChatRole, String) {
    if text.starts_with("[ccc]") {
        return (ChatRole::Ccc, text.to_string());
    }
    match unwrap_pasted(text) {
        Some(inner) if inner.starts_with("[ccc]") => (ChatRole::Ccc, inner.to_string()),
        _ => (ChatRole::Human, text.to_string()),
    }
}

/// 全体が 1 つの貼り付け（`<pasted_content id="…">…</pasted_content id="…">`）の入力なら、その中身（前後の空白を除く）。
/// 前後に別の文があるもの・貼り付けが 2 つ以上あるものは None。
pub fn unwrap_pasted(text: &str) -> Option<&str> {
    const OPEN: &str = "<pasted_content";
    let rest = text.trim().strip_prefix(OPEN)?;
    let end = rest.find('>')?;
    let attrs = &rest[..end];
    if attrs.contains(['\n', '<']) {
        return None;
    }
    let close = format!("</pasted_content{attrs}>");
    let inner = rest[end + 1..].strip_suffix(close.as_str())?;
    if inner.contains(OPEN) || inner.contains("</pasted_content") {
        return None;
    }
    Some(inner.trim())
}

/// 会話欄に出すための、人間の入力から貼り付けの印（`<pasted_content id="…">` と `</pasted_content id="…">`）だけを外した文。
/// 中身・前後の文・順序はそのまま。印の前後で文がつながる場合だけ改行を 1 つ足し、貼り付けた部分が別の行から始まるようにする。
/// 閉じの印が無い・id が合わない・入れ子になっているなど崩れたものは、そのまま残す。記録や claude に渡す中身には使わない（表示だけ）。
pub fn strip_pasted_tags(text: &str) -> std::borrow::Cow<'_, str> {
    const OPEN: &str = "<pasted_content";
    let mut out = String::new();
    let mut last = 0; // まだ写していない文の始まり
    let mut from = 0; // 次に探す位置
    while let Some(i) = text[from..].find(OPEN).map(|i| i + from) {
        from = i + OPEN.len();
        let rest = &text[from..];
        let Some(end) = rest.find('>') else {
            break;
        };
        let attrs = &rest[..end];
        if attrs.contains(['\n', '<']) || !(attrs.is_empty() || attrs.starts_with(' ')) {
            continue;
        }
        let body = from + end + 1;
        let close = format!("</pasted_content{attrs}>");
        let Some(c) = text[body..].find(close.as_str()).map(|c| c + body) else {
            continue;
        };
        let inner = &text[body..c];
        if inner.contains(OPEN) || inner.contains("</pasted_content") {
            continue;
        }
        out.push_str(&text[last..i]);
        if !out.is_empty() && !out.ends_with('\n') && !inner.starts_with('\n') {
            out.push('\n');
        }
        out.push_str(inner);
        let after = c + close.len();
        if after < text.len() && !inner.ends_with('\n') && !text[after..].starts_with('\n') {
            out.push('\n');
        }
        last = after;
        from = after;
    }
    if last == 0 {
        return std::borrow::Cow::Borrowed(text);
    }
    out.push_str(&text[last..]);
    std::borrow::Cow::Owned(out)
}

/// 作業中に送られた入力の attachment（`queued_command`）から本文と、知らせならその種類を取り出す。
/// 人間の入力（`origin.kind` が `human`）と、裏の作業の知らせ（`task-notification`。システムとして出す）だけ。
/// サブエージェントの報告（`peer`）は取り込まない（user の行に写されたものも isMeta で除いている）。
fn queued_prompt(a: &Value) -> Option<(String, Option<ChatRole>)> {
    if a["type"] != "queued_command" {
        return None;
    }
    let system = match a["origin"]["kind"].as_str() {
        Some("human") => None,
        Some("task-notification") => Some(ChatRole::System(SystemKind::TaskNotice)),
        _ => return None,
    };
    Some((input_text(&a["prompt"]), system))
}

/// 会話の要約の書き出し（claude が文脈を要約して続きから始めたときに差し込む文）。
const SUMMARY_HEAD: &str = "This session is being continued from a previous conversation";

/// 印を残していなかった頃に人間の発言として取り込んだ知らせを、先頭の決まった文で見分ける。
fn legacy_system(text: &str) -> Option<SystemKind> {
    if text.starts_with(SUMMARY_HEAD) {
        Some(SystemKind::Summary)
    } else if text.starts_with("<task-notification>") && text.ends_with("</task-notification>") {
        Some(SystemKind::TaskNotice)
    } else {
        None
    }
}

/// 発言の一部分。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part<'a> {
    /// 発言そのものの文
    Text(&'a str),
    /// 混ざっている知らせ（タグを含む全体）
    System(SystemKind, &'a str),
}

/// 発言に混ざった `<system-reminder>…</system-reminder>` を分ける。
/// 人間が文の中でタグの名前に触れただけのもの（文の途中の `<system-reminder>` や閉じていないもの）を
/// 取り違えないよう、行の頭の `<system-reminder>` から行の終わりの `</system-reminder>` までだけを知らせとみなす。
/// 前後の文は空白を除いて返し、空なら返さない。
pub fn split_reminders(text: &str) -> Vec<Part<'_>> {
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    let mut out = vec![];
    let mut rest = 0; // まだ返していない文の始まり
    let mut from = 0; // 次に探す位置
    fn push_text<'a>(out: &mut Vec<Part<'a>>, s: &'a str) {
        let s = s.trim();
        if !s.is_empty() {
            out.push(Part::Text(s));
        }
    }
    // 行頭の OPEN を探す
    while let Some(i) = text[from..].find(OPEN).map(|i| i + from) {
        from = i + OPEN.len();
        let line_start = text[..i].rfind('\n').map_or(0, |n| n + 1);
        if !text[line_start..i].trim().is_empty() {
            continue;
        }
        // 行の終わりに来る最初の CLOSE
        let mut end = None;
        let mut j = from;
        while let Some(c) = text[j..].find(CLOSE).map(|c| c + j) {
            let after = c + CLOSE.len();
            let line_end = text[after..].find('\n').map_or(text.len(), |n| n + after);
            if text[after..line_end].trim().is_empty() {
                end = Some(after);
                break;
            }
            j = after;
        }
        let Some(end) = end else {
            break;
        };
        push_text(&mut out, &text[rest..i]);
        out.push(Part::System(SystemKind::Reminder, &text[i..end]));
        rest = end;
        from = end;
    }
    push_text(&mut out, &text[rest..]);
    out
}

/// 人間の発言から、混ざった知らせを除いた文（記憶に渡すときなどに使う）。
pub fn without_reminders(text: &str) -> String {
    split_reminders(text)
        .into_iter()
        .filter_map(|p| match p {
            Part::Text(t) => Some(t),
            Part::System(..) => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// スラッシュコマンドの記録（`<command-name>/deck</command-name>` と `<command-args>本文</command-args>`）のうち、
/// 本文のあるものを、人間が打った形（`/deck 本文`）に戻す。本文の無いもの（`/clear` など）は None（取り込まない）。
/// skill ボタンで入れた `/名前` に、Project の札と本文が続く入力を会話に出すため（Epic #272）。
fn command_input(text: &str) -> Option<String> {
    let between = |open: &str, close: &str| {
        let i = text.find(open)? + open.len();
        let j = text[i..].find(close)? + i;
        Some(text[i..j].trim())
    };
    let name = between("<command-name>", "</command-name>")?;
    let args = between("<command-args>", "</command-args>")?;
    (name.starts_with('/') && !args.is_empty()).then(|| format!("{name} {args}"))
}

/// claude が会話に差し込む内部向けの文章（スラッシュコマンドの記録など）。
fn is_internal(text: &str) -> bool {
    [
        "<command-name>",
        "<command-message>",
        "<local-command-",
        "Caveat: The messages below were generated",
        // 作業中に送られた入力を claude に写した文。本文は queued_command の行から取り込む
        "The user sent a new message while you were working",
    ]
    .iter()
    .any(|p| text.starts_with(p))
}

/// `2026-11-09T01:14:29.123Z` をミリ秒に。
pub(crate) fn parse_time(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[10] != b'T' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let ms = match b.get(19) {
        Some(b'.') => {
            let frac: String = s[20..].chars().take_while(char::is_ascii_digit).collect();
            let frac = format!("{frac:0<3}");
            frac[..3].parse::<i64>().ok()?
        }
        _ => 0,
    };
    // Howard Hinnant の days_from_civil
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 86400 + h * 3600 + mi * 60 + sec) * 1000) + ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn line(v: Value) -> String {
        format!("{v}\n")
    }

    fn user(uuid: &str, content: Value, extra: Value) -> String {
        let mut v = serde_json::json!({
            "type": "user", "uuid": uuid, "sessionId": "s1",
            "timestamp": "2026-11-09T01:14:29.500Z",
            "message": {"role": "user", "content": content}
        });
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        line(v)
    }

    fn assistant(uuid: &str, content: Value) -> String {
        line(serde_json::json!({
            "type": "assistant", "uuid": uuid, "sessionId": "s1",
            "timestamp": "2026-11-09T01:14:31Z",
            "message": {"role": "assistant", "content": content}
        }))
    }

    #[test]
    fn slash_command_records_with_a_body_become_human_inputs() {
        let rec = |c: &str| {
            let v: Value = serde_json::from_str(
                user("u1", serde_json::json!(c), serde_json::json!({})).trim(),
            )
            .unwrap();
            parse_value(&v)
                .into_iter()
                .map(|e| (e.role, e.text))
                .collect::<Vec<_>>()
        };
        // skill ボタンで入れた `/名前` に札と本文が続く入力（Epic #272）
        let got = rec(
            "<command-message>deck</command-message>\n<command-name>/deck</command-name>\n<command-args>[Project: web] 資料を作って</command-args>",
        );
        assert_eq!(
            got,
            vec![(
                ChatRole::Human,
                "/deck [Project: web] 資料を作って".to_string()
            )]
        );
        assert_eq!(crate::topic::input_tag(&got[0].1), Some("web"));
        // 本文の無いコマンド（/clear など）は今までどおり取り込まない
        assert!(rec("<command-name>/clear</command-name>\n<command-message>clear</command-message>\n<command-args></command-args>").is_empty());
    }

    #[test]
    fn two_processes_can_create_the_store_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let hs: Vec<_> = (0..4)
            .map(|_| {
                let p = path.clone();
                std::thread::spawn(move || ChatStore::open(&p).is_ok())
            })
            .collect();
        assert!(hs.into_iter().all(|h| h.join().unwrap()));
    }

    #[test]
    fn ccc2_tool_topics_are_kept_and_old_records_are_filled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s1.jsonl");
        let body = [
            user("u1", serde_json::json!("Epic を作って"), serde_json::json!({})),
            assistant(
                "a1",
                serde_json::json!([
                    {"type": "text", "text": "作ります"},
                    {"type": "tool_use", "id": "t1", "name": "mcp__ccc2__epic_create", "input": {"project": "ccc", "title": "x"}},
                    {"type": "tool_use", "id": "t2", "name": "mcp__ccc2__epic_get", "input": {"epic_id": 88}}
                ]),
            ),
            user(
                "u2",
                serde_json::json!([{"type": "tool_result", "tool_use_id": "t1", "content": [{"type": "text", "text": "ccc の Epic #90 を作成しました。"}]}]),
                serde_json::json!({}),
            ),
        ]
        .concat();
        std::fs::write(&path, &body).unwrap();
        let s = ChatStore::open_in_memory().unwrap();
        s.watch(path.to_str().unwrap(), "main", None).unwrap();
        s.ingest_all().unwrap();
        let m = s.messages("main", 100).unwrap();
        let topics: Vec<_> = m.iter().filter_map(|x| x.topic.clone()).collect();
        assert_eq!(topics.len(), 3, "{m:?}");
        let has = |p: Option<&str>, e: &[i64]| {
            topics
                .iter()
                .any(|t| t.project.as_deref() == p && t.epics == e)
        };
        assert!(
            has(Some("ccc"), &[]) && has(None, &[88]) && has(Some("ccc"), &[90]),
            "{topics:?}"
        );
        // 結果の行の本文は残さない
        assert!(m.iter().all(|x| !x.text.contains("作成しました")));
        let last = m.last().unwrap();
        assert_eq!(s.topics_before("main", last, 5).unwrap().len(), 2);

        // 材料を残していなかった頃に取り込んだもの（topic が空・topics_done = 0）は、次の取り込みで埋める
        s.conn
            .execute_batch(
                "UPDATE chat_messages SET topic = ''; DELETE FROM chat_messages WHERE uuid LIKE '%#r%';
                 UPDATE chat_files SET topics_done = 0;",
            )
            .unwrap();
        assert!(
            s.messages("main", 100)
                .unwrap()
                .iter()
                .all(|x| x.topic.is_none())
        );
        s.ingest_all().unwrap();
        let again = s.messages("main", 100).unwrap();
        assert_eq!(again.iter().filter(|x| x.topic.is_some()).count(), 3);
        assert_eq!(again.len(), m.len());
    }

    #[test]
    fn thread_post_becomes_a_reply_with_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s1.jsonl");
        let body = [
            user("u1", serde_json::json!("[Project: ccc] 調子は？"), serde_json::json!({})),
            assistant(
                "a1",
                serde_json::json!([
                    {"type": "text", "text": "順調です"},
                    {"type": "tool_use", "id": "t1", "name": "mcp__ccc2__thread_post", "input": {"project": "web", "text": "web の #5 が失敗しました"}},
                    {"type": "tool_use", "id": "t2", "name": "mcp__ccc2__epic_get", "input": {"epic_id": 3}}
                ]),
            ),
        ]
        .concat();
        std::fs::write(&path, &body).unwrap();
        let s = ChatStore::open_in_memory().unwrap();
        s.watch(path.to_str().unwrap(), "main", None).unwrap();
        s.ingest_all().unwrap();
        let m = s.messages("main", 100).unwrap();
        let post = m
            .iter()
            .find(|x| x.text == "web の #5 が失敗しました")
            .expect("書いた発言");
        assert_eq!(post.role, ChatRole::Assistant);
        assert_eq!(
            post.topic.as_ref().and_then(|t| t.project.as_deref()),
            Some("web")
        );
        // 道具の名前の行は出さない（発言として出す）・前の対象の材料にもしない
        assert!(!m.iter().any(|x| x.text == "mcp__ccc2__thread_post"));
        assert_eq!(
            s.topics_before("main", m.last().unwrap(), 5).unwrap().len(),
            0
        );
    }

    #[test]
    fn keepalive_inputs_and_their_replies_are_hidden_across_ingests() {
        let reply = |uuid: &str, parent: &str, text: &str| {
            line(serde_json::json!({
                "type": "assistant", "uuid": uuid, "parentUuid": parent, "sessionId": "s1",
                "timestamp": "2026-11-09T01:14:31Z",
                "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}
            }))
        };
        let p = |parent: &str| serde_json::json!({"parentUuid": parent});
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s1.jsonl");
        let mut f = std::fs::File::create(&path).unwrap();
        let first = [
            user("u1", serde_json::json!("調べて"), serde_json::json!({})),
            reply("a1", "u1", "調べました"),
            user("k1", serde_json::json!(KEEPALIVE_PROMPT), p("a1")),
        ]
        .concat();
        f.write_all(first.as_bytes()).unwrap();
        f.flush().unwrap();
        let s = ChatStore::open_in_memory().unwrap();
        s.watch(path.to_str().unwrap(), "main", None).unwrap();
        assert_eq!(s.ingest_all().unwrap(), 2);
        // 返事は後の取り込みで届く（補足の行をはさむ）
        let second = [
            user(
                "m1",
                serde_json::json!("補足"),
                serde_json::json!({"isMeta": true, "parentUuid": "k1"}),
            ),
            reply("k2", "m1", "ok"),
            user(
                "u2",
                serde_json::json!("[ccc] Task Board からの知らせ"),
                p("k2"),
            ),
            reply("a2", "u2", "ok"),
        ]
        .concat();
        f.write_all(second.as_bytes()).unwrap();
        f.flush().unwrap();
        s.ingest_all().unwrap();
        let m = s.messages("main", 100).unwrap();
        let got: Vec<(ChatRole, &str)> = m.iter().map(|x| (x.role, x.text.as_str())).collect();
        assert_eq!(
            got,
            vec![
                // 試験の行の時刻は入力が先・返事が後（時刻の順に並ぶ）
                (ChatRole::Human, "調べて"),
                (ChatRole::Ccc, "[ccc] Task Board からの知らせ"),
                (ChatRole::Assistant, "調べました"),
                // 本物の入力の後の返事は、同じ「ok」でも出す
                (ChatRole::Assistant, "ok"),
            ]
        );
    }

    #[test]
    fn times() {
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_time("2026-11-09T01:14:29.5Z"),
            Some(1_794_186_869_500)
        );
        assert_eq!(parse_time("x"), None);
    }

    #[test]
    fn only_conversation_text_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s1.jsonl");
        let mut f = std::fs::File::create(&path).unwrap();
        let body = [
            user(
                "u1",
                serde_json::json!("ログインを直して"),
                serde_json::json!({}),
            ),
            user(
                "u2",
                serde_json::json!("[ccc] Main session からの指示: 急いで"),
                serde_json::json!({}),
            ),
            assistant(
                "a1",
                serde_json::json!([
                    {"type": "thinking", "thinking": "考え中"},
                    {"type": "text", "text": "調べます"},
                    {"type": "tool_use", "name": "Bash", "input": {"command": "cat .env"}}
                ]),
            ),
            // 道具の結果・内部向けの行・サブエージェント・知らない種類・壊れた行は取り込まない
            user(
                "u3",
                serde_json::json!([{"type": "tool_result", "content": "SECRET=1"}]),
                serde_json::json!({}),
            ),
            user(
                "u4",
                serde_json::json!("内部"),
                serde_json::json!({"isMeta": true}),
            ),
            user(
                "u5",
                serde_json::json!("<command-name>/clear</command-name>"),
                serde_json::json!({}),
            ),
            user(
                "u6",
                serde_json::json!("サブ"),
                serde_json::json!({"isSidechain": true}),
            ),
            line(serde_json::json!({"type": "summary", "summary": "x"})),
            "{broken\n".to_string(),
        ]
        .concat();
        f.write_all(body.as_bytes()).unwrap();
        // 書きかけの行は次に回す
        f.write_all(br#"{"type":"assistant","uuid":"a2""#).unwrap();
        f.flush().unwrap();

        let s = ChatStore::open_in_memory().unwrap();
        s.watch(path.to_str().unwrap(), "epic-3", Some(3)).unwrap();
        assert_eq!(s.ingest_all().unwrap(), 4);
        let m = s.messages("epic-3", 100).unwrap();
        let got: Vec<(ChatRole, &str)> = m.iter().map(|x| (x.role, x.text.as_str())).collect();
        assert_eq!(
            got,
            vec![
                (ChatRole::Human, "ログインを直して"),
                (ChatRole::Ccc, "[ccc] Main session からの指示: 急いで"),
                (ChatRole::Assistant, "調べます"),
                (ChatRole::Tool, "Bash"),
            ]
        );
        assert_eq!(m[0].epic_id, Some(3));
        assert_eq!(m[0].created_at, 1_794_186_869_500);
        let all = format!("{m:?}");
        assert!(!all.contains("SECRET") && !all.contains(".env") && !all.contains("考え中"));
        // 2 回目は増えた分だけ。書きかけだった行が書き終わると取り込む
        assert_eq!(s.ingest_all().unwrap(), 0);
        f.write_all(
            ",\"timestamp\":\"2026-11-09T01:15:00Z\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"直しました\"}]}}\n"
                .as_bytes(),
        )
        .unwrap();
        f.flush().unwrap();
        assert_eq!(s.ingest_all().unwrap(), 1);
        assert_eq!(
            s.messages("epic-3", 100).unwrap().last().unwrap().text,
            "直しました"
        );
        // 同じ行が別の記録（--resume）に写されても重ならない
        let copy = dir.path().join("s2.jsonl");
        std::fs::write(&copy, &body).unwrap();
        s.watch(copy.to_str().unwrap(), "epic-3", Some(3)).unwrap();
        assert_eq!(s.ingest_all().unwrap(), 0);
        // 新しい方から件数を絞れる
        let last2 = s.messages("epic-3", 2).unwrap();
        assert_eq!(last2.len(), 2);
        assert_eq!(last2[1].text, "直しました");
        assert!(s.last_id("epic-3").unwrap() > 0);
        assert_eq!(s.last_id("main").unwrap(), 0);
    }
    /// 長い [ccc] の知らせは claude の入力欄に貼り付けとして入り、記録では `<pasted_content>` に包まれる
    /// （2026-11-19 の Main session の記録の実際の形）。包みを外して ccc2 からの知らせとして取り込む
    #[test]
    fn pasted_ccc_notices_are_from_ccc() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s1.jsonl");
        let long = "\n\n<pasted_content id=\"4fac\">\n[ccc] Task Board からの知らせ（1 件）\n- ccc の Epic #86「色の「ソフト」テーマを足す」から人間へのレビュー依頼: レビュー #10（Task #86.1）: 候補 3 つです。 ファイル /a/soft-candidates.md を見てください → 人間に伝えてください\n</pasted_content id=\"4fac\">\n";
        let human_paste = "\n\n<pasted_content id=\"4fac\">\n別件で、以前の知らせが\n```\n[ccc] Task Board からの知らせ（1 件）\n```\nこれはなんですかね？\n</pasted_content id=\"4fac\">\n";
        let mixed = "これを見て\n<pasted_content id=\"9a\">\n[ccc] Epic #1 が完了しました\n</pasted_content id=\"9a\">";
        let human = serde_json::json!({"origin": {"kind": "human"}, "promptSource": "typed"});
        let body = [
            user("u1", serde_json::json!(long), human.clone()),
            user("u2", serde_json::json!("[ccc] Epic #46 が完了しました"), human.clone()),
            user("u3", serde_json::json!(human_paste), human.clone()),
            user("u4", serde_json::json!(mixed), human.clone()),
            user(
                "u5",
                serde_json::json!([{"type": "text", "text": "<pasted_content id=\"1\">\n[ccc] 短い知らせ\n</pasted_content id=\"1\">"}]),
                human,
            ),
        ]
        .concat();
        std::fs::write(&path, body).unwrap();
        let s = ChatStore::open_in_memory().unwrap();
        s.watch(path.to_str().unwrap(), "main", None).unwrap();
        assert_eq!(s.ingest_all().unwrap(), 5);
        let m = s.messages("main", 100).unwrap();
        let roles: Vec<ChatRole> = m.iter().map(|x| x.role).collect();
        assert_eq!(
            roles,
            vec![
                ChatRole::Ccc,
                ChatRole::Ccc,
                ChatRole::Human,
                ChatRole::Human,
                ChatRole::Ccc
            ]
        );
        assert!(
            m[0].text
                .starts_with("[ccc] Task Board からの知らせ（1 件）\n- ccc の Epic #86")
        );
        assert!(m[0].text.ends_with("人間に伝えてください"));
        assert_eq!(m[4].text, "[ccc] 短い知らせ");
        // 人間の貼り付けは包みごとそのまま
        assert_eq!(m[2].text, human_paste.trim());

        // 包みを見分けていなかった頃に人間の発言として取り込んだ行も、読み出すときに ccc2 からにする
        s.conn
            .execute(
                "INSERT INTO chat_messages (agent, uuid, role, text, created_at) VALUES ('main', 'old', 'human', ?1, 9999999999999)",
                params![long.trim()],
            )
            .unwrap();
        let last = s.messages("main", 100).unwrap().pop().unwrap();
        assert_eq!(last.role, ChatRole::Ccc);
        assert!(last.text.starts_with("[ccc] Task Board からの知らせ"));
    }

    #[test]
    fn unwrap_pasted_only_whole_single_blocks() {
        assert_eq!(
            unwrap_pasted("<pasted_content id=\"a\">\nx\n</pasted_content id=\"a\">"),
            Some("x")
        );
        // 閉じの印が開きと合わない・前後に文がある・2 つある・閉じていない
        assert_eq!(
            unwrap_pasted("<pasted_content id=\"a\">\nx\n</pasted_content id=\"b\">"),
            None
        );
        assert_eq!(
            unwrap_pasted("前\n<pasted_content id=\"a\">x</pasted_content id=\"a\">"),
            None
        );
        assert_eq!(
            unwrap_pasted("<pasted_content id=\"a\">x</pasted_content id=\"a\">後"),
            None
        );
        assert_eq!(
            unwrap_pasted(
                "<pasted_content id=\"a\">x</pasted_content id=\"a\">\n<pasted_content id=\"a\">y</pasted_content id=\"a\">"
            ),
            None
        );
        assert_eq!(unwrap_pasted("<pasted_content id=\"a\">x"), None);
        assert_eq!(unwrap_pasted("[ccc] x"), None);
    }

    /// 会話欄では、人間の入力から貼り付けの印だけを外す（中身・順序はそのまま。崩れた形は残す）
    #[test]
    fn strip_pasted_tags_removes_only_well_formed_tags() {
        // 全体が 1 つの貼り付け（改行・コードブロックも中身のまま）
        let whole = "\n\n<pasted_content id=\"4fac\">\n別件で\n```\n[ccc] Task Board からの知らせ（1 件）\n```\nこれは？\n</pasted_content id=\"4fac\">\n";
        assert_eq!(
            strip_pasted_tags(whole),
            "\n\n\n別件で\n```\n[ccc] Task Board からの知らせ（1 件）\n```\nこれは？\n\n"
        );
        // 打った文と貼り付けが混ざる・貼り付けが 2 つ
        let mixed = "これを見て\n<pasted_content id=\"a\">\nA の中身\n</pasted_content id=\"a\">\nと\n<pasted_content id=\"b\">\nB の中身\n</pasted_content id=\"b\">\nどう？";
        assert_eq!(
            strip_pasted_tags(mixed),
            "これを見て\n\nA の中身\n\nと\n\nB の中身\n\nどう？"
        );
        // 文の途中に印があっても、貼り付けた部分は別の行から始まる
        assert_eq!(
            strip_pasted_tags("前<pasted_content id=\"a\">x</pasted_content id=\"a\">後"),
            "前\nx\n後"
        );
        assert_eq!(strip_pasted_tags("<pasted_content>x</pasted_content>"), "x");
        // 崩れた形はそのまま: 閉じが無い・id が違う・名前の続く別の印・印の中の改行
        for t in [
            "<pasted_content id=\"a\">x",
            "<pasted_content id=\"a\">x</pasted_content id=\"b\">",
            "<pasted_contents id=\"a\">x</pasted_contents id=\"a\">",
            "<pasted_content id=\"a\nx</pasted_content id=\"a\n",
            "印の無い文",
        ] {
            assert!(
                matches!(strip_pasted_tags(t), std::borrow::Cow::Borrowed(s) if s == t),
                "{t}"
            );
        }
        // 崩れたもの（閉じの無いもの・入れ子の外側）は残し、その中や後ろの正しいものだけ外す
        assert_eq!(
            strip_pasted_tags(
                "<pasted_content id=\"a\"><pasted_content id=\"b\">x</pasted_content id=\"b\"></pasted_content id=\"a\">"
            ),
            "<pasted_content id=\"a\">\nx\n</pasted_content id=\"a\">"
        );
        assert_eq!(
            strip_pasted_tags(
                "<pasted_content id=\"a\">x\n<pasted_content id=\"b\">\ny\n</pasted_content id=\"b\">"
            ),
            "<pasted_content id=\"a\">x\n\ny\n"
        );
    }

    /// claude が user の発言として差し込む知らせは、行の印で「システム」として取り込む
    #[test]
    fn injected_notices_are_system_by_their_marks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s1.jsonl");
        let summary = "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation.\n\n<system-reminder>\n<tools-used-before-summary>Bash</tools-used-before-summary>\n</system-reminder>\n\nSummary:\n1. 依頼";
        let notice = "<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n</task-notification>";
        let body = [
            user(
                "u1",
                serde_json::json!(summary),
                serde_json::json!({"isCompactSummary": true, "isVisibleInTranscriptOnly": true}),
            ),
            user(
                "u2",
                serde_json::json!(notice),
                serde_json::json!({"origin": {"kind": "task-notification", "producer": "session-task"}}),
            ),
            // 人間の文に混ざった補足は、人間の発言のまま取り込む（画面で分ける）
            user(
                "u3",
                serde_json::json!("<system-reminder>\n補足\n</system-reminder>\n直して"),
                serde_json::json!({"origin": {"kind": "human"}}),
            ),
            // 印の無い補足だけの行（isMeta）は今までどおり取り込まない
            user(
                "u4",
                serde_json::json!("<system-reminder>\nx\n</system-reminder>"),
                serde_json::json!({"isMeta": true}),
            ),
        ]
        .concat();
        std::fs::write(&path, body).unwrap();
        let s = ChatStore::open_in_memory().unwrap();
        s.watch(path.to_str().unwrap(), "main", None).unwrap();
        assert_eq!(s.ingest_all().unwrap(), 3);
        let m = s.messages("main", 100).unwrap();
        let got: Vec<(ChatRole, &str)> = m.iter().map(|x| (x.role, x.text.as_str())).collect();
        assert_eq!(
            got,
            vec![
                (ChatRole::System(SystemKind::Summary), summary),
                (ChatRole::System(SystemKind::TaskNotice), notice),
                (
                    ChatRole::Human,
                    "<system-reminder>\n補足\n</system-reminder>\n直して"
                ),
            ]
        );
    }

    /// 印を残していなかった頃に人間の発言として取り込んだ知らせは、読み出すときに先頭の文で見分ける
    #[test]
    fn notices_stored_as_human_are_read_as_system() {
        let s = ChatStore::open_in_memory().unwrap();
        let put = |uuid: &str, text: &str| {
            s.conn
                .execute(
                    "INSERT INTO chat_messages (agent, uuid, role, text, created_at) VALUES ('main', ?1, 'human', ?2, 1)",
                    params![uuid, text],
                )
                .unwrap();
        };
        put(
            "a",
            "This session is being continued from a previous conversation that ran out of context.\n\nSummary: x",
        );
        put(
            "b",
            "<task-notification>\n<task-id>b1</task-id>\n</task-notification>",
        );
        // 人間がタグに触れただけの発言は人間のまま
        put("c", "<task-notification> が「あなた」に出ます");
        put(
            "d",
            "\"This session is being continued from a previous conversation\" は何？",
        );
        let roles: Vec<ChatRole> = s
            .messages("main", 10)
            .unwrap()
            .iter()
            .map(|m| m.role)
            .collect();
        assert_eq!(
            roles,
            vec![
                ChatRole::System(SystemKind::Summary),
                ChatRole::System(SystemKind::TaskNotice),
                ChatRole::Human,
                ChatRole::Human,
            ]
        );
    }

    #[test]
    fn reminders_are_split_from_the_text() {
        use Part::{System, Text};
        const R: SystemKind = SystemKind::Reminder;
        // 混ざった部分だけを分ける（前・後ろ・間）
        assert_eq!(
            split_reminders(
                "<system-reminder>\nA\n</system-reminder>\n直して\n\n<system-reminder>\nB\n</system-reminder>"
            ),
            vec![
                System(R, "<system-reminder>\nA\n</system-reminder>"),
                Text("直して"),
                System(R, "<system-reminder>\nB\n</system-reminder>"),
            ]
        );
        assert_eq!(
            split_reminders("前\n  <system-reminder>x</system-reminder>  \n後"),
            vec![
                Text("前"),
                System(R, "<system-reminder>x</system-reminder>"),
                Text("後")
            ]
        );
        // 補足だけ
        assert_eq!(
            split_reminders("<system-reminder>\nA\n</system-reminder>"),
            vec![System(R, "<system-reminder>\nA\n</system-reminder>")]
        );
        // 文の中でタグに触れただけ・閉じていない・閉じタグの後ろに文が続くものは分けない
        for t in [
            "`<system-reminder>…</system-reminder>` を折りたたむ",
            "これは何？\n<system-reminder>",
            "<system-reminder>a</system-reminder> の意味は？",
            "ふつうの文",
        ] {
            assert_eq!(split_reminders(t), vec![Text(t)], "{t}");
        }
        assert_eq!(split_reminders("  "), vec![]);
        assert_eq!(
            without_reminders("<system-reminder>\nA\n</system-reminder>\n直して"),
            "直して"
        );
    }

    /// 作業中に送られた入力（本物の記録の形を写した断片。testdata/mid_turn_input.jsonl）。
    /// 人間の入力は queued_command の attachment の行から、送った時刻の位置に 1 回だけ出る。
    #[test]
    fn input_sent_while_working_is_kept_once_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s1.jsonl");
        let body = include_str!("testdata/mid_turn_input.jsonl");
        std::fs::write(&path, body).unwrap();
        let s = ChatStore::open_in_memory().unwrap();
        s.watch(path.to_str().unwrap(), "main", None).unwrap();
        s.ingest_all().unwrap();
        let m = s.messages("main", 100).unwrap();
        let got: Vec<(ChatRole, &str)> = m.iter().map(|x| (x.role, x.text.as_str())).collect();
        assert_eq!(
            got,
            vec![
                (ChatRole::Human, "Epic の一覧を見せて"),
                (ChatRole::Tool, "mcp__ccc2__memory_forget"),
                (ChatRole::Tool, "mcp__ccc2__memory_add"),
                // 道具を使っている途中に送った発言が、送った位置に人間の発言として出る
                (ChatRole::Human, "いま、#46 の実行中に GUI を閉じました"),
                // 作業中に届いた裏の作業の知らせは、人間の発言ではなくシステムとして出る
                (
                    ChatRole::System(SystemKind::TaskNotice),
                    "<task-notification>\n<task-id>b-0001</task-id>\n<status>completed</status>\n</task-notification>"
                ),
                (
                    ChatRole::Assistant,
                    "閉じても動いているのは想定どおりです。"
                ),
                // ccc2 が作業中に送った知らせは ccc2 の発言
                (ChatRole::Ccc, "[ccc] Epic #46 が完了しました"),
                // 画像の付いた入力は文の部分だけ
                (ChatRole::Human, "この画像も見て"),
            ]
        );
        // 送った時刻（attachment の時刻）に置く
        assert_eq!(
            m[3].created_at,
            parse_time("2026-11-13T00:57:33.216Z").unwrap()
        );
        // 同じ発言は 2 回出ない（道具の結果に写された文・API への送信の写し・キューの操作の行は取り込まない）
        let all = format!("{m:?}");
        assert_eq!(all.matches("GUI を閉じました").count(), 1);
        // バックグラウンドの知らせは人間の発言にしない。サブエージェントの報告・サブエージェントの会話は取り込まない
        assert!(
            m.iter()
                .filter(|x| x.text.contains("task-notification"))
                .all(|x| x.role == ChatRole::System(SystemKind::TaskNotice))
        );
        assert!(!all.contains("Subagent") && !all.contains("内部"));
        // 同じ記録を別のファイル（--resume）で読み直しても増えない
        let copy = dir.path().join("s2.jsonl");
        std::fs::write(&copy, body).unwrap();
        s.watch(copy.to_str().unwrap(), "main", None).unwrap();
        assert_eq!(s.ingest_all().unwrap(), 0);
    }
}
