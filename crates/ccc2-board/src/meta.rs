//! 設定値（meta の表）。

use super::*;

impl Board {
    /// この Task Board に固有の短い ID（ブランチ名などに使い、別の Board と衝突しないようにする）。
    pub fn board_id(&self) -> Result<String> {
        if let Some(id) = self.get_meta("board_id")? {
            return Ok(id);
        }
        let seed = format!(
            "{}:{}:{:?}",
            now_ms(),
            std::process::id(),
            std::time::Instant::now()
        );
        let h = seed.bytes().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100000001b3)
        });
        let id = format!("{:06x}", h & 0xffffff);
        self.conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('board_id', ?1)",
            [&id],
        )?;
        Ok(self.get_meta("board_id")?.unwrap_or(id))
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }
}

impl Board {
    /// `prefix` で始まる設定値（キーの順）。
    pub fn list_meta(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let mut st = self
            .conn
            .prepare("SELECT key, value FROM meta WHERE substr(key, 1, ?2) = ?1 ORDER BY key")?;
        let rows = st
            .query_map(params![prefix, prefix.chars().count() as i64], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn delete_meta(&self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM meta WHERE key = ?1", [key])?;
        Ok(())
    }

    /// 前に見つけた、ccc2 の外の worktree（`stray.list`）。
    pub fn stray_worktrees(&self) -> Result<Vec<StrayWorktree>> {
        Ok(self
            .get_meta(STRAY_LIST)?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default())
    }

    pub fn set_stray_worktrees(&self, list: &[StrayWorktree]) -> Result<()> {
        let s = serde_json::to_string(list).unwrap_or_else(|_| "[]".into());
        self.set_meta(STRAY_LIST, &s)
    }

    /// ccc2 の外の worktree を消すよう頼む（Main session の worktree_cleanup）。ccc2 本体が数秒のうちに消す。
    pub fn request_stray_removal(&self, path: &str) -> Result<()> {
        self.set_meta(&format!("{STRAY_REMOVE}{path}"), "1")
    }

    /// 消すよう頼まれた、ccc2 の外の worktree の場所。
    pub fn stray_removal_requests(&self) -> Result<Vec<String>> {
        Ok(self
            .list_meta(STRAY_REMOVE)?
            .into_iter()
            .map(|(k, _)| k[STRAY_REMOVE.len()..].to_string())
            .collect())
    }

    pub fn clear_stray_removal(&self, path: &str) -> Result<()> {
        self.delete_meta(&format!("{STRAY_REMOVE}{path}"))
    }
}

const STRAY_LIST: &str = "stray.list";
const STRAY_REMOVE: &str = "stray.remove:";
