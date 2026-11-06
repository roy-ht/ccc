//! ccc2 のアプリと MCP サーバーが共有するファイル（`~/.ccc2/` の下）。
//!
//! - `exchange.db`: アカウントをまたぐ連携の台帳（exchange.rs）
//! - `levels.json`: ccc2 が起動時に固定したアカウントのレベル。ccc2 が書き、MCP サーバーが読む

use crate::Level;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub fn exchange_path(root: &Path) -> PathBuf {
    root.join("exchange.db")
}

pub fn levels_path(root: &Path) -> PathBuf {
    root.join("levels.json")
}

/// ファイルを丸ごと置き換える（同じ場所の一時ファイルに書いてから rename）。
/// 一時ファイルの名前はプロセスと呼び出しごとに変える（同じファイルを別の処理が同時に書いても取り合わない）。
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(e) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// `levels.json` を書く。
pub fn write_levels(root: &Path, levels: &BTreeMap<String, Level>) -> std::io::Result<()> {
    let v = serde_json::json!({
        "note": "ccc2 が起動時に固定したアカウントのレベル。ccc2 が管理する（手で書き換えない）",
        "accounts": levels,
    });
    write_atomic(
        &levels_path(root),
        &serde_json::to_string_pretty(&v).unwrap(),
    )
}

/// `levels.json` を読む。知らない値のアカウントは除く（連携の対象にしない）。
pub fn read_levels(root: &Path) -> Result<BTreeMap<String, Level>, String> {
    let s = std::fs::read_to_string(levels_path(root))
        .map_err(|_| "アカウントのレベルを読めません（ccc2 を起動し直してください）".to_string())?;
    let v: Value = serde_json::from_str(&s).map_err(|e| e.to_string())?;
    Ok(v["accounts"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, l)| Some((k.clone(), Level::parse(l.as_str()?)?)))
                .collect()
        })
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_round_trip_and_unknown_values_are_dropped() {
        let t = tempfile::tempdir().unwrap();
        let m: BTreeMap<String, Level> = [("a".into(), Level::A), ("s".into(), Level::S)].into();
        write_levels(t.path(), &m).unwrap();
        assert_eq!(read_levels(t.path()).unwrap(), m);
        std::fs::write(
            levels_path(t.path()),
            r#"{"accounts":{"a":"A","x":"?","n":1}}"#,
        )
        .unwrap();
        assert_eq!(
            read_levels(t.path()).unwrap(),
            [("a".to_string(), Level::A)].into()
        );
        assert!(read_levels(&t.path().join("none")).is_err());
    }

    #[test]
    fn write_atomic_does_not_collide() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("c.json");
        // 同じファイルを 2 つのスレッドから何度も書いても、どれも失敗しない
        let hs: Vec<_> = (0..2)
            .map(|n| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for i in 0..200 {
                        write_atomic(&path, &format!("{n}-{i}")).unwrap();
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let left: Vec<_> = std::fs::read_dir(t.path()).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "一時ファイルが残っていない");
    }
}
