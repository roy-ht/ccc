//! マージの記録（Change）。Epic の成果を当て先のブランチへ自動でマージするための記録。

use super::*;

impl Board {
    pub fn add_change(&self, c: &NewChange) -> Result<Change> {
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO changes (epic_id, repo, branch, base_rev, head_rev, change_id, title, state, created_at, updated_at, base_branch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?10, ?8, ?8, ?9)
             ON CONFLICT(change_id) DO UPDATE SET head_rev = ?5, base_rev = ?4, branch = ?3, conflict = NULL, blocked = NULL,
                 state = CASE WHEN state IN ('merged', 'dropped') THEN state ELSE ?10 END, updated_at = ?8",
            params![c.epic_id, c.repo, c.branch, c.base_rev, c.head_rev, c.change_id, c.title, now, c.base_branch,
                if c.held { "held" } else { "stacked" }],
        )?;
        self.conn
            .query_row(
                &format!(
                    "SELECT {} FROM changes WHERE change_id = ?1",
                    Change::COLUMNS
                ),
                [&c.change_id],
                Change::from_row,
            )
            .map_err(Into::into)
    }

    pub fn list_changes(&self) -> Result<Vec<Change>> {
        query_list(
            &self.conn,
            &format!("SELECT {} FROM changes ORDER BY id", Change::COLUMNS),
            [],
            Change::from_row,
        )
    }

    pub fn get_change(&self, id: i64) -> Result<Change> {
        query_one(
            &self.conn,
            &format!("SELECT {} FROM changes WHERE id = ?1", Change::COLUMNS),
            [id],
            Change::from_row,
            || format!("change #{id}"),
        )
    }

    pub fn set_change_state(
        &self,
        id: i64,
        state: ChangeState,
        conflict: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE changes SET state = ?2, conflict = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, state.as_str(), conflict, now_ms()],
        )?;
        Ok(())
    }

    pub fn set_change_conflict(&self, id: i64, conflict: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE changes SET conflict = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, conflict, now_ms()],
        )?;
        Ok(())
    }

    /// Change を取り下げる（理由は必須）。ブランチは消さない。
    /// - 取り下げられるのは片付いていない Change だけ（マージ待ち・マージの確認待ち）
    /// - 競合の解消の Epic が進めている Change は拒む（先にその Epic を中止する）
    ///
    /// 取り下げの記録を Change の Epic のやり取りに残す。
    /// `by` は `human`（画面）か `main`（Main session）。人間が取り下げたときは Main session に知らせる。
    pub fn drop_change(&self, id: i64, reason: &str, by: &str) -> Result<Change> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(Error::Invalid("取り下げる理由を書いてください".into()));
        }
        let c = self.get_change(id)?;
        if !c.state.is_open() {
            return Err(Error::Invalid(format!(
                "Change #{id} は{}です（取り下げられるのはマージ待ち・マージの確認待ちの Change だけ）",
                c.state.label()
            )));
        }
        let resolve = format!("resolve:{id}");
        if let Some(e) = self
            .list_epics()?
            .into_iter()
            .find(|e| e.base.as_deref() == Some(resolve.as_str()) && !e.state.is_finished())
        {
            return Err(Error::Invalid(format!(
                "Change #{id} の競合の解消を Epic #{} が進めています（取り下げるなら、先にその Epic を中止してください）",
                e.id
            )));
        }
        let who = who_label(by);
        self.conn.execute(
            "UPDATE changes SET state = 'dropped', conflict = NULL, blocked = NULL, updated_at = ?2 WHERE id = ?1",
            params![id, now_ms()],
        )?;
        self.add_message(&by_message(
            c.epic_id,
            by,
            format!(
                "{who}が Change #{id}「{}」を取り下げました。理由: {reason}（ブランチ {} は残します）",
                c.title, c.branch,
            ),
            Some(format!("change:{id}")),
        ))?;
        self.get_change(id)
    }

    /// マージの確認待ちの Change をマージ待ちにする（人間が画面で「マージする」・Main session の merge_approve）。
    /// `by` は `human` か `main`。人間が決めたときは Main session に知らせる。
    pub fn approve_change(&self, id: i64, by: &str) -> Result<Change> {
        let c = self.get_change(id)?;
        if c.state != ChangeState::Held {
            return Err(Error::Invalid(format!(
                "Change #{id} は{}です（マージできるのはマージの確認待ちの Change だけ）",
                c.state.label()
            )));
        }
        self.conn.execute(
            "UPDATE changes SET state = 'stacked', blocked = NULL, attempts = 0, updated_at = ?2 WHERE id = ?1",
            params![id, now_ms()],
        )?;
        self.add_message(&by_message(
            c.epic_id,
            by,
            format!(
                "{}が Change #{id}「{}」のマージを決めました。{} へ自動でマージします",
                who_label(by),
                c.title,
                branch_label(&c.base_branch)
            ),
            Some(format!("change:{id}")),
        ))?;
        self.get_change(id)
    }

    /// マージを待っている理由を変える（None で消す）。
    pub fn set_change_blocked(&self, id: i64, blocked: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE changes SET blocked = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, blocked, now_ms()],
        )?;
        Ok(())
    }

    /// 解消の失敗の回数を変える。
    pub fn set_change_attempts(&self, id: i64, attempts: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE changes SET attempts = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, attempts, now_ms()],
        )?;
        Ok(())
    }
}

/// 基準のブランチの表示（分からないものは「?」）。
pub fn branch_label(b: &str) -> &str {
    if b.is_empty() { "?" } else { b }
}
