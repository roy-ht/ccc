//! 完了の報告で Epic Agent が残した「人間が決めること」。
//!
//! 残っている（open の）ものがある Epic は、Main session が 1 件ごとに人間の答えか
//! 見送る理由を付けないと閉じられない（判断は ccc2-mcp の epic_close）。

use super::*;

impl Board {
    pub fn list_decisions(&self, epic_id: i64) -> Result<Vec<Decision>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM decisions WHERE epic_id = ?1 ORDER BY seq",
                Decision::COLUMNS
            ),
            [epic_id],
            Decision::from_row,
        )
    }

    /// すべての Epic の人間が決めること（画面の一覧用）。
    pub fn all_decisions(&self) -> Result<Vec<Decision>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM decisions ORDER BY epic_id, seq",
                Decision::COLUMNS
            ),
            [],
            Decision::from_row,
        )
    }

    /// 完了の報告で、人間が決めることを書く（Epic Agent）。
    ///
    /// 報告し直したときは、前の報告で残した未決（open）のものを今回の分で置き換える
    /// （今の状態は最後の報告が表す）。答えや見送りが付いたものは記録として残す。
    pub fn report_decisions(&self, epic_id: i64, items: &[NewDecision], by: &str) -> Result<()> {
        if let Some(i) = items.iter().position(|d| d.text.trim().is_empty()) {
            return Err(Error::Invalid(format!(
                "人間が決めることの {} 件目に、何を決めるか（text）を書いてください",
                i + 1
            )));
        }
        let tx = self.tx()?;
        tx.execute(
            "DELETE FROM decisions WHERE epic_id = ?1 AND state = 'open'",
            [epic_id],
        )?;
        let mut seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM decisions WHERE epic_id = ?1",
            [epic_id],
            |r| r.get(0),
        )?;
        let now = now_ms();
        for d in items {
            seq += 1;
            tx.execute(
                "INSERT INTO decisions (epic_id, seq, kind, text, options, recommend, refs, created_by, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
                params![
                    epic_id,
                    seq,
                    d.kind.unwrap_or(DecisionKind::Choice).as_str(),
                    d.text.trim(),
                    d.options.trim(),
                    d.recommend.trim(),
                    d.refs.trim(),
                    by,
                    now
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 人間が決めること 1 件に、人間の答えか見送る理由を付ける（Main session が閉じるとき）。
    pub fn settle_decision(&self, epic_id: i64, seq: i64, how: &DecisionSettle) -> Result<()> {
        let (state, text) = match how {
            DecisionSettle::Answer(t) => (DecisionState::Answered, t),
            DecisionSettle::Waive(t) => (DecisionState::Waived, t),
        };
        if text.trim().is_empty() {
            return Err(Error::Invalid(format!(
                "人間が決めること D{seq} に、人間の答えか見送る理由を書いてください"
            )));
        }
        let n = self.conn.execute(
            "UPDATE decisions SET state = ?3, resolution = ?4, updated_at = ?5
             WHERE epic_id = ?1 AND seq = ?2",
            params![epic_id, seq, state.as_str(), text.trim(), now_ms()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("人間が決めること D{seq}")));
        }
        Ok(())
    }
}
