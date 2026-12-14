//! Epic の作成・状態・開き直し・やり直し。

use super::*;

impl Board {
    pub fn create_epic(&self, t: &NewEpic) -> Result<Epic> {
        // 手動の Epic はタイトルが空でよい（Epic Agent が人間と決めて書く）
        if t.title.trim().is_empty() && !t.manual {
            return Err(Error::Invalid("title is empty".into()));
        }
        for d in &t.depends_on {
            self.get_epic(*d)?;
        }
        if let Some(p) = t.project_id {
            self.get_project(p)?;
        }
        if let Some(b) = t.base_branch.as_deref().map(str::trim)
            && let Some(why) = bad_branch_name(b)
        {
            return Err(Error::Invalid(format!(
                "基準のブランチ「{b}」は使えません（{why}）"
            )));
        }
        // 当て先（フィーチャーブランチか幹）。base=epic:<番号> なら、その Epic の当て先を受け継ぐ
        let parent_target = t
            .base
            .as_deref()
            .and_then(|b| b.strip_prefix("epic:"))
            .and_then(|n| n.parse::<i64>().ok())
            .map(|n| self.get_epic(n))
            .transpose()?
            .map(|p| p.base_branch.filter(|b| !b.is_empty()));
        let asked = t
            .base_branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty());
        if let (Some(a), Some(Some(p))) = (asked, parent_target.as_ref())
            && a != p
        {
            return Err(Error::Invalid(format!(
                "base の Epic の当て先は {p} です。その Epic の成果の上に積むなら、当て先も同じ {p} にしてください（{a} が指定されました）"
            )));
        }
        // ccc2 が起こす直しの Epic（解消・載せ替えの衝突）は、元の当て先のまま（凍結・幹の決まりは当てはめない）
        let fixing = t
            .base
            .as_deref()
            .is_some_and(|b| b.starts_with("resolve:") || b.starts_with("restack:"));
        // 他の人の PR のレビュー用の Epic: 当て先は無く（どこにもマージしない）、同じ PR の Epic は 1 つだけ
        if let Some(n) = t.review_pr {
            let Some(pid) = t.project_id else {
                return Err(Error::Invalid(
                    "PR のレビュー用の Epic には Project が要ります".into(),
                ));
            };
            if asked.is_some() || t.base.is_some() || t.review_fix || t.manual {
                return Err(Error::Invalid(
                    "PR のレビュー用の Epic には feature・base・review_fix は付けられません（PR の先頭で作業し、どこにもマージしません）".into(),
                ));
            }
            self.check_pr_review_free(pid, n, None)?;
        }
        let target = match (asked, parent_target) {
            _ if t.review_pr.is_some() => None,
            _ if fixing => asked.map(str::to_string),
            (None, Some(inherited)) => inherited, // 未決なら ccc2 が親の Epic から受け継ぐ
            _ => self.epic_target(t.project_id, asked, t.review_fix)?,
        };
        let now = now_ms();
        let tx = self.tx()?;
        tx.execute(
            "INSERT INTO epics (title, goal, state, priority, machine, cwd, base, depends_on,
                                permission_mode, created_by, created_at, updated_at, project_id,
                                origin_account, origin_epic_id, origin_link_id, manual, base_branch,
                                hold, review_fix, workspace)
             VALUES (?1, ?2, 'pending', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params![
                t.title.trim(),
                t.goal,
                t.priority.as_str(),
                t.machine,
                t.cwd,
                t.base,
                serde_json::to_string(&t.depends_on).unwrap(),
                t.permission_mode,
                t.created_by,
                now,
                t.project_id,
                t.origin.as_ref().map(|o| o.account.clone()),
                t.origin.as_ref().and_then(|o| o.epic_id),
                t.origin.as_ref().map(|o| o.link_id),
                t.manual,
                target,
                t.hold as i64,
                t.review_fix as i64,
                t.workspace as i64,
            ],
        )?;
        let id = tx.last_insert_rowid();
        if let (Some(n), Some(pid)) = (t.review_pr, t.project_id) {
            tx.execute(
                "INSERT INTO pr_review_targets (epic_id, project_id, number, state, data, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'pending', '{}', ?4, ?4)",
                params![id, pid, n, now],
            )?;
        }
        for (i, c) in t
            .criteria
            .iter()
            .map(|c| c.trim())
            .filter(|c| !c.is_empty())
            .enumerate()
        {
            tx.execute(
                "INSERT INTO criteria (epic_id, seq, text, created_by, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, i as i64 + 1, c, t.created_by, now],
            )?;
        }
        tx.commit()?;
        self.add_message(&NewMessage {
            epic_id: Some(id),
            kind: MessageKind::System,
            author: t.created_by.clone(),
            body: if t.manual {
                "手動の Epic を作成しました（Epic Agent が人間と対話して、目的・完了条件を決めます）".into()
            } else {
                format!("Epic を作成しました: {}", t.title.trim())
            },
            reference: None,
            notify_main: false,
        })?;
        self.get_epic(id)
    }

    /// 手動の Epic を作る（人間が画面で Project を選んだとき）。作業ディレクトリは Project のディレクトリ。
    /// Main session には、作られたことを知らせる（Main session を通さずに作るため）。
    pub fn create_manual_epic(&self, project_id: i64) -> Result<Epic> {
        let p = self.get_project(project_id)?;
        let new = NewEpic {
            machine: p.host.clone(),
            cwd: p.dir.clone(),
            ..NewEpic::manual(p.id)
        };
        let t = self.create_epic(&new)?;
        self.add_message(&NewMessage {
            epic_id: Some(t.id),
            kind: MessageKind::Judgment,
            author: "human".into(),
            body: format!(
                "人間が {} に手動の Epic #{} を作りました。Epic Agent は人間と直接対話して進めます（目的・完了条件は Epic Agent が人間と決めて書きます）。指示や確認は求められたときだけで構いません。",
                p.name, t.id
            ),
            reference: None,
            notify_main: true,
        })?;
        Ok(t)
    }

    pub fn get_epic(&self, id: i64) -> Result<Epic> {
        query_one(
            &self.conn,
            &format!("SELECT {} FROM epics WHERE id = ?1", Epic::COLUMNS),
            [id],
            Epic::from_row,
            || format!("epic #{id}"),
        )
    }

    pub fn list_epics(&self) -> Result<Vec<Epic>> {
        query_list(
            &self.conn,
            &format!("SELECT {} FROM epics ORDER BY id DESC", Epic::COLUMNS),
            [],
            Epic::from_row,
        )
    }

    pub fn set_epic_state(&self, id: i64, state: EpicState) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE epics SET state = ?2, updated_at = ?3,
                    finished_at = CASE WHEN ?2 IN ('done','failed','cancelled') THEN ?3 ELSE NULL END
             WHERE id = ?1",
            params![id, state.as_str(), now_ms()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("epic #{id}")));
        }
        if state.is_finished() {
            self.withdraw_reviews(id, None, &format!("Epic が{}になりました", state.label()))?;
        }
        Ok(())
    }

    pub fn set_epic_agent(&self, id: i64, agent: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET agent = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, agent, now_ms()],
        )?;
        Ok(())
    }

    pub fn set_epic_priority(&self, id: i64, priority: Priority) -> Result<()> {
        self.get_epic(id)?;
        self.conn.execute(
            "UPDATE epics SET priority = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, priority.as_str(), now_ms()],
        )?;
        Ok(())
    }

    /// アカウントの workspace を使う Epic かの印を付け外す（画面・Main session）。
    /// 起動している Epic Agent には効かず、次に起動するときから効く（役割の説明・sandbox は起動のときに決まるため）
    pub fn set_epic_workspace(&self, id: i64, on: bool) -> Result<()> {
        self.get_epic(id)?;
        self.conn.execute(
            "UPDATE epics SET workspace = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, on as i64, now_ms()],
        )?;
        Ok(())
    }

    pub fn set_epic_title(&self, id: i64, title: &str) -> Result<()> {
        if title.trim().is_empty() {
            return Err(Error::Invalid("title is empty".into()));
        }
        self.get_epic(id)?;
        self.conn.execute(
            "UPDATE epics SET title = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, title.trim(), now_ms()],
        )?;
        Ok(())
    }

    /// Epic の目的（goal）を書き換える（手動の Epic で、人間と合意した目的を Epic Agent が書く）。
    pub fn set_epic_goal(&self, id: i64, goal: &str) -> Result<()> {
        if goal.trim().is_empty() {
            return Err(Error::Invalid("goal is empty".into()));
        }
        self.get_epic(id)?;
        self.conn.execute(
            "UPDATE epics SET goal = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, goal.trim(), now_ms()],
        )?;
        Ok(())
    }

    pub fn set_epic_workdir(
        &self,
        id: i64,
        workdir: &str,
        branch: Option<&str>,
        base_rev: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET workdir = ?2, branch = ?3, base_rev = ?4, updated_at = ?5 WHERE id = ?1",
            params![id, workdir, branch, base_rev, now_ms()],
        )?;
        Ok(())
    }

    pub fn set_epic_result(&self, id: i64, summary: &str, result_path: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET summary = ?2, result_path = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, summary, result_path, now_ms()],
        )?;
        Ok(())
    }

    /// worktree に置いた共有・複製のものを覚える。
    pub fn set_worktree_extras(&self, id: i64, extras: &[String]) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET worktree_extras = ?2 WHERE id = ?1",
            params![id, serde_json::to_string(extras).unwrap()],
        )?;
        Ok(())
    }

    /// 完了後の worktree の後始末を済ませたか。
    pub fn set_worktree_done(&self, id: i64, done: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET worktree_done = ?2 WHERE id = ?1",
            params![id, done as i64],
        )?;
        Ok(())
    }

    /// 残ったファイルがあっても worktree を片付けるよう頼む（false で取り消す）。
    pub fn set_cleanup_requested(&self, id: i64, requested: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET cleanup_requested = ?2 WHERE id = ?1",
            params![id, requested as i64],
        )?;
        Ok(())
    }

    /// Epic の基準のブランチを決める（分岐元であり、mode=merge のマージ先）。
    pub fn set_epic_base_branch(&self, id: i64, branch: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET base_branch = ?2 WHERE id = ?1",
            params![id, branch],
        )?;
        Ok(())
    }

    /// 自動の片付けでブランチを消した（`head` は消したときの先頭のコミット）。
    /// worktree も片付けたものとして扱う。
    pub fn set_branch_removed(&self, id: i64, head: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET branch_removed = ?2, worktree_done = 1 WHERE id = ?1",
            params![id, head],
        )?;
        Ok(())
    }

    /// 成果を変更スタックに積んだか。
    pub fn set_change_registered(&self, id: i64, registered: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET change_registered = ?2 WHERE id = ?1",
            params![id, registered as i64],
        )?;
        Ok(())
    }

    /// 区切りの Change を積むよう頼む（Epic Agent の change_checkpoint）。
    pub fn request_checkpoint(&self, id: i64, title: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET checkpoint_request = ?2 WHERE id = ?1",
            params![id, title.trim()],
        )?;
        Ok(())
    }

    /// 頼まれている区切りを取り出す（取り出したら消える）。
    pub fn take_checkpoint_request(&self, id: i64) -> Result<Option<String>> {
        let tx = self.tx()?;
        let title: Option<String> = tx
            .query_row(
                "SELECT checkpoint_request FROM epics WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        tx.execute(
            "UPDATE epics SET checkpoint_request = NULL WHERE id = ?1",
            [id],
        )?;
        tx.commit()?;
        Ok(title.filter(|t| !t.trim().is_empty()))
    }

    /// 区切りを積んだ数を覚える。
    pub fn set_checkpoint_count(&self, id: i64, n: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET checkpoint_count = ?2 WHERE id = ?1",
            params![id, n],
        )?;
        Ok(())
    }

    /// アカウント間の依頼を受けて作った Epic の出どころを覚える（link を作った後で書く）。
    pub fn set_epic_origin(&self, id: i64, o: &Origin) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET origin_account = ?2, origin_epic_id = ?3, origin_link_id = ?4 WHERE id = ?1",
            params![id, o.account, o.epic_id, o.link_id],
        )?;
        Ok(())
    }

    /// リモートでの実行が未対応である旨を知らせた。
    pub fn set_remote_notified(&self, id: i64) -> Result<()> {
        self.conn
            .execute("UPDATE epics SET remote_notified = 1 WHERE id = ?1", [id])?;
        Ok(())
    }

    /// 完了した Epic を開き直す。待機に戻し、worktree の後始末と変更スタックへの登録をやり直す。
    /// この Epic の最後の Change がまだ積み上げ中なら、この後の成果はその Change に足す。
    /// 既に PR になっている（取り込み済み・取り下げを含む）なら、新しい Change として積むために
    /// 成果の起点をその Change の先頭まで進める。失敗・中止の Epic は `retry_epic_by`（やり直す）を使う。
    pub fn reopen_epic(&self, id: i64) -> Result<Epic> {
        let e = self.get_epic(id)?;
        if e.state != EpicState::Done {
            return Err(Error::Invalid(format!(
                "Epic #{id} は{}です（開き直せるのは完了した Epic だけ。失敗・中止の Epic はやり直せます）",
                e.state.label()
            )));
        }
        if let Some(why) = restart_blocker(&e) {
            return Err(Error::Invalid(why));
        }
        self.reset_to_pending(id)?;
        self.get_epic(id)
    }

    /// 終わった Epic を待機に戻す（開き直し・やり直しで共通）。Task はそのまま残す。
    /// 人間（Main）が判断して再開したので、自動で起こし直した回数も 0 に戻す（改めて 1 回まで起こし直せる）。
    /// この Epic の最後の Change が既にマージ済み（か取り下げ）なら、次の成果は新しい Change にする。
    fn reset_to_pending(&self, id: i64) -> Result<()> {
        let last = self
            .list_changes()?
            .into_iter()
            .filter(|c| c.epic_id == Some(id))
            .max_by_key(|c| c.id);
        let new_change = last.filter(|c| !c.state.is_open()).map(|c| c.head_rev);
        let new_change = new_change.as_deref();
        let tx = self.tx()?;
        tx.execute(
            "UPDATE epics SET state = 'pending', agent = NULL, finished_at = NULL, worktree_done = 0,
                    cleanup_requested = 0, change_registered = 0, auto_resumed = 0, updated_at = ?2
             WHERE id = ?1",
            params![id, now_ms()],
        )?;
        if let Some(head) = new_change {
            tx.execute(
                "UPDATE epics SET change_round = change_round + 1, base_rev = ?2 WHERE id = ?1",
                params![id, head],
            )?;
        }
        tx.execute(
            "UPDATE criteria SET state = 'open', updated_at = ?2 WHERE epic_id = ?1 AND state = 'unmet'",
            params![id, now_ms()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Epic を開き直し、その記録を残して、起こし直した Epic Agent に理由を届ける。
    /// 人間が開き直したときは Main session にも知らせる。
    pub fn reopen_epic_by(&self, id: i64, by: &str, reason: &str) -> Result<Epic> {
        let e = self.reopen_epic(id)?;
        let who = who_label(by);
        let reason = reason.trim();
        self.add_message(&by_message(
            Some(id),
            by,
            format!(
                "{who}が Epic を開き直しました。{reason}{}",
                if e.change_round > 0 {
                    "（前の成果はマージ済みなので、追加の成果は新しい Change にします）"
                } else {
                    ""
                }
            ),
            None,
        ))?;
        self.enqueue(
            &e.agent_name(),
            &format!("[ccc] {who}が Epic #{id} を開き直しました。理由と続けてやること: {reason}"),
        )?;
        Ok(e)
    }

    /// Epic が失敗・中止した理由（最後の「失敗」のやり取り。無ければ Epic Agent が書いた結果）。
    pub fn failure_reason(&self, id: i64) -> Result<Option<String>> {
        let e = self.get_epic(id)?;
        let last = self
            .messages_for_epic(id)?
            .into_iter()
            .rev()
            .find(|m| {
                m.kind == MessageKind::Failure
                    || (e.state == EpicState::Cancelled
                        && matches!(m.kind, MessageKind::Judgment | MessageKind::System)
                        && m.body.contains("中止しました"))
            })
            .map(|m| m.body);
        Ok(last
            .or(if e.state == EpicState::Failed {
                e.summary
            } else {
                None
            })
            .filter(|s| !s.trim().is_empty()))
    }

    /// 失敗・中止した Epic をやり直す。同じ Epic 番号・worktree・ブランチのまま待機に戻し、
    /// ccc2 が Epic Agent を起こし直す（同時に動かせる数を超えていれば、優先度の順に待つ）。
    /// Task は終わったものも途中のものもそのまま残す。理由・追加の指示は任意で、書けば記録に残す。
    /// 起こし直した Epic Agent には、まず止まった箇所を調べるよう起動時の入力で伝える（`retry_brief`）。
    /// worktree が片付けられているなど、続けられないときはエラーで理由を返す。
    pub fn retry_epic_by(&self, id: i64, by: &str, reason: &str) -> Result<Epic> {
        let e = self.get_epic(id)?;
        let from = match e.state {
            EpicState::Failed => "失敗",
            EpicState::Cancelled => "中止",
            st => {
                return Err(Error::Invalid(format!(
                    "Epic #{id} は{}です（やり直せるのは失敗・中止した Epic だけ{}）",
                    st.label(),
                    if st == EpicState::Done {
                        "。完了した Epic は開き直せます"
                    } else {
                        ""
                    }
                )));
            }
        };
        if let Some(why) = restart_blocker(&e) {
            return Err(Error::Invalid(why));
        }
        let failure = self.failure_reason(id)?;
        let reason = reason.trim();
        let mut brief = format!("この Epic は{from}した後、やり直しになりました。");
        if let Some(f) = &failure {
            brief.push_str(&format!("\n{from}の理由: {f}"));
        }
        if !reason.is_empty() {
            brief.push_str(&format!("\nやり直しの理由と追加の指示: {reason}"));
        }
        self.reset_to_pending(id)?;
        self.conn.execute(
            "UPDATE epics SET retry_brief = ?2 WHERE id = ?1",
            params![id, brief],
        )?;
        let who = who_label(by);
        let mut body = format!("{who}が{from}した Epic をやり直しました。");
        if !reason.is_empty() {
            body.push_str(&format!("理由と追加の指示: {reason}"));
        }
        self.add_message(&by_message(Some(id), by, body, None))?;
        self.get_epic(id)
    }

    /// やり直しの説明を起動時の入力で渡し終えた。
    pub fn clear_retry_brief(&self, id: i64) -> Result<()> {
        self.conn
            .execute("UPDATE epics SET retry_brief = NULL WHERE id = ?1", [id])?;
        Ok(())
    }

    /// 実行基盤ごと止まって Epic Agent が終わった、動いていた Epic を、ccc2 が自動で起こし直す
    /// （docs/ccc2-runtime-missed.md 6 章）。待機に戻し、自動で起こし直した回数を 1 つ増やし、
    /// 起こし直した Epic Agent に止まった箇所を調べさせる説明（`retry_brief`）を残す。
    /// 起動は ccc2 の見張りが、同時に動かせる数と優先度を守って行う（溢れたら待機のまま待つ）。
    /// Task・完了条件・成果の積み上げはそのまま（終わった Epic のやり直しとは違い、続きから動かす）。
    /// 起こし直せないとき（`auto_resume_blocker`）はエラーで理由を返し、何も変えない。
    pub fn auto_resume_epic(&self, id: i64, why: &str) -> Result<Epic> {
        let e = self.get_epic(id)?;
        if let Some(no) = auto_resume_blocker(&e) {
            return Err(Error::Invalid(no));
        }
        let brief = format!(
            "この Epic は、実行基盤ごと止まったため（{why}）、ccc2 が自動で起こし直しました（自動の起こし直しは 1 回だけ）。"
        );
        self.conn.execute(
            "UPDATE epics SET state = 'pending', agent = NULL, auto_resumed = auto_resumed + 1,
                    retry_brief = ?2, updated_at = ?3
             WHERE id = ?1",
            params![id, brief, now_ms()],
        )?;
        self.get_epic(id)
    }

    /// 確認待ち（完了を報告した）の Epic を作業に戻す（指示・レビューの結果・PR の変化を届けるとき）。
    /// Epic Agent が動いていれば実行中に、実行基盤ごと止まって Epic Agent がいない（名前を外した）なら待機に戻し、
    /// ccc2 が同じ会話で起こし直す（届けるものは送信待ちに残り、起こし直した後に届く。docs/ccc2-runtime-missed.md 6 章）。
    /// 確認待ちでなければ何もしない。
    pub fn resume_reported(&self, id: i64) -> Result<()> {
        resume_reported_sql(&self.conn, id)
    }

    /// 依存がすべて完了している待機中の Epic（優先度の高い順、同じなら番号順）。
    pub fn ready_epics(&self) -> Result<Vec<Epic>> {
        let all = self.list_epics()?;
        let done: std::collections::HashSet<i64> = all
            .iter()
            .filter(|t| t.state == EpicState::Done)
            .map(|t| t.id)
            .collect();
        // レビュー用の Epic は、ccc2 本体が PR を取り込むまで起動しない
        let fetching: std::collections::HashSet<i64> = self
            .pr_review_targets()?
            .into_iter()
            .filter(|t| t.state != pr_review::FetchState::Ready)
            .map(|t| t.epic_id)
            .collect();
        let mut ready: Vec<Epic> = all
            .into_iter()
            .filter(|t| {
                t.state == EpicState::Pending
                    && !fetching.contains(&t.id)
                    && t.depends_on.iter().all(|d| done.contains(d))
            })
            .collect();
        ready.sort_by_key(|t| (t.priority.rank(), t.id));
        Ok(ready)
    }
}

/// 自動の片付けでブランチを消した Epic を、開き直す・やり直すことはできない理由。
/// 終わった Epic を開き直す（完了）・やり直す（失敗・中止）ことができない理由。できるなら None。
/// 開き直し（`reopen_epic`）・やり直し（`retry_epic_by`）と、終わった Epic への入力を断るときの案内
/// （`finished_epic_text`）で同じ判断を使う。
pub(crate) fn restart_blocker(e: &Epic) -> Option<String> {
    let what = if e.state == EpicState::Done {
        "開き直せません"
    } else {
        "やり直せません"
    };
    if let Some(head) = &e.branch_removed {
        return Some(removed_branch_text(e, head, what));
    }
    if e.state == EpicState::Done {
        return None;
    }
    if let Some(w) = e.workdir.as_deref()
        && (e.worktree_done || !Path::new(w).is_dir())
    {
        return Some(format!(
            "Epic #{} の worktree（{w}）は片付けられているため、やり直せません（途中の成果はブランチ {} に残っています。続けるなら、それを base にした新しい Epic を作ってください）",
            e.id,
            e.branch.as_deref().unwrap_or("-")
        ));
    }
    if e.workdir.is_none() && !Path::new(&e.cwd).is_dir() {
        return Some(format!(
            "Epic #{} の作業ディレクトリ（{}）が無いため、やり直せません",
            e.id, e.cwd
        ));
    }
    None
}

/// `Board::resume_reported` の中身（取引の中からも使う）。
pub(crate) fn resume_reported_sql(conn: &rusqlite::Connection, id: i64) -> Result<()> {
    conn.execute(
        "UPDATE epics SET state = CASE WHEN agent IS NULL THEN 'pending' ELSE 'running' END, updated_at = ?2
         WHERE id = ?1 AND state = 'reported'",
        params![id, now_ms()],
    )?;
    Ok(())
}

/// 自動で起こし直せる回数（Epic ごと。人間がやり直し・開き直しをすると 0 に戻る）。2 回目に止まったときは、今までどおり失敗にする
/// （エージェント自身の不具合で落ちたものを起こし直し続けないため）。
pub const AUTO_RESUME_LIMIT: i64 = 1;

/// 実行基盤ごと止まった Epic を、自動で起こし直せない理由。起こし直せるなら None。
/// 起こし直すのは、動いていた（実行中・要判断の）Epic で、まだ上限まで起こし直しておらず、
/// 作業ディレクトリ（worktree）が残っているものだけ（`restart_blocker` と同じ判断）。
pub fn auto_resume_blocker(e: &Epic) -> Option<String> {
    if !matches!(e.state, EpicState::Running | EpicState::NeedsDecision) {
        return Some(format!(
            "Epic #{} は{}のため、自動では起こし直しません",
            e.id,
            e.state.label()
        ));
    }
    if e.auto_resumed >= AUTO_RESUME_LIMIT {
        return Some(format!(
            "Epic #{} は自動で起こし直すのが {} 回目になるため、自動では起こし直しません（自動の起こし直しは {AUTO_RESUME_LIMIT} 回だけ）",
            e.id,
            e.auto_resumed + 1
        ));
    }
    restart_blocker(e)
}

/// 終わった Epic（完了・失敗・中止）に入力を送ろうとしたときに返す文。開き直し・やり直しができるかを添える。
pub fn finished_epic_text(e: &Epic) -> String {
    let head = format!(
        "Epic #{} は{}で、Epic Agent は動いていないため、入力は送信待ちに入れず、やり取りの記録にだけ残しました。",
        e.id,
        e.state.label()
    );
    let tail = match restart_blocker(e) {
        Some(why) => why,
        None if e.state == EpicState::Done => {
            "続けるなら Epic を開き直してください（画面の「開き直す」・epic_reopen）。開き直した後に、もう一度送ってください".into()
        }
        None => {
            "続けるなら Epic をやり直してください（画面の「やり直す」・epic_retry）。やり直した後に、もう一度送ってください".into()
        }
    };
    format!("{head}{tail}")
}

fn removed_branch_text(e: &Epic, head: &str, what: &str) -> String {
    let branch = e.branch.as_deref().unwrap_or("-");
    format!(
        "Epic #{} のブランチ {branch} と worktree は、取り込みが済んだ後に自動で片付けたため、{what}（消したときの先頭は {head}）。続けるなら新しい Epic を作ってください。前の成果が要るなら、本体のリポジトリで `git branch {branch} {head}` で戻してから、それを base にします",
        e.id
    )
}

/// ブランチの名前として使えないなら、その理由（git の決まりのうち、よく当たるもの）。
pub fn bad_branch_name(b: &str) -> Option<&'static str> {
    if b.is_empty() {
        return None; // 指定なし
    }
    if b.chars()
        .any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c))
    {
        return Some("空白や ~ ^ : ? * [ \\ は使えません");
    }
    if b.starts_with('-') || b.starts_with('/') || b.ends_with('/') || b.ends_with('.') {
        return Some("- や / で始まる・/ や . で終わる名前は使えません");
    }
    if b.contains("..")
        || b.contains("//")
        || b.contains("@{")
        || b.ends_with(".lock")
        || b == "HEAD"
    {
        return Some("git のブランチの名前の決まりに合いません");
    }
    None
}
