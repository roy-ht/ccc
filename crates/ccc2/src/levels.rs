//! アカウントのレベルの固定。
//!
//! レベル（B → A → S）はアカウント間で読める範囲を決めるため、ccc2 の起動中は変えさせない。
//! - 起動時に `config.json` の各アカウントのレベルを読み、`levels.json` に書き出して正とする
//! - 起動中に `config.json` のレベルが書き換えられたら元に戻し、画面に知らせる
//!   （新しく足されたアカウントは、そのときのレベルで固定する）
//! - ccc2 を止めている間の書き換えは関知しない（次の起動時の値で固定し直す）
//! - エージェントの MCP サーバーは `config.json` ではなく `levels.json` を読む

use crate::config::{Config, Level, root, write_atomic};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

struct Guard {
    fixed: BTreeMap<String, Level>,
    mtime: Option<SystemTime>,
    /// 知らせ（通し番号, 本文）
    alerts: Vec<(u64, String)>,
    seq: u64,
}

static GUARD: Mutex<Option<Guard>> = Mutex::new(None);

pub fn path() -> PathBuf {
    ccc2_board::files::levels_path(&root())
}

fn config_mtime() -> Option<SystemTime> {
    std::fs::metadata(Config::path())
        .and_then(|m| m.modified())
        .ok()
}

fn write_snapshot(fixed: &BTreeMap<String, Level>) {
    if let Err(e) = ccc2_board::files::write_levels(&root(), fixed) {
        eprintln!("ccc2: {} を書けません: {e}", path().display());
    }
}

/// 起動時に呼ぶ。今の `config.json` のレベルで固定する。
pub fn init() {
    let fixed: BTreeMap<String, Level> = Config::load()
        .map(|c| c.accounts.into_iter().map(|a| (a.id, a.level)).collect())
        .unwrap_or_default();
    write_snapshot(&fixed);
    *GUARD.lock().unwrap() = Some(Guard {
        fixed,
        mtime: config_mtime(),
        alerts: vec![],
        seq: 0,
    });
}

/// 固定したレベル。起動前（CLI など）や知らないアカウントは None。
pub fn level_of(id: &str) -> Option<Level> {
    GUARD
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|g| g.fixed.get(id).copied())
}

fn parse_level(v: &Value) -> Option<Level> {
    Level::parse(v.as_str()?)
}

/// `config.json` の内容と固定したレベルを突き合わせた結果。
#[derive(Debug, Default, PartialEq)]
struct Reconciled {
    /// 書き換えを戻したか（`doc` を書き直す必要がある）
    reverted: bool,
    /// 新しく固定するアカウント
    added: Vec<(String, Level)>,
    msgs: Vec<String>,
}

/// `doc`（config.json）のレベルが固定したものと違えば戻す。新しいアカウントはそのときのレベルで固定する
/// （level の省略は B。知らない値も B として固定する: 最も低いレベルなら、読める範囲が広がらない）。
fn reconcile(fixed: &BTreeMap<String, Level>, doc: &mut Value) -> Reconciled {
    let mut r = Reconciled::default();
    let Some(accts) = doc.get_mut("accounts").and_then(Value::as_array_mut) else {
        return r;
    };
    for a in accts {
        let Some(id) = a.get("id").and_then(Value::as_str).map(str::to_string) else {
            continue;
        };
        let now = a.get("level").map_or(Some(Level::B), parse_level);
        match fixed.get(&id).copied() {
            Some(f) if now != Some(f) => {
                a["level"] = Value::String(f.label().into());
                r.reverted = true;
                r.msgs.push(format!(
                    "アカウント {id} のレベルが書き換えられたので、{} に戻しました（ccc2 の起動中はレベルを変えられません。変えるときは ccc2 を終了してから config.json を直してください）",
                    f.label()
                ));
            }
            Some(_) => {}
            None => r.added.push((id, now.unwrap_or(Level::B))),
        }
    }
    r
}

/// 定期的に呼ぶ。`config.json` のレベルが書き換えられていたら戻す。戻したときの知らせを返す。
pub fn check() -> Vec<String> {
    let mut g = GUARD.lock().unwrap();
    let Some(g) = g.as_mut() else {
        return vec![];
    };
    let mtime = config_mtime();
    if mtime == g.mtime {
        return vec![];
    }
    g.mtime = mtime;
    let Ok(text) = std::fs::read_to_string(Config::path()) else {
        return vec![];
    };
    let Ok(mut doc) = serde_json::from_str::<Value>(&text) else {
        return vec![];
    };
    let r = reconcile(&g.fixed, &mut doc);
    if r.reverted
        && write_atomic(
            &Config::path(),
            &serde_json::to_string_pretty(&doc).unwrap(),
        )
        .is_ok()
    {
        g.mtime = config_mtime();
    }
    if !r.added.is_empty() {
        g.fixed.extend(r.added);
        write_snapshot(&g.fixed);
    }
    let msgs = r.msgs;
    for m in &msgs {
        g.seq += 1;
        let n = g.seq;
        g.alerts.push((n, m.clone()));
    }
    msgs
}

/// `after` より後の知らせ（画面に出す用）。
pub fn alerts_after(after: u64) -> Vec<(u64, String)> {
    GUARD
        .lock()
        .unwrap()
        .as_ref()
        .map(|g| {
            g.alerts
                .iter()
                .filter(|(n, _)| *n > after)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixed() -> BTreeMap<String, Level> {
        [("b".to_string(), Level::B), ("a".to_string(), Level::A)].into()
    }

    #[test]
    fn unchanged_levels_do_nothing() {
        let mut doc = json!({"accounts": [{"id": "b"}, {"id": "a", "level": "A"}]});
        let before = doc.clone();
        assert_eq!(reconcile(&fixed(), &mut doc), Reconciled::default());
        assert_eq!(doc, before);
    }

    #[test]
    fn changed_levels_are_reverted() {
        // B を S に上げる・A を消す（省略は B）・知らない値にする、のどれも固定したものに戻す
        for (id, level, back) in [
            ("b", json!("S"), "B"),
            ("a", Value::Null, "A"),
            ("a", json!("X"), "A"),
        ] {
            let mut acct = json!({"id": id, "name": "keep"});
            if !level.is_null() {
                acct["level"] = level;
            }
            let mut doc = json!({"accounts": [acct], "other": 1});
            let r = reconcile(&fixed(), &mut doc);
            assert!(r.reverted, "{id}");
            assert_eq!(r.msgs.len(), 1);
            assert_eq!(doc["accounts"][0]["level"], back);
            // ほかの値は残す
            assert_eq!(doc["accounts"][0]["name"], "keep");
            assert_eq!(doc["other"], 1);
        }
    }

    #[test]
    fn new_accounts_are_fixed_at_their_level() {
        let mut doc = json!({"accounts": [
            {"id": "s", "level": "S"}, {"id": "n"}, {"id": "x", "level": "?"}, {"name": "id なし"}
        ]});
        let r = reconcile(&fixed(), &mut doc);
        assert!(!r.reverted && r.msgs.is_empty());
        assert_eq!(
            r.added,
            vec![
                ("s".into(), Level::S),
                ("n".into(), Level::B),
                ("x".into(), Level::B)
            ]
        );
    }
}
