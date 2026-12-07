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
/// 書いたファイルは本人だけが読める権限（0600）になる（`~/.ccc2` の下に置くものにだけ使う）。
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
    if let Err(e) = ccc2_perm::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)) {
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

    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    /// 4 つの SQLite（board・chat・exchange・rules）は、置き場所のディレクトリが 0700、
    /// 本体と -wal・-shm が 0600 になる（docs/ccc2-file-permissions.md）
    #[test]
    fn sqlite_stores_and_their_wal_are_owner_only() {
        let t = tempfile::tempdir().unwrap();
        let acc = t.path().join("accounts/a1");
        let board = crate::Board::open(&acc.join("board.db")).unwrap();
        let chat = crate::chat::ChatStore::open(&acc.join("chat.db")).unwrap();
        let ex = crate::Exchange::open(&exchange_path(t.path())).unwrap();
        let rules = crate::memory::CommonRules::open(&t.path().join("rules.db")).unwrap();
        assert_eq!(mode(&t.path().join("accounts")), 0o700);
        assert_eq!(mode(&acc), 0o700);
        for db in [
            acc.join("board.db"),
            acc.join("chat.db"),
            exchange_path(t.path()),
            t.path().join("rules.db"),
        ] {
            assert_eq!(mode(&db), 0o600, "{}", db.display());
            for side in ["-wal", "-shm"] {
                let p = PathBuf::from(format!("{}{side}", db.display()));
                if p.exists() {
                    assert_eq!(mode(&p), 0o600, "{}", p.display());
                }
            }
        }
        assert!(PathBuf::from(format!("{}-wal", acc.join("board.db").display())).exists());
        drop((board, chat, ex, rules));
    }

    #[test]
    fn write_atomic_makes_owner_only_files() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("ui.json");
        write_atomic(&p, "{}").unwrap();
        assert_eq!(mode(&p), 0o600);
        // 既にある 0644 のファイルも、書き直すと 0600 になる
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        write_atomic(&p, "{\"a\":1}").unwrap();
        assert_eq!(mode(&p), 0o600);
    }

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
