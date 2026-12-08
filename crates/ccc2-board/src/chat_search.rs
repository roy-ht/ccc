//! Main session の会話の記録（chat.db）を探す（docs/ccc2-chat-search.md）。
//!
//! - 読むだけ: 読み取り専用で開き（`query_only` も付ける）、作り（表・索引）を足さない・変えない
//! - 探すのは Main session の会話（`agent = 'main'`）だけ
//! - 全文索引（FTS）は使わない。語ごとに `LIKE` で前絞りし、取り出した本文（補足を外した文）で確かめ直す。
//!   日本語の部分一致も 1〜2 文字の語もそのまま当たる（trigram の FTS は 3 文字未満を探せないため）。
//!   Main の会話は数千〜数万件・数 MB なので、索引なしで足りる（docs の測った値）
//! - Project の札は、会話欄と同じ決め方（topic.rs の `message_topics`）で、会話の最初から計算する

use crate::chat::{ChatMessage, ChatRole, KEEPALIVE_PROMPT, SystemKind, row_message};
use crate::topic::{ReplyTopic, message_topics};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params_from_iter};
use std::collections::HashMap;
use std::path::Path;

/// 探す会話の持ち主（Main session）。
const MAIN_AGENT: &str = "main";
/// 1 件の抜粋の長さ（文字）。当たった箇所の前と後ろ。
const EXCERPT_BEFORE: usize = 40;
const EXCERPT_AFTER: usize = 100;
/// 前後の会話の 1 件の長さ（文字）。
const CONTEXT_CHARS: usize = 300;
/// 全文の上限（文字）。これより長いものは切って、切ったことを書く。
pub const FULL_TEXT_MAX: usize = 20_000;

/// 話し手。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Speaker {
    /// 人間
    Human,
    /// Main session（claude）の返事
    Main,
    /// ccc2 の知らせ（`[ccc]`）
    Ccc,
    /// claude が差し込んだ知らせ（会話の要約・作業完了の知らせ・補足）
    System,
    /// 道具を使った記録（名前だけ）
    Tool,
}

impl Speaker {
    pub const DEFAULT: [Speaker; 3] = [Speaker::Human, Speaker::Main, Speaker::Ccc];

    pub fn of(role: ChatRole) -> Speaker {
        match role {
            ChatRole::Human => Speaker::Human,
            ChatRole::Assistant => Speaker::Main,
            ChatRole::Ccc => Speaker::Ccc,
            ChatRole::System(_) => Speaker::System,
            ChatRole::Tool => Speaker::Tool,
        }
    }

    pub fn parse(s: &str) -> Option<Speaker> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "human" | "人間" => Speaker::Human,
            "main" | "assistant" => Speaker::Main,
            "ccc" | "ccc2" | "[ccc]" => Speaker::Ccc,
            "system" | "システム" => Speaker::System,
            "tool" | "道具" => Speaker::Tool,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Speaker::Human => "人間",
            Speaker::Main => "Main",
            Speaker::Ccc => "ccc2",
            Speaker::System => "システム",
            Speaker::Tool => "道具",
        }
    }
}

/// 探す条件。
#[derive(Debug, Clone)]
pub struct SearchQuery {
    /// すべてを含むもの（AND）。大文字・小文字は区別しない（英字）
    pub words: Vec<String>,
    /// この時刻（ミリ秒）以後
    pub since: Option<i64>,
    /// この時刻（ミリ秒）より前
    pub until: Option<i64>,
    /// この Project の札の発言だけ
    pub project: Option<String>,
    pub speakers: Vec<Speaker>,
    pub limit: usize,
    /// 前の結果の続き（前の結果の最後の id）
    pub cursor: Option<i64>,
    /// 古い順（既定は新しい順）
    pub oldest_first: bool,
}

impl Default for SearchQuery {
    fn default() -> Self {
        SearchQuery {
            words: vec![],
            since: None,
            until: None,
            project: None,
            speakers: Speaker::DEFAULT.to_vec(),
            limit: 10,
            cursor: None,
            oldest_first: false,
        }
    }
}

/// 当たった 1 件。
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub id: i64,
    pub created_at: i64,
    pub speaker: Speaker,
    pub topic: Option<ReplyTopic>,
    /// 当たった箇所の前後（改行は空白にする）
    pub excerpt: String,
}

