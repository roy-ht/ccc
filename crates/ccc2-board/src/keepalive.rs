//! 止まっている間のキャッシュを保つ入力の記録（docs/ccc2-cache-keepalive.md 1.6）。

use super::*;

impl Board {
    /// 送った・諦めたなどを記録する（`result`: sent / moved / failed / expired）。
    pub fn add_keepalive(&self, agent: &str, epic_id: Option<i64>, result: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO keepalives (agent, epic_id, result, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![agent, epic_id, result, now_ms()],
        )?;
        Ok(())
    }

    /// `since`（ミリ秒）より後の記録の数（結果ごと。名前の順）。
    pub fn keepalive_counts(&self, since: i64) -> Result<Vec<(String, i64)>> {
        let mut st = self.conn.prepare(
            "SELECT result, COUNT(*) FROM keepalives WHERE created_at >= ?1 GROUP BY result ORDER BY result",
        )?;
        let rows = st
            .query_map([since], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Board, NewProject};

    #[test]
    fn keepalives_are_counted_by_result() {
        let b = Board::open_in_memory().unwrap();
        b.add_keepalive("main", None, "sent").unwrap();
        b.add_keepalive("epic-3", Some(3), "sent").unwrap();
        b.add_keepalive("epic-3", Some(3), "failed").unwrap();
        assert_eq!(
            b.keepalive_counts(0).unwrap(),
            vec![("failed".to_string(), 1), ("sent".to_string(), 2)]
        );
        let dir = tempfile::tempdir().unwrap();
        let p = b
            .create_project(&NewProject {
                name: "demo".into(),
                dir: dir.path().to_string_lossy().into_owned(),
                ..Default::default()
            })
            .unwrap();
        assert!(!p.keepalive_off, "既定は送る");
        b.set_project_keepalive_off(p.id, true).unwrap();
        assert!(b.get_project(p.id).unwrap().keepalive_off);
    }
}
