//! SQLite を読む・開くときの、どの保存先でも同じ手順。

use crate::{Error, Result};
use rusqlite::{Connection, OptionalExtension, Params, Row};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 当てはまる行をすべて読み、`f` で変えて集める（`Vec` や `HashMap` に）。
pub(crate) fn query_list<T, C: FromIterator<T>, P: Params>(
    conn: &Connection,
    sql: &str,
    params: P,
    f: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<C> {
    let mut st = conn.prepare(sql)?;
    let rows = st.query_map(params, f)?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// 1 行を読む。無ければ `NotFound`（`what` は見つからなかったものの呼び名）。
pub(crate) fn query_one<T, P: Params>(
    conn: &Connection,
    sql: &str,
    params: P,
    f: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    what: impl FnOnce() -> String,
) -> Result<T> {
    conn.query_row(sql, params, f)
        .optional()?
        .ok_or_else(|| Error::NotFound(what()))
}

/// ほかのプロセスが書いている間、鍵が空くのを待つ長さ。
pub(crate) const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// ファイルの SQLite を開き、`init` で準備する（4 つの保存先で共通）。
/// 置き場所のディレクトリを作り、`set_aside_before` があればその版より古い DB を退避してから、
/// 鍵が取れなければ少し待ってやり直す（`retry_locked`）。
pub(crate) fn open_file<T>(
    path: &Path,
    set_aside_before: Option<i64>,
    init: impl Fn(Connection) -> Result<T>,
) -> Result<T> {
    if let Some(dir) = path.parent() {
        ccc2_perm::create_dir_all(dir)
            .map_err(|e| Error::Invalid(format!("{}: {e}", dir.display())))?;
    }
    if let Some(first) = set_aside_before {
        set_aside_old(path, first)?;
    }
    // 本体を 0600 で用意する（SQLite は -wal・-shm を本体と同じ権限で作る）。docs/ccc2-file-permissions.md
    ccc2_perm::prepare_sqlite(path)
        .map_err(|e| Error::Invalid(format!("{}: {e}", path.display())))?;
    retry_locked(|| init(Connection::open(path)?))
}

/// 書く接続の準備: 鍵を待つ長さを決め、WAL に切り替える。
pub(crate) fn use_wal(conn: &Connection) -> Result<()> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    Ok(())
}

/// `path` の SQLite の版が `first` より前（0 は新しいファイルなので除く）なら、
/// `<名前>.v<版>.bak.db` に退避する（-wal / -shm も）。作りの変わった古い DB を消さずに残すため。
fn set_aside_old(path: &Path, first: i64) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let v: i64 = {
        let c = Connection::open(path)?;
        c.query_row("PRAGMA user_version", [], |r| r.get(0))?
    };
    if v == 0 || v >= first {
        return Ok(());
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let bak = path.with_file_name(format!("{stem}.v{v}.bak.db"));
    std::fs::rename(path, &bak).map_err(|e| Error::Invalid(format!("{}: {e}", bak.display())))?;
    for ext in ["-wal", "-shm"] {
        let side = PathBuf::from(format!("{}{ext}", path.display()));
        if side.exists() {
            let _ = std::fs::rename(&side, PathBuf::from(format!("{}{ext}", bak.display())));
        }
    }
    Ok(())
}

/// 開いた直後の準備（WAL への切り替え・表の作成）を、ほかのプロセスと重なって鍵が取れなければ少し待ってやり直す。
/// 切り替えの最中は busy_timeout が効かずにすぐ「locked」が返ることがあるため。
fn retry_locked<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let mut last = None;
    for _ in 0..100 {
        match f() {
            Err(Error::Db(e))
                if matches!(
                    e.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
                ) =>
            {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            r => return r,
        }
    }
    Err(Error::Db(last.expect("retried")))
}
