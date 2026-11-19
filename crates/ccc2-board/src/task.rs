//! Epic の中の作業（Task）と再開の情報。

use super::*;

impl Board {
    /// Epic に作業を足す。番号は Epic ごとの連番（テストで使う短い書き方）。
    #[cfg(test)]
    pub fn add_task(&self, epic_id: i64, title: &str, detail: &str, by: &str) -> Result<Task> {
        self.add_task_with(
            epic_id,
            &NewTask {
                title: title.into(),
                detail: detail.into(),
                created_by: by.into(),
                ..NewTask::default()
            },
        )
    }

    /// 完了条件などを付けて、Epic に作業を足す。
    pub fn add_task_with(&self, epic_id: i64, t: &NewTask) -> Result<Task> {
        self.get_epic(epic_id)?;
        if t.title.trim().is_empty() {
            return Err(Error::Invalid("title is empty".into()));
        }
        let covers = self.check_covers(epic_id, &t.covers)?;
        let now = now_ms();
        let tx = self.tx()?;
        let seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM tasks WHERE epic_id = ?1",
            [epic_id],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO tasks (epic_id, seq, title, detail, state, created_by, created_at, updated_at, goal, covers)
             VALUES (?1, ?2, ?3, ?4, 'todo', ?5, ?6, ?6, ?7, ?8)",
            params![
                epic_id,
                seq,
                t.title.trim(),
                t.detail,
                t.created_by,
                now,
                t.goal.trim(),
                serde_json::to_string(&covers).unwrap()
            ],
        )?;
        tx.execute(
            "UPDATE epics SET updated_at = ?2 WHERE id = ?1",
            params![epic_id, now],
        )?;
        tx.commit()?;
        self.get_task(epic_id, seq)
    }

    /// Task が覆う Epic の完了条件の番号を確かめる（無い番号は Err。重複は除いて並べる）。
    fn check_covers(&self, epic_id: i64, covers: &[i64]) -> Result<Vec<i64>> {
        if covers.is_empty() {
            return Ok(vec![]);
        }
        let criteria = self.list_criteria(epic_id)?;
        let mut v = covers.to_vec();
        v.sort();
        v.dedup();
        if let Some(n) = v.iter().find(|n| !criteria.iter().any(|c| c.seq == **n)) {
            return Err(Error::Invalid(format!("完了条件 {n} はありません")));
        }
        Ok(v)
    }

    /// Task で満たした Epic の完了条件。条件を覆う Task（取り下げたものは除く）がすべて done なら、
    /// その Task の結果を根拠として「満たした」とみなす。見送った条件と、覆う Task の無い条件は含めない。
    pub fn criteria_from_tasks(&self, epic_id: i64) -> Result<Vec<CriterionResult>> {
        let tasks = self.list_tasks(epic_id)?;
        let mut out = vec![];
        for c in self.list_criteria(epic_id)? {
            if c.state == CriterionState::Waived {
                continue;
            }
            let by: Vec<&Task> = tasks
                .iter()
                .filter(|t| t.state != TaskState::Dropped && t.covers.contains(&c.seq))
                .collect();
            if by.is_empty() || by.iter().any(|t| t.state != TaskState::Done) {
                continue;
            }
            let note = Task::results_note(&by);
            out.push(CriterionResult {
                seq: c.seq,
                met: true,
                note,
            });
        }
        Ok(out)
    }

    pub fn get_task(&self, epic_id: i64, seq: i64) -> Result<Task> {
        query_one(
            &self.conn,
            &format!(
                "SELECT {} FROM tasks WHERE epic_id = ?1 AND seq = ?2",
                Task::COLUMNS
            ),
            [epic_id, seq],
            Task::from_row,
            || format!("task #{epic_id}.{seq}"),
        )
    }

    /// Task を更新する。待ち以外の状態にしたら、待っている理由は消す。
    pub fn update_task(&self, epic_id: i64, seq: i64, u: &TaskUpdate) -> Result<Task> {
        let t = self.get_task(epic_id, seq)?;
        let state = u.state.unwrap_or(t.state);
        let wait_reason = if state == TaskState::Waiting {
            u.wait_reason.as_deref().unwrap_or(&t.wait_reason).trim()
        } else {
            ""
        };
        if state == TaskState::Waiting && wait_reason.is_empty() {
            return Err(Error::Invalid(
                "待ちにするときは、何を待っているか（wait_reason）を書いてください".into(),
            ));
        }
        let goal = u.goal.as_deref().map(str::trim).unwrap_or(&t.goal);
        let result = u.result.as_deref().map(str::trim).unwrap_or(&t.result);
        // 完了条件のある Task を done にするときは、確かめた結果が要る
        if state == TaskState::Done
            && t.state != TaskState::Done
            && !goal.is_empty()
            && result.is_empty()
        {
            return Err(Error::Invalid(format!(
                "Task {} の完了条件「{goal}」を確かめた結果（result）を書いてください",
                t.label()
            )));
        }
        let covers = match &u.covers {
            Some(c) => self.check_covers(epic_id, c)?,
            None => t.covers.clone(),
        };
        let now = now_ms();
        self.conn.execute(
            "UPDATE tasks SET state = ?3, title = ?4, detail = ?5, wait_reason = ?6, assignee = ?7,
                    handoff = ?8, updated_at = ?9, goal = ?10, result = ?11, covers = ?12
             WHERE epic_id = ?1 AND seq = ?2",
            params![
                epic_id,
                seq,
                state.as_str(),
                u.title.as_deref().map(str::trim).unwrap_or(&t.title),
                u.detail.as_deref().unwrap_or(&t.detail),
                wait_reason,
                u.assignee.as_deref().map(str::trim).unwrap_or(&t.assignee),
                u.handoff.as_ref().unwrap_or(&t.handoff).to_json(),
                now,
                goal,
                result,
                serde_json::to_string(&covers).unwrap()
            ],
        )?;
        self.conn.execute(
            "UPDATE epics SET updated_at = ?2 WHERE id = ?1",
            params![epic_id, now],
        )?;
        if state.is_closed() {
            self.withdraw_reviews(
                epic_id,
                Some(seq),
                &format!("Task が{}になりました", state.label()),
            )?;
        }
        self.get_task(epic_id, seq)
    }

    /// Epic の作業（番号順）。
    pub fn list_tasks(&self, epic_id: i64) -> Result<Vec<Task>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM tasks WHERE epic_id = ?1 ORDER BY seq",
                Task::COLUMNS
            ),
            [epic_id],
            Task::from_row,
        )
    }

    /// すべての Epic の作業（画面の一覧用）。
    pub fn all_tasks(&self) -> Result<Vec<Task>> {
        query_list(
            &self.conn,
            &format!("SELECT {} FROM tasks ORDER BY epic_id, seq", Task::COLUMNS),
            [],
            Task::from_row,
        )
    }

    /// 「#11.3」「11.3」を (11, 3) に。
    pub fn parse_task_ref(s: &str) -> Option<(i64, i64)> {
        let (e, t) = s.trim().trim_start_matches('#').split_once('.')?;
        Some((e.parse().ok()?, t.parse().ok()?))
    }

    /// Epic を再開するための情報を書き残す。
    pub fn set_epic_handoff(&self, id: i64, handoff: &Handoff) -> Result<()> {
        self.get_epic(id)?;
        self.conn.execute(
            "UPDATE epics SET handoff = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, handoff.to_json(), now_ms()],
        )?;
        Ok(())
    }

    /// Epic Agent の claude の会話の ID を覚える。
    pub fn set_epic_session(&self, id: i64, session_id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET session_id = ?2 WHERE id = ?1 AND COALESCE(session_id, '') != ?2",
            params![id, session_id],
        )?;
        Ok(())
    }
}

impl Task {
    /// 完了条件を覆う Task の結果をまとめた根拠の文（`criteria_from_tasks` が完了条件の根拠に書く形）。
    /// `epic_get` はこの文と同じ根拠を Task の参照に置き換える（同じ結果が Task の節にもあるため）。
    pub fn results_note(by: &[&Task]) -> String {
        by.iter()
            .map(|t| {
                let r = if t.result.is_empty() {
                    "完了"
                } else {
                    t.result.as_str()
                };
                format!("Task {}「{}」: {r}", t.label(), t.title)
            })
            .collect::<Vec<_>>()
            .join(" / ")
    }
}