/// 会話の 1 件（全文か、前後の会話として短くしたもの）。
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    pub id: i64,
    pub created_at: i64,
    pub speaker: Speaker,
    /// 細かい種類（システムの知らせの種類）
    pub system: Option<SystemKind>,
    pub topic: Option<ReplyTopic>,
    pub text: String,
    /// 長くて切ったか
    pub cut: bool,
}

/// 1 件の発言とその前後。
#[derive(Debug, Clone, PartialEq)]
pub struct Thread {
    pub before: Vec<Said>,
    pub target: Said,
    pub after: Vec<Said>,
}

/// chat.db を読むだけの窓口。
pub struct ChatReader {
    conn: Connection,
}

impl ChatReader {
    /// 読み取り専用で開く。ファイルが無ければ None（作らない）。
    pub fn open(path: &Path) -> crate::Result<Option<ChatReader>> {
        if !path.is_file() {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_URI,
        )?;
        conn.busy_timeout(crate::db::BUSY_TIMEOUT)?;
        conn.pragma_update(None, "query_only", true)?;
        Ok(Some(ChatReader { conn }))
    }

    /// 会話の最初からの、発言ごとの札（会話欄と同じ決め方）。
    /// 札の計算に要るのは入力の本文だけなので、返事の本文は読まない。
    fn topics(
        &self,
        epic_project: &dyn Fn(i64) -> Option<String>,
    ) -> crate::Result<HashMap<i64, ReplyTopic>> {
        let msgs: Vec<ChatMessage> = crate::db::query_list(
            &self.conn,
            "SELECT id, agent, epic_id, role,
                    CASE WHEN role = 'human' OR role = 'ccc' THEN text ELSE '' END,
                    created_at, topic
             FROM chat_messages WHERE agent = ?1 ORDER BY created_at, id",
            [MAIN_AGENT],
            row_message,
        )?;
        Ok(message_topics(&msgs, None, epic_project))
    }

    /// 探す。結果と、続きがあればその cursor（最後の 1 件の id）を返す。
    pub fn search(
        &self,
        q: &SearchQuery,
        epic_project: &dyn Fn(i64) -> Option<String>,
    ) -> crate::Result<(Vec<Hit>, Option<i64>)> {
        let topics = self.topics(epic_project)?;
        let words: Vec<Vec<char>> = q
            .words
            .iter()
            .map(|w| lower_chars(w))
            .filter(|w| !w.is_empty())
            .collect();
        let mut sql = String::from(
            "SELECT id, agent, epic_id, role, text, created_at, topic FROM chat_messages WHERE agent = ?",
        );
        let mut args: Vec<rusqlite::types::Value> = vec![MAIN_AGENT.to_string().into()];
        if let Some(s) = q.since {
            sql.push_str(" AND created_at >= ?");
            args.push(s.into());
        }
        if let Some(u) = q.until {
            sql.push_str(" AND created_at < ?");
            args.push(u.into());
        }
        for w in &q.words {
            if w.trim().is_empty() {
                continue;
            }
            sql.push_str(" AND text LIKE ? ESCAPE '\\'");
            args.push(format!("%{}%", like_escape(w.trim())).into());
        }
        let (cmp, order) = if q.oldest_first {
            (">", "ASC")
        } else {
            ("<", "DESC")
        };
        if let Some(c) = q.cursor {
            let at: Option<i64> = self
                .conn
                .query_row(
                    "SELECT created_at FROM chat_messages WHERE id = ?1 AND agent = ?2",
                    rusqlite::params![c, MAIN_AGENT],
                    |r| r.get(0),
                )
                .optional()?;
            let at = at.ok_or_else(|| {
                crate::Error::Invalid(format!("cursor {c} は Main session の会話にありません"))
            })?;
            sql.push_str(&format!(
                " AND (created_at {cmp} ? OR (created_at = ? AND id {cmp} ?))"
            ));
            args.extend([at.into(), at.into(), c.into()]);
        }
        sql.push_str(&format!(" ORDER BY created_at {order}, id {order}"));
        let mut st = self.conn.prepare(&sql)?;
        let mut rows = st.query(params_from_iter(args))?;
        let mut hits = vec![];
        let limit = q.limit.max(1);
        while let Some(r) = rows.next()? {
            let m = row_message(r)?;
            let speaker = Speaker::of(m.role);
            if !q.speakers.contains(&speaker) || is_empty_notice(&m) {
                continue;
            }
            let topic = topics.get(&m.id).cloned();
            if let Some(p) = &q.project
                && topic.as_ref().and_then(|t| t.project.as_deref()) != Some(p.as_str())
            {
                continue;
            }
            let text: Vec<char> = clean_text(&m).chars().collect();
            let lower: Vec<char> = text.iter().map(|c| lower_char(*c)).collect();
            let mut first: Option<(usize, usize)> = None;
            let mut all = true;
            for w in &words {
                match find_chars(&lower, w) {
                    Some(at) => {
                        if first.is_none_or(|(f, _)| at < f) {
                            first = Some((at, w.len()));
                        }
                    }
                    None => {
                        all = false;
                        break;
                    }
                }
            }
            if !all {
                continue;
            }
            if hits.len() == limit {
                let last = hits.last().map(|h: &Hit| h.id);
                return Ok((hits, last));
            }
            hits.push(Hit {
                id: m.id,
                created_at: m.created_at,
                speaker,
                topic,
                excerpt: excerpt(&text, first),
            });
        }
        Ok((hits, None))
    }

