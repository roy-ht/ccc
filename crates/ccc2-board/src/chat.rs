//! 会話の履歴（specs/ccc2/chat.md 3 章）。
//!
//! claude の会話の記録（transcript の JSONL）から**会話の本文だけ**を少しずつ取り込み、
//! アカウントごとの `chat.db` に残す（claude は古い transcript を消すため）。
//!
//! - 取り込むのは、人間・ccc2 の入力の文章と、claude の返答の文章。道具は名前だけを残し、引数や結果は残さない
//! - サブエージェントの会話（isSidechain）と、claude の内部向けの行（isMeta）は取り込まない
//! - 知らない種類の行は読み飛ばす。書きかけの行（改行で終わっていない）は次に回す
//! - 同じ行（uuid）は 1 回だけ（`--resume` で前の会話が新しい記録に写されても重ならない）
//!
//! Task Board とは別のファイルにする（量が多く、Task Board の版の作り直しで消したくないため）。

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const VERSION: i64 = 1;

const SCHEMA: &str = "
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
}

impl ChatRole {
    fn as_str(self) -> &'static str {
        match self {
            ChatRole::Human => "human",
            ChatRole::Ccc => "ccc",
            ChatRole::Assistant => "assistant",
            ChatRole::Tool => "tool",
        }
    }

    fn parse(s: &str) -> ChatRole {
        match s {
            "ccc" => ChatRole::Ccc,
            "assistant" => ChatRole::Assistant,
            "tool" => ChatRole::Tool,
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
}

impl ChatStore {
    pub fn open(path: &Path) -> crate::Result<ChatStore> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| crate::Error::Invalid(format!("{}: {e}", dir.display())))?;
        }
        crate::set_aside_old(path, VERSION)?;
        crate::retry_locked(|| Self::init(Connection::open(path)?))
    }

    pub fn open_in_memory() -> crate::Result<ChatStore> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> crate::Result<ChatStore> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v < VERSION {
            // 画面とオーケストレーターが同時に開くことがあるので、書き込みの鍵を先に取り、作り直しても失敗しないようにする
            let tx = rusqlite::Transaction::new_unchecked(
                &conn,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "user_version", VERSION)?;
            tx.commit()?;
        }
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
        let files: Vec<(String, String, Option<i64>, i64)> = {
            let mut st = self
                .conn
                .prepare("SELECT path, agent, epic_id, offset FROM chat_files")?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<std::result::Result<_, _>>()?
        };
        let mut n = 0;
        for (path, agent, epic, offset) in files {
            n += self.ingest_file(&path, &agent, epic, offset)?;
        }
        Ok(n)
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
            for e in parse_line(line) {
                n += tx.execute(
                    "INSERT OR IGNORE INTO chat_messages (agent, epic_id, session_id, uuid, role, text, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![agent, epic, e.session_id, e.uuid, e.role.as_str(), e.text, e.created_at],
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
        let mut st = self.conn.prepare(
            "SELECT id, agent, epic_id, role, text, created_at FROM
               (SELECT * FROM chat_messages WHERE agent = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2)
             ORDER BY created_at, id",
        )?;
        let rows = st.query_map(params![agent, limit], |r| {
            Ok(ChatMessage {
                id: r.get(0)?,
                agent: r.get(1)?,
                epic_id: r.get(2)?,
                role: ChatRole::parse(&r.get::<_, String>(3)?),
                text: r.get(4)?,
                created_at: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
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

/// transcript の 1 行から、取り込む本文を取り出す。
fn parse_line(line: &[u8]) -> Vec<Entry> {
    let Ok(v) = serde_json::from_slice::<Value>(line) else {
        return vec![];
    };
    let kind = v["type"].as_str().unwrap_or("");
    if !matches!(kind, "user" | "assistant")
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
    };
    let content = &v["message"]["content"];
    let mut out = vec![];
    if kind == "user" {
        let text = match content {
            Value::String(s) => s.clone(),
            Value::Array(a) => a
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        let text = text.trim();
        if text.is_empty() || is_internal(text) {
            return vec![];
        }
        let role = if text.starts_with("[ccc]") {
            ChatRole::Ccc
        } else {
            ChatRole::Human
        };
        out.push(entry(0, role, text.to_string()));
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
                    out.push(entry(i, ChatRole::Tool, name));
                }
                _ => {}
            }
        }
    }
    out
}

/// claude が会話に差し込む内部向けの文章（スラッシュコマンドの記録など）。
fn is_internal(text: &str) -> bool {
    [
        "<command-name>",
        "<command-message>",
        "<local-command-",
        "<system-reminder>",
        "Caveat: The messages below were generated",
    ]
    .iter()
    .any(|p| text.starts_with(p))
}

/// `2026-11-09T01:14:29.123Z` をミリ秒に。
fn parse_time(s: &str) -> Option<i64> {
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
}
