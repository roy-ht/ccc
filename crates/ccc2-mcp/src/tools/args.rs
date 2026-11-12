//! 道具の引数を読む。

use ccc2_board::{ArtifactKind, Board, Epic, Handoff, NewArtifact, Priority};
use serde_json::Value;

/// 文字列のリスト。空白を除き、空のものと文字列でないものは捨てる。無ければ空。
pub(super) fn arg_str_list(args: &Value, k: &str) -> Vec<String> {
    args[k]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 整数のリスト。整数でないものは捨てる。無ければ空。
pub(super) fn arg_i64_list(args: &Value, k: &str) -> Vec<i64> {
    args[k]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default()
}

/// 完了条件のリスト（1 つ以上）。
pub(crate) fn arg_criteria(args: &Value) -> Result<Vec<String>, String> {
    let list = arg_str_list(args, "criteria");
    if list.is_empty() {
        return Err("criteria（完了条件）を 1 つ以上書いてください".into());
    }
    Ok(list)
}

pub(super) fn arg_priority(args: &Value) -> Result<Option<Priority>, String> {
    match args["priority"].as_str().filter(|s| !s.is_empty()) {
        Some(p) => Priority::parse(p)
            .map(Some)
            .ok_or_else(|| format!("priority は high / normal / low のどれかです: {p}")),
        None => Ok(None),
    }
}

/// 再開の情報。指定しない欄は `base` のまま。
pub(super) fn arg_handoff(v: &Value, base: &Handoff) -> Handoff {
    let f = |k: &str, old: &str| v[k].as_str().map(str::to_string).unwrap_or(old.to_string());
    Handoff {
        done: f("done", &base.done),
        next: f("next", &base.next),
        notes: f("notes", &base.notes),
        open: f("open", &base.open),
    }
}

pub(super) fn arg_artifact(epic_id: i64, v: &Value, author: &str) -> Result<NewArtifact, String> {
    let kind = arg_str(v, "kind")?;
    let task_seq = match opt_str(v, "task") {
        Some(t) => Some(task_seq(epic_id, t)?),
        None => v["task"].as_i64(),
    };
    Ok(NewArtifact {
        epic_id,
        task_seq,
        kind: ArtifactKind::parse(kind).ok_or_else(|| format!("kind が読めません: {kind}"))?,
        location: arg_str(v, "location")?.trim().to_string(),
        note: v["note"].as_str().unwrap_or("").to_string(),
        created_by: author.into(),
    })
}

/// レビューしてほしいファイル。相対パスは作業ディレクトリから。
/// `must_exist` なら無いファイルは受け付けない（Diff では消したファイルも入れられるが、作業ディレクトリの中に限る）。
pub(super) fn review_files(
    epic: &Epic,
    v: &Value,
    must_exist: bool,
) -> Result<Vec<String>, String> {
    let base = std::path::Path::new(epic.effective_dir());
    let mut out = vec![];
    for f in v.as_array().into_iter().flatten().filter_map(Value::as_str) {
        let f = f.trim();
        if f.is_empty() {
            continue;
        }
        let p = base.join(f);
        if must_exist && !p.exists() {
            return Err(format!("ファイルがありません: {}", p.display()));
        }
        if !must_exist
            && (!p.starts_with(base)
                || p.components().any(|c| c == std::path::Component::ParentDir))
        {
            return Err(format!(
                "Diff のファイルは作業ディレクトリの中にしてください: {}",
                p.display()
            ));
        }
        out.push(p.to_string_lossy().into_owned());
    }
    if out.is_empty() {
        return Err("files に見てほしいファイルを 1 つ以上書いてください".into());
    }
    Ok(out)
}

/// review_resolve の line_comments。
pub(super) fn line_comments(v: &Value) -> Result<Vec<ccc2_board::LineComment>, String> {
    if v.is_null() {
        return Ok(vec![]);
    }
    serde_json::from_value(v.clone()).map_err(|e| {
        format!("line_comments の形が違います（file・line・text と、任意の old）: {e}")
    })
}

/// 「3」「11.3」「#11.3」を、この Epic の Task の番号にする。
pub(super) fn task_seq(epic_id: i64, s: &str) -> Result<i64, String> {
    let s = s.trim().trim_start_matches('#');
    if let Ok(n) = s.parse::<i64>() {
        return Ok(n);
    }
    match Board::parse_task_ref(s) {
        Some((e, n)) if e == epic_id => Ok(n),
        Some((e, _)) => Err(format!("#{e}.x は Epic #{epic_id} の Task ではありません")),
        None => Err(format!("Task の番号が読めません: {s}")),
    }
}

/// 空白を除いた文字列の引数。無い・空なら None。
pub(crate) fn opt_str<'a>(args: &'a Value, k: &str) -> Option<&'a str> {
    args[k].as_str().map(str::trim).filter(|s| !s.is_empty())
}

pub(crate) fn arg_i64(args: &Value, k: &str) -> Result<i64, String> {
    args[k].as_i64().ok_or_else(|| format!("{k} が必要です"))
}

pub(crate) fn arg_str<'a>(args: &'a Value, k: &str) -> Result<&'a str, String> {
    args[k]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("{k} が必要です"))
}
