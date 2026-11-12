//! Epic の完了条件。

use super::*;

impl Board {
    pub fn list_criteria(&self, epic_id: i64) -> Result<Vec<Criterion>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM criteria WHERE epic_id = ?1 ORDER BY seq",
                Criterion::COLUMNS
            ),
            [epic_id],
            Criterion::from_row,
        )
    }

    /// すべての Epic の完了条件（画面の一覧用）。
    pub fn all_criteria(&self) -> Result<Vec<Criterion>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM criteria ORDER BY epic_id, seq",
                Criterion::COLUMNS
            ),
            [],
            Criterion::from_row,
        )
    }

    /// 完了条件を足す（Main session）。番号を返す。
    pub fn add_criterion(&self, epic_id: i64, text: &str, by: &str) -> Result<Criterion> {
        let e = self.get_epic(epic_id)?;
        if e.state.is_finished() {
            return Err(Error::Invalid(format!(
                "Epic #{epic_id} は{}です",
                e.state.label()
            )));
        }
        if text.trim().is_empty() {
            return Err(Error::Invalid("条件が空です".into()));
        }
        let tx = self.conn.unchecked_transaction()?;
        let seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM criteria WHERE epic_id = ?1",
            [epic_id],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO criteria (epic_id, seq, text, created_by, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![epic_id, seq, text.trim(), by, now_ms()],
        )?;
        tx.commit()?;
        Ok(self
            .list_criteria(epic_id)?
            .into_iter()
            .find(|c| c.seq == seq)
            .expect("inserted"))
    }

    /// 完了の報告で、条件ごとの結果を書く（Epic Agent）。すべての条件について書く必要がある。
    /// 見送り済みの条件は変えない。
    pub fn report_criteria(&self, epic_id: i64, results: &[CriterionResult]) -> Result<()> {
        let criteria = self.list_criteria(epic_id)?;
        let missing: Vec<String> = criteria
            .iter()
            .filter(|c| c.state != CriterionState::Waived)
            .filter(|c| !results.iter().any(|r| r.seq == c.seq))
            .map(|c| c.seq.to_string())
            .collect();
        if !missing.is_empty() {
            return Err(Error::Invalid(format!(
                "完了条件 {} の結果がありません",
                missing.join(", ")
            )));
        }
        if let Some(r) = results
            .iter()
            .find(|r| !criteria.iter().any(|c| c.seq == r.seq))
        {
            return Err(Error::Invalid(format!("完了条件 {} はありません", r.seq)));
        }
        if let Some(r) = results.iter().find(|r| r.note.trim().is_empty()) {
            return Err(Error::Invalid(format!(
                "完了条件 {} の根拠（note）を書いてください",
                r.seq
            )));
        }
        let tx = self.conn.unchecked_transaction()?;
        let now = now_ms();
        for r in results {
            tx.execute(
                "UPDATE criteria SET state = ?3, note = ?4, updated_at = ?5
                 WHERE epic_id = ?1 AND seq = ?2 AND state != 'waived'",
                params![
                    epic_id,
                    r.seq,
                    if r.met { "met" } else { "unmet" },
                    r.note.trim(),
                    now
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 満たしていない条件を見送る（Main session が閉じるとき）。理由が要る。
    pub fn waive_criterion(&self, epic_id: i64, seq: i64, reason: &str) -> Result<()> {
        if reason.trim().is_empty() {
            return Err(Error::Invalid(format!(
                "完了条件 {seq} を見送る理由を書いてください"
            )));
        }
        let n = self.conn.execute(
            "UPDATE criteria SET state = 'waived', note = ?3, updated_at = ?4 WHERE epic_id = ?1 AND seq = ?2",
            params![epic_id, seq, reason.trim(), now_ms()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("完了条件 {seq}")));
        }
        Ok(())
    }
}