    /// `id` の発言の全文と、前後の会話（`speakers` の話し手だけ、前と後ろにそれぞれ `n` 件まで）。
    /// Main session の会話に無い id なら None。
    pub fn read(
        &self,
        id: i64,
        n: usize,
        speakers: &[Speaker],
        epic_project: &dyn Fn(i64) -> Option<String>,
    ) -> crate::Result<Option<Thread>> {
        let target: Option<ChatMessage> = self
            .conn
            .query_row(
                "SELECT id, agent, epic_id, role, text, created_at, topic FROM chat_messages
                 WHERE id = ?1 AND agent = ?2",
                rusqlite::params![id, MAIN_AGENT],
                row_message,
            )
            .optional()?;
        let Some(target) = target else {
            return Ok(None);
        };
        let topics = self.topics(epic_project)?;
        let said = |m: &ChatMessage, max: usize| {
            let text = clean_text(m);
            let cut = text.chars().count() > max;
            let text = if cut {
                text.chars().take(max).collect()
            } else {
                text
            };
            Said {
                id: m.id,
                created_at: m.created_at,
                speaker: Speaker::of(m.role),
                system: match m.role {
                    ChatRole::System(k) => Some(k),
                    _ => None,
                },
                topic: topics.get(&m.id).cloned(),
                text,
                cut,
            }
        };
        let side = |older: bool| -> crate::Result<Vec<Said>> {
            let (cmp, order) = if older { ("<", "DESC") } else { (">", "ASC") };
            let sql = format!(
                "SELECT id, agent, epic_id, role, text, created_at, topic FROM chat_messages
                 WHERE agent = ?1 AND (created_at {cmp} ?2 OR (created_at = ?2 AND id {cmp} ?3))
                 ORDER BY created_at {order}, id {order}"
            );
            let mut st = self.conn.prepare(&sql)?;
            let mut rows = st.query(rusqlite::params![MAIN_AGENT, target.created_at, target.id])?;
            let mut out = vec![];
            while out.len() < n
                && let Some(r) = rows.next()?
            {
                let m = row_message(r)?;
                if speakers.contains(&Speaker::of(m.role)) && !is_empty_notice(&m) {
                    out.push(said(&m, CONTEXT_CHARS));
                }
            }
            if older {
                out.reverse();
            }
            Ok(out)
        };
        let before = side(true)?;
        let after = side(false)?;
        Ok(Some(Thread {
            before,
            target: said(&target, FULL_TEXT_MAX),
            after,
        }))
    }
}

/// 中身の無い知らせ（キャッシュを保つ入力など）。
fn is_empty_notice(m: &ChatMessage) -> bool {
    if m.role != ChatRole::Ccc {
        return false;
    }
    let t = m.text.trim();
    t == KEEPALIVE_PROMPT || t.strip_prefix("[ccc]").is_some_and(|r| r.trim().is_empty())
}

