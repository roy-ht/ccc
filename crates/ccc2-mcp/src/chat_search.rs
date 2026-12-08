//! Main session の過去の会話を探す道具（chat_search。docs/ccc2-chat-search.md）。
//!
//! - 読むのは、このサーバーに渡された Task Board（`--db`）と同じディレクトリの chat.db だけ
//!   （= 自分のアカウントの会話）。道具の引数で場所は変えられない
//! - 読むだけ（ccc2_board::chat_search::ChatReader が読み取り専用で開く）
//! - 返す文字数に上限を設ける（1 件の抜粋・結果の全体・全文）

use crate::tools::tool;
use ccc2_board::Board;
use ccc2_board::chat_search::{
    ChatReader, Hit, Said, SearchQuery, Speaker, format_local, parse_when,
};
use ccc2_board::topic::ReplyTopic;
use serde_json::{Value, json};
use std::path::Path;

const NAME: &str = "chat_search";
/// 1 回に返す件数の既定と上限。
const LIMIT_DEFAULT: usize = 10;
const LIMIT_MAX: usize = 30;
/// 結果の全体の上限（文字）。超える分は続き（cursor）に回す。
pub(crate) const OUTPUT_MAX: usize = 6000;
/// 前後の会話の件数の既定と上限。
const CONTEXT_DEFAULT: usize = 3;
const CONTEXT_MAX: usize = 10;

pub fn list() -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    let int = |d: &str| json!({"type": "integer", "description": d});
    vec![tool(
        NAME,
        "Main session の過去の会話（このアカウントの記録）をキーワードで探す。起動し直す前の話題・人間が言ったこと・決めたことを確かめるときに使う。\
         まず since=7d などの直近で探し、無ければ期間を広げる（since を外す・until で前へ）。\
         結果は新しい順に 1 件ずつ「#id 日時 話し手 [Project] 抜粋」。続きは next の cursor を渡す。\
         id を渡すと、その発言の全文と前後の会話を返す（query は要らない）。",
        json!({
            "query": s("探す語。空白で区切った語をすべて含むもの（AND）。日本語は部分一致（1〜2 文字の語も可。短い語は当たりが多いので語を足す）。空白を含む句は \"...\" で囲む。英字の大文字・小文字は区別しない"),
            "id": int("この id の発言の全文と前後の会話を読む（検索の結果の #id）"),
            "since": s("この時より後: 7d / 24h / 2w（今から）、2026-12-01（その日の 0 時から）、2026-12-01 09:30"),
            "until": s("この時より前: 形は since と同じ（日付だけならその日を含む）"),
            "project": s("この Project の札の発言だけ（会話欄の札と同じ）"),
            "speakers": {"type": "array", "items": {"type": "string", "enum": ["human", "main", "ccc", "system", "tool"]}, "description": "話し手（既定は human・main・ccc。system は会話の要約・作業完了の知らせ、tool は道具の名前だけ）。[ccc] keepalive は含めない"},
            "order": {"type": "string", "enum": ["newest", "oldest"], "description": "並び（既定は newest = 新しい順）"},
            "limit": int("件数（既定 10、最大 30）"),
            "cursor": int("続きを読む（前の結果の next に書かれた値）"),
            "context": int("id を渡したとき、前と後ろにそれぞれ何件出すか（既定 3、最大 10）"),
        }),
        &[],
    )]
}

/// 道具の名前が chat_search なら処理する。対象外なら None。
pub fn call(
    board: &Board,
    chat_db: Option<&Path>,
    name: &str,
    args: &Value,
) -> Option<Result<String, String>> {
    (name == NAME).then(|| run(board, chat_db, args))
}

fn run(board: &Board, chat_db: Option<&Path>, args: &Value) -> Result<String, String> {
    let Some(path) = chat_db else {
        return Err("会話の記録の場所が分かりません（この起動では使えません）".into());
    };
    let reader = ChatReader::open(path).map_err(|e| e.to_string())?;
    let Some(reader) = reader else {
        return Ok("会話の記録（chat.db）はまだありません。".into());
    };
    // 札の計算は知らせごとに Epic の Project を引くので、同じ Epic は 1 回だけ引く
    let cache = std::cell::RefCell::new(std::collections::HashMap::new());
    let epic_project = |n: i64| {
        cache
            .borrow_mut()
            .entry(n)
            .or_insert_with(|| board.epic_project_name(n))
            .clone()
    };
    let speakers = speakers(args)?;
    if let Some(id) = int(args, "id")? {
        let n = int(args, "context")?
            .map(|n| n.clamp(0, CONTEXT_MAX as i64) as usize)
            .unwrap_or(CONTEXT_DEFAULT);
        let th = reader
            .read(id, n, &speakers, &epic_project)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("#{id} は Main session の会話にありません"))?;
        let mut out = String::new();
        for s in &th.before {
            out.push_str(&said_line(s, false));
        }
        out.push_str(&said_line(&th.target, true));
        for s in &th.after {
            out.push_str(&said_line(s, false));
        }
        return Ok(out.trim_end().to_string());
    }
    let words = split_words(args["query"].as_str().unwrap_or(""));
    if words.is_empty() {
        return Err("query（探す語）か id を渡してください".into());
    }
    let now = ccc2_board::now_ms();
    let when = |k: &str, end: bool| -> Result<Option<i64>, String> {
        match args[k].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => parse_when(s, now, end).map(Some).ok_or_else(|| {
                format!("{k} を読めません: {s}（7d・24h・2026-12-01・2026-12-01 09:30 の形）")
            }),
            None => Ok(None),
        }
    };
    let oldest_first = match args["order"].as_str().unwrap_or("newest") {
        "newest" | "" => false,
        "oldest" => true,
        o => return Err(format!("order は newest / oldest のどちらかです: {o}")),
    };
    let q = SearchQuery {
        words,
        since: when("since", false)?,
        until: when("until", true)?,
        project: args["project"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        speakers,
        limit: int(args, "limit")?
            .map(|n| n.clamp(1, LIMIT_MAX as i64) as usize)
            .unwrap_or(LIMIT_DEFAULT),
        cursor: int(args, "cursor")?,
        oldest_first,
    };
    let (hits, mut next) = reader
        .search(&q, &epic_project)
        .map_err(|e| e.to_string())?;
    let mut out = header(&q);
    for (shown, h) in hits.iter().enumerate() {
        let line = hit_line(h);
        if shown > 0 && out.chars().count() + line.chars().count() > OUTPUT_MAX {
            next = Some(hits[shown - 1].id);
            break;
        }
        out.push_str(&line);
    }
    if hits.is_empty() {
        out.push_str(if q.cursor.is_some() {
            "これより先には見つかりませんでした。\n"
        } else {
            "見つかりませんでした（期間を広げる・語を減らす・話し手を足すと見つかるかもしれません）。\n"
        });
    }
    if let Some(c) = next {
        out.push_str(&format!("next: cursor={c}（続きがあります）\n"));
    }
    Ok(out.trim_end().to_string())
}

