//! アカウントのレベルの固定。
//!
//! レベル（B → A → S）はアカウント間で読める範囲を決めるため、ccc2 の起動中は変えさせない。
//! - 起動時に `config.json` の各アカウントのレベルを読み、`levels.json` に書き出して正とする
//! - 起動中に `config.json` のレベルが書き換えられたら元に戻し、画面に知らせる
//!   （新しく足されたアカウントは、そのときのレベルで固定する）
//! - ccc2 を止めている間の書き換えは関知しない（次の起動時の値で固定し直す）
//! - エージェントの MCP サーバーは `config.json` ではなく `levels.json` を読む

use crate::config::{Config, Level, root};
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
    root().join("levels.json")
}

fn config_mtime() -> Option<SystemTime> {
    std::fs::metadata(Config::path())
        .and_then(|m| m.modified())
        .ok()
}

fn write_snapshot(fixed: &BTreeMap<String, Level>) {
    let v = serde_json::json!({
        "note": "ccc2 が起動時に固定したアカウントのレベル。ccc2 が管理する（手で書き換えない）",
        "accounts": fixed.iter().map(|(k, l)| (k.clone(), Value::String(l.label().into()))).collect::<serde_json::Map<_, _>>(),
    });
    let p = path();
    let tmp = p.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_string_pretty(&v).unwrap()).is_ok() {
        let _ = std::fs::rename(tmp, p);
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
    match v.as_str()? {
        "B" => Some(Level::B),
        "A" => Some(Level::A),
        "S" => Some(Level::S),
        _ => None,
    }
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
    let mut msgs = vec![];
    let mut added = false;
    let mut reverted = false;
    if let Some(accts) = doc.get_mut("accounts").and_then(Value::as_array_mut) {
        for a in accts {
            let Some(id) = a.get("id").and_then(Value::as_str).map(str::to_string) else {
                continue;
            };
            // level を省略したときは B（config.rs の既定と同じ）
            let now = a.get("level").map_or(Some(Level::B), parse_level);
            match g.fixed.get(&id).copied() {
                Some(fixed) if now != Some(fixed) => {
                    a["level"] = Value::String(fixed.label().into());
                    reverted = true;
                    msgs.push(format!(
                        "アカウント {id} のレベルが書き換えられたので、{} に戻しました（ccc2 の起動中はレベルを変えられません。変えるときは ccc2 を終了してから config.json を直してください）",
                        fixed.label()
                    ));
                }
                Some(_) => {}
                None => {
                    g.fixed.insert(id, now.unwrap_or(Level::B));
                    added = true;
                }
            }
        }
    }
    if reverted {
        let p = Config::path();
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, serde_json::to_string_pretty(&doc).unwrap()).is_ok()
            && std::fs::rename(&tmp, &p).is_ok()
        {
            g.mtime = config_mtime();
        }
    }
    if added {
        write_snapshot(&g.fixed);
    }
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
