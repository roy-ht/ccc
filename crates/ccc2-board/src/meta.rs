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
