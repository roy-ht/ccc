//! Main session が Epic Agent に渡す文の「/skill:名前」を、呼んだときだけの skill の読み先の文に置き換える
//! （docs/ccc2-profile-skills-design.md 4.3 の 4。Main は skill の一覧を知らなくてよい）。
//!
//! - 置き換えるのは `epic_create` の goal と `epic_instruct` の text
//! - 索引はアカウントの保存場所から作る（`on-demand` の plugin の skill。出す先に Epic Agent を含むものだけ。レベルは束と同じ決まり）
//! - 見つからない名前は置き換えず、道具の結果に添える

use crate::Peers;
use ccc2_board::Level;
use ccc2_board::files::read_levels;
use ccc2_board::plugins::{Agent, SkillEntry, expand_skill_refs, on_demand_skills};
use serde_json::Value;

/// 置き換える引数（道具の名前 → 引数の名前）。
fn field(tool: &str) -> Option<&'static str> {
    match tool {
        "epic_create" => Some("goal"),
        "epic_instruct" => Some("text"),
        _ => None,
    }
}

/// このアカウントで Epic Agent に出す、呼んだときだけの skill。
fn index(p: &Peers) -> Vec<SkillEntry> {
    // レベルが分からなければ一番低いものとして扱う（上のレベルの plugin を出さない）
    let level = read_levels(&p.root)
        .ok()
        .and_then(|m| m.get(&p.me).copied())
        .unwrap_or(Level::B);
    let account_dir = p
        .root
        .join("accounts")
        .join(crate::plugins::sanitize(&p.me));
    on_demand_skills(&p.root, &account_dir, level)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.to.includes(Agent::Worker))
        .collect()
}

/// 見つからなかった名前の知らせ（無ければ空）。
pub(crate) fn missing_note(missing: &[String], index: &[SkillEntry]) -> String {
    if missing.is_empty() {
        return String::new();
    }
    let names = if index.is_empty() {
        "なし".to_string()
    } else {
        index
            .iter()
            .map(|e| e.qualified())
            .collect::<Vec<_>>()
            .join("・")
    };
    missing
        .iter()
        .map(|m| format!("\nskill {m} は見つかりません（呼んだときだけの skill の一覧: {names}）"))
        .collect()
}

/// `tool` の引数の「/skill:名前」を置き換えたものと、結果に添える文。置き換えるものが無ければ None。
pub(crate) fn expand_args(p: &Peers, tool: &str, args: &Value) -> Option<(Value, String)> {
    let key = field(tool)?;
    let text = args.get(key)?.as_str()?;
    if !text.contains("/skill:") {
        return None;
    }
    let idx = index(p);
    Some(expand_with(&idx, key, args, text))
}

fn expand_with(idx: &[SkillEntry], key: &str, args: &Value, text: &str) -> (Value, String) {
    let (out, missing) = expand_skill_refs(text, idx);
    let mut args = args.clone();
    args[key] = Value::String(out);
    (args, missing_note(&missing, idx))
}