/// 探す・見せる本文: 人間の文に混ざった補足（`<system-reminder>`）と貼り付けの包みと入力の頭の札を外す。
fn clean_text(m: &ChatMessage) -> String {
    match m.role {
        ChatRole::Human | ChatRole::Ccc => {
            let t = crate::chat::without_reminders(&m.text);
            let t = crate::chat::strip_pasted_tags(&t).into_owned();
            crate::topic::strip_tag(t.trim()).trim().to_string()
        }
        _ => m.text.trim().to_string(),
    }
}

fn lower_char(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn lower_chars(s: &str) -> Vec<char> {
    s.trim().chars().map(lower_char).collect()
}

fn find_chars(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == *needle)
}

fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// 当たった箇所（文字の位置と長さ）の前後を抜き出す。語が無ければ頭から。改行・続く空白は 1 つの空白にする。
fn excerpt(text: &[char], at: Option<(usize, usize)>) -> String {
    let (pos, len) = at.unwrap_or((0, 0));
    let start = pos.saturating_sub(EXCERPT_BEFORE);
    let end = (pos + len + EXCERPT_AFTER).min(text.len());
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    let mut space = false;
    for c in &text[start..end] {
        if c.is_whitespace() {
            if !space && !out.is_empty() {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(*c);
            space = false;
        }
    }
    let mut out = out.trim_end().to_string();
    if end < text.len() {
        out.push('…');
    }
    out
}

/// 期間の指定（since / until）を時刻（ミリ秒）にする。
/// - `7d`・`24h`・`2w`・`30分`（今から N 日・時間・週・分前。`直近` を前に付けてもよい）
/// - `2026-12-01`（手元の時刻のその日の 0 時。`end` なら次の日の 0 時 = その日を含む）
/// - `2026-12-01 09:30`・`2026-12-01T09:30:15`（手元の時刻）
/// - `2026-12-01T00:30:00Z`（UTC）
pub fn parse_when(s: &str, now: i64, end: bool) -> Option<i64> {
    let s = s.trim();
    let rel = s.strip_prefix("直近").unwrap_or(s).trim();
    let units: [(&str, i64); 7] = [
        ("d", 86_400_000),
        ("日", 86_400_000),
        ("h", 3_600_000),
        ("時間", 3_600_000),
        ("w", 7 * 86_400_000),
        ("週", 7 * 86_400_000),
        ("分", 60_000),
    ];
    for (u, ms) in units {
        if let Some(n) = rel
            .strip_suffix(u)
            .and_then(|n| n.trim().parse::<i64>().ok())
            && n >= 0
        {
            return Some(now - n * ms);
        }
    }
    if s.ends_with('Z') {
        return crate::chat::parse_time(s);
    }
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i32>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec, date_only) = if b.len() == 10 {
        (0, 0, 0, true)
    } else {
        if !matches!(b[10], b'T' | b' ') || b.len() < 16 || b[13] != b':' {
            return None;
        }
        let sec = if b.len() >= 19 && b[16] == b':' {
            num(17..19)?
        } else if b.len() == 16 {
            0
        } else {
            return None;
        };
        (num(11..13)?, num(14..16)?, sec, false)
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let d = if end && date_only { d + 1 } else { d };
    local_to_ms(y, mo, d, h, mi, sec)
}

/// 手元の時刻の年月日時分秒を時刻（ミリ秒）に（日の繰り上がりは mktime に任せる）。
fn local_to_ms(y: i32, mo: i32, d: i32, h: i32, mi: i32, sec: i32) -> Option<i64> {
    // SAFETY: tm は 0 で埋めた値から作り、mktime はそれを読み書きするだけ
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = y - 1900;
    tm.tm_mon = mo - 1;
    tm.tm_mday = d;
    tm.tm_hour = h;
    tm.tm_min = mi;
    tm.tm_sec = sec;
    tm.tm_isdst = -1;
    // SAFETY: tm は有効な値
    let t = unsafe { libc::mktime(&mut tm) };
    (t != -1).then_some(t as i64 * 1000)
}

/// 時刻（ミリ秒）を手元の時刻の `2026-12-08 21:34` にする。
pub fn format_local(ms: i64) -> String {
    let t = ms.div_euclid(1000) as libc::time_t;
    // SAFETY: tm は 0 で埋めた値。localtime_r は t を読み tm に書くだけ
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    if !ok {
        return ms.to_string();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

#[cfg(test)]
mod tests;