fn int(args: &Value, k: &str) -> Result<Option<i64>, String> {
    match &args[k] {
        Value::Null => Ok(None),
        Value::Number(n) => n
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("{k} は整数です")),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) => s
            .trim()
            .trim_start_matches('#')
            .parse()
            .map(Some)
            .map_err(|_| format!("{k} は整数です: {s}")),
        _ => Err(format!("{k} は整数です")),
    }
}

fn speakers(args: &Value) -> Result<Vec<Speaker>, String> {
    let Some(a) = args["speakers"].as_array().filter(|a| !a.is_empty()) else {
        return Ok(Speaker::DEFAULT.to_vec());
    };
    a.iter()
        .map(|v| {
            let s = v.as_str().unwrap_or("");
            Speaker::parse(s)
                .ok_or_else(|| format!("speakers は human / main / ccc / system / tool です: {s}"))
        })
        .collect()
}

/// 探す語に分ける（空白で区切る。全角の空白も。"..." の中は 1 つの語）。
fn split_words(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' | '“' | '”' => {
                quoted = !quoted;
                if !quoted && !cur.trim().is_empty() {
                    out.push(cur.trim().to_string());
                    cur.clear();
                }
            }
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn header(q: &SearchQuery) -> String {
    let words: Vec<String> = q.words.iter().map(|w| format!("「{w}」")).collect();
    let mut h = format!("検索 {}", words.join(""));
    if q.since.is_some() || q.until.is_some() {
        h.push_str(&format!(
            " 期間 {}〜{}",
            q.since.map(format_local).unwrap_or_default(),
            q.until.map(format_local).unwrap_or_default()
        ));
    }
    if let Some(p) = &q.project {
        h.push_str(&format!(" Project {p}"));
    }
    h.push_str(if q.oldest_first {
        "（古い順）\n"
    } else {
        "（新しい順）\n"
    });
    h
}

fn topic_label(t: &Option<ReplyTopic>) -> String {
    let Some(t) = t else {
        return String::new();
    };
    let mut parts = vec![];
    if let Some(p) = &t.project {
        parts.push(p.clone());
    }
    if let Some(n) = t.epics.first() {
        parts.push(format!("#{n}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" [{}]", parts.join(" "))
    }
}

fn hit_line(h: &Hit) -> String {
    format!(
        "#{} {} {}{} {}\n",
        h.id,
        format_local(h.created_at),
        h.speaker.label(),
        topic_label(&h.topic),
        h.excerpt
    )
}

fn said_line(s: &Said, target: bool) -> String {
    let speaker = match s.system {
        Some(k) => k.title(),
        None => s.speaker.label(),
    };
    let head = format!(
        "{}#{} {} {}{}",
        if target { "▶ " } else { "" },
        s.id,
        format_local(s.created_at),
        speaker,
        topic_label(&s.topic)
    );
    if target {
        let cut = if s.cut {
            format!(
                "\n（長いので先頭の {} 文字だけ）",
                ccc2_board::chat_search::FULL_TEXT_MAX
            )
        } else {
            String::new()
        };
        format!("{head}\n{}{cut}\n\n", s.text)
    } else {
        let text: String = s.text.split_whitespace().collect::<Vec<_>>().join(" ");
        format!("{head} {}{}\n", text, if s.cut { "…" } else { "" })
    }
}

#[cfg(test)]
mod tests {
    use super::split_words;

    #[test]
    fn words_split_on_spaces_and_quotes() {
        assert_eq!(split_words("請求　画面 ab"), vec!["請求", "画面", "ab"]);
        assert_eq!(
            split_words("\"merge conflict\" 修正"),
            vec!["merge conflict", "修正"]
        );
        assert!(split_words("  ").is_empty());
    }
}
