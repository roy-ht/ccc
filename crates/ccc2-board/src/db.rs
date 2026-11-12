//! SQLite を読む・開くときの、どの保存先でも同じ手順。

use crate::{Error, Result};
use rusqlite::{Connection, OptionalExtension, Params, Row};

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
