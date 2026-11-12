//! 成果物。

use super::*;

impl Board {
    pub fn add_artifact(&self, a: &NewArtifact) -> Result<Artifact> {
        self.get_epic(a.epic_id)?;
        if let Some(seq) = a.task_seq {
            self.get_task(a.epic_id, seq)?;
        }
        if a.location.trim().is_empty() {
            return Err(Error::Invalid("成果物の場所（location）が空です".into()));
        }
        // 同じ場所を書き直したら、説明だけ新しくする
        let existing: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM artifacts WHERE epic_id = ?1 AND kind = ?2 AND location = ?3",
                params![a.epic_id, a.kind.as_str(), a.location.trim()],
                |r| r.get(0),
            )
            .optional()?;
        let id = match existing {
            Some(id) => {
                self.conn.execute(
                    "UPDATE artifacts SET note = ?2, task_seq = COALESCE(?3, task_seq) WHERE id = ?1",
                    params![id, a.note.trim(), a.task_seq],
                )?;
                id
            }
            None => {
                self.conn.execute(
                    "INSERT INTO artifacts (epic_id, task_seq, kind, location, note, created_by, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        a.epic_id,
                        a.task_seq,
                        a.kind.as_str(),
                        a.location.trim(),
                        a.note.trim(),
                        a.created_by,
                        now_ms()
                    ],
                )?;
                self.conn.last_insert_rowid()
            }
        };
        self.conn
            .query_row(
                &format!("SELECT {} FROM artifacts WHERE id = ?1", Artifact::COLUMNS),
                [id],
                Artifact::from_row,
            )
            .map_err(Into::into)
    }

    pub fn list_artifacts(&self, epic_id: i64) -> Result<Vec<Artifact>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM artifacts WHERE epic_id = ?1 ORDER BY id",
                Artifact::COLUMNS
            ),
            [epic_id],
            Artifact::from_row,
        )
    }
}
