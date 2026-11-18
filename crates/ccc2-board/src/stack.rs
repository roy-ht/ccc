//! 変更スタック（Change と Bundle）。

use super::*;

/// 統合ツリーの作り直しの頼み（`meta` のキー。後ろにリポジトリの場所が付く）。
const STACK_REBUILD: &str = "stack.rebuild:";

impl Board {
    pub fn add_change(&self, c: &NewChange) -> Result<Change> {
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO changes (epic_id, repo, branch, base_rev, head_rev, change_id, title, state, created_at, updated_at, base_branch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'stacked', ?8, ?8, ?9)
             ON CONFLICT(change_id) DO UPDATE SET head_rev = ?5, base_rev = ?4, branch = ?3, updated_at = ?8",
            params![c.epic_id, c.repo, c.branch, c.base_rev, c.head_rev, c.change_id, c.title, now, c.base_branch],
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
    /// - 取り下げられるのは積み上げ中の Change だけ（取り込み済み・取り下げ済み・PR 用ブランチを作った Change は拒む）
    /// - 承認済みの Bundle（PR 用ブランチ・マージを作っている最中）に入っているものは拒む
    /// - 提案中・失敗の Bundle からは外す（空になった Bundle は却下にする）
    /// - 競合の解消の Epic が進めている Change は拒む（先にその Epic を中止する）
    ///
    /// 取り下げの記録を Change の Epic のやり取りに残し、統合ツリーの作り直しを頼む（`take_stack_rebuilds`）。
    /// `by` は `human`（画面）か `main`（Main session）。人間が取り下げたときは Main session に知らせる。
    pub fn drop_change(&self, id: i64, reason: &str, by: &str) -> Result<Change> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(Error::Invalid("取り下げる理由を書いてください".into()));
        }
        let c = self.get_change(id)?;
        if c.state != ChangeState::Stacked {
            return Err(Error::Invalid(format!(
                "Change #{id} は{}です（取り下げられるのは積み上げ中の Change だけ）",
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
        let bundles: Vec<Bundle> = self
            .list_bundles()?
            .into_iter()
            .filter(|b| b.change_ids.contains(&id))
            .collect();
        if let Some(b) = bundles
            .iter()
            .find(|b| matches!(b.state, BundleState::Approved | BundleState::Created))
        {
            return Err(Error::Invalid(format!(
                "Change #{id} は Bundle #{}（{}）に入っています",
                b.id,
                b.state.label()
            )));
        }
        let who = who_label(by);
        let tx = self.tx()?;
        let mut removed = Vec::new();
        for b in bundles
            .iter()
            .filter(|b| matches!(b.state, BundleState::Proposed | BundleState::Failed))
        {
            let rest: Vec<i64> = b.change_ids.iter().copied().filter(|x| *x != id).collect();
            if rest.is_empty() {
                tx.execute(
                    "UPDATE bundles SET change_ids = '[]', state = 'rejected', result = ?2, updated_at = ?3 WHERE id = ?1",
                    params![
                        b.id,
                        format!("Change #{id} を取り下げたため、中身が無くなりました"),
                        now_ms()
                    ],
                )?;
                removed.push(format!("Bundle #{}（空になったので却下）", b.id));
            } else {
                tx.execute(
                    "UPDATE bundles SET change_ids = ?2, updated_at = ?3 WHERE id = ?1",
                    params![b.id, serde_json::to_string(&rest).unwrap(), now_ms()],
                )?;
                removed.push(format!("Bundle #{}", b.id));
            }
        }
        tx.execute(
            "UPDATE changes SET state = 'dropped', conflict = NULL, updated_at = ?2 WHERE id = ?1",
            params![id, now_ms()],
        )?;
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, '1') ON CONFLICT(key) DO UPDATE SET value = '1'",
            [format!("{STACK_REBUILD}{}", c.repo)],
        )?;
        tx.commit()?;
        self.add_message(&by_message(
            c.epic_id,
            by,
            format!(
                "{who}が Change #{id}「{}」を取り下げました。理由: {reason}（ブランチ {} は残します）{}",
                c.title,
                c.branch,
                if removed.is_empty() {
                    String::new()
                } else {
                    format!("。{} から外しました", removed.join("・"))
                }
            ),
            Some(format!("change:{id}")),
        ))?;
        self.get_change(id)
    }

    /// 統合ツリーの作り直しを頼まれたリポジトリ（取り下げなど）を受け取り、頼みを消す。
    pub fn take_stack_rebuilds(&self) -> Result<Vec<String>> {
        let keys: Vec<String> = query_list(
            &self.conn,
            "SELECT key FROM meta WHERE key LIKE ?1 ORDER BY key",
            [format!("{STACK_REBUILD}%")],
            |r| r.get(0),
        )?;
        for k in &keys {
            self.conn.execute("DELETE FROM meta WHERE key = ?1", [k])?;
        }
        Ok(keys
            .into_iter()
            .map(|k| k[STACK_REBUILD.len()..].to_string())
            .collect())
    }

    /// Bundle に入れる Change を確かめる（Main session の提案と、人間が画面で作るときで共通）。
    /// - 1 件以上で、同じ Change が重なっていない
    /// - すべて Bundle と同じリポジトリ（Bundle はリポジトリごと）
    /// - 取り込み済み・取り下げた Change を含まない（`ChangeState::unbundlable_reason`）
    /// - すべて同じ基準のブランチの Change（Bundle は 1 つのブランチへ取り込む）
    pub fn check_bundle_changes(&self, repo: &str, ids: &[i64]) -> Result<Vec<Change>> {
        if ids.is_empty() {
            return Err(Error::Invalid(
                "Bundle に入れる Change を選んでください".into(),
            ));
        }
        let mut out: Vec<Change> = Vec::new();
        for id in ids {
            if out.iter().any(|c| c.id == *id) {
                return Err(Error::Invalid(format!("Change #{id} が重なっています")));
            }
            let c = self.get_change(*id)?;
            if c.repo != repo {
                return Err(Error::Invalid(format!(
                    "Change #{id} は別のリポジトリ（{}）の Change です（Bundle はリポジトリごとに作ります）",
                    c.repo
                )));
            }
            if let Some(why) = c.state.unbundlable_reason() {
                return Err(Error::Invalid(format!("Change #{id} は{why}")));
            }
            if let Some(first) = out.first()
                && first.base_branch != c.base_branch
            {
                return Err(Error::Invalid(format!(
                    "Change #{id} の基準のブランチ（{}）が Change #{} のもの（{}）と違います。基準のブランチが違う Change は同じ Bundle に入れられません（基準のブランチごとに Bundle を分けてください）",
                    branch_label(&c.base_branch),
                    first.id,
                    branch_label(&first.base_branch)
                )));
            }
            out.push(c);
        }
        Ok(out)
    }

    pub fn propose_bundle(&self, b: &NewBundle) -> Result<Bundle> {
        self.check_bundle_changes(&b.repo, &b.change_ids)?;
        self.insert_bundle(b, BundleState::Proposed)
    }

    /// 人間が変更スタックの画面で選んだ Change から Bundle を作る。
    /// 画面で作ること自体が人間の判断なので、提案中を経ずに承認済みで作る
    /// （オーケストレーターがすぐに PR 用ブランチを作るか、分岐元へマージする）。
    /// やり取りに人間の判断として残し、Main session に知らせる。
    pub fn create_bundle_by_human(&self, b: &NewBundle) -> Result<Bundle> {
        let title = b.title.trim();
        if title.is_empty() {
            return Err(Error::Invalid("Bundle のタイトルを書いてください".into()));
        }
        self.check_bundle_changes(&b.repo, &b.change_ids)?;
        let bundle = self.insert_bundle(
            &NewBundle {
                title: title.into(),
                auto: false,
                created_by: "human".into(),
                ..b.clone()
            },
            BundleState::Approved,
        )?;
        let ids: Vec<String> = bundle.change_ids.iter().map(|i| format!("#{i}")).collect();
        self.add_message(&NewMessage {
            epic_id: None,
            kind: MessageKind::Judgment,
            author: "human".into(),
            body: format!(
                "人間が画面で Change {} を選んで Bundle #{}「{}」を作り、承認しました（{}）。",
                ids.join("・"),
                bundle.id,
                bundle.title,
                match bundle.mode {
                    BundleMode::Pr => "PR 用ブランチを作る",
                    BundleMode::Merge => "分岐元のブランチへマージする",
                }
            ),
            reference: Some(format!("bundle:{}", bundle.id)),
            notify_main: true,
        })?;
        Ok(bundle)
    }

    fn insert_bundle(&self, b: &NewBundle, state: BundleState) -> Result<Bundle> {
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO bundles (repo, title, note, change_ids, state, auto, created_by, created_at, updated_at, mode)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)",
            params![
                b.repo,
                b.title,
                b.note,
                serde_json::to_string(&b.change_ids).unwrap(),
                state.as_str(),
                b.auto as i64,
                b.created_by,
                now,
                b.mode.as_str()
            ],
        )?;
        self.get_bundle(self.conn.last_insert_rowid())
    }

    pub fn get_bundle(&self, id: i64) -> Result<Bundle> {
        query_one(
            &self.conn,
            &format!("SELECT {} FROM bundles WHERE id = ?1", Bundle::COLUMNS),
            [id],
            Bundle::from_row,
            || format!("bundle #{id}"),
        )
    }

    pub fn list_bundles(&self) -> Result<Vec<Bundle>> {
        query_list(
            &self.conn,
            &format!("SELECT {} FROM bundles ORDER BY id DESC", Bundle::COLUMNS),
            [],
            Bundle::from_row,
        )
    }

    /// 承認したときに行うことを変える（提案中・失敗したものだけ）。
    pub fn set_bundle_mode(&self, id: i64, mode: BundleMode) -> Result<()> {
        let b = self.get_bundle(id)?;
        if !matches!(b.state, BundleState::Proposed | BundleState::Failed) {
            return Err(Error::Invalid(format!(
                "bundle #{id} is already {}",
                b.state.as_str()
            )));
        }
        self.conn.execute(
            "UPDATE bundles SET mode = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, mode.as_str(), now_ms()],
        )?;
        Ok(())
    }

    /// Bundle の状態を変える。作り終えた（ブランチ作成済み・マージ済み）ら、失敗の理由を消す。
    pub fn set_bundle_state(
        &self,
        id: i64,
        state: BundleState,
        branch: Option<&str>,
        note: Option<&str>,
    ) -> Result<()> {
        let done = matches!(state, BundleState::Created | BundleState::Merged);
        self.conn.execute(
            "UPDATE bundles SET state = ?2, branch = COALESCE(?3, branch), result = COALESCE(?4, result),
                    failure = CASE WHEN ?6 THEN NULL ELSE failure END, updated_at = ?5 WHERE id = ?1",
            params![id, state.as_str(), branch, note, now_ms(), done],
        )?;
        Ok(())
    }

    /// Bundle を失敗にし、理由の種類と説明を記録する。
    pub fn fail_bundle(&self, id: i64, failure: BundleFailure, note: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE bundles SET state = 'failed', failure = ?2, result = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, failure.as_str(), note, now_ms()],
        )?;
        Ok(())
    }

    /// 失敗した Bundle を、同じ Bundle のまま再挑戦する（新しい Bundle は作らない）。
    /// - 人間（`by` = `human`）: 画面のボタンを押すこと自体が承認なので、承認済みにする（すぐに作り直す）
    /// - Main session: 承認待ち（提案中）に戻す。人間がもう一度承認してから作り直す
    ///   （`auto` の Bundle は人間の事前の許可があるので、そのまま作り直す）
    ///
    /// 衝突の印が残っている Change を含むときは断る（先に change_resolve で解消する）。
    /// 失敗の理由（`failure`）は前回の理由として残す。やり取りに記録を残す。
    pub fn retry_bundle(&self, id: i64, by: &str) -> Result<Bundle> {
        let b = self.get_bundle(id)?;
        if b.state != BundleState::Failed {
            return Err(Error::Invalid(format!(
                "Bundle #{id} は{}です（再挑戦できるのは失敗した Bundle だけ）",
                b.state.label()
            )));
        }
        if b.change_ids.is_empty() {
            return Err(Error::Invalid(format!(
                "Bundle #{id} には Change がありません"
            )));
        }
        for cid in &b.change_ids {
            let c = self.get_change(*cid)?;
            if c.state == ChangeState::Dropped {
                return Err(Error::Invalid(format!(
                    "Change #{cid} は取り下げられています"
                )));
            }
            if let Some(f) = &c.conflict {
                return Err(Error::Invalid(format!(
                    "Change #{cid}「{}」が衝突したままです（{f}）。先に change_resolve({cid}) で競合を解消してください",
                    c.title
                )));
            }
        }
        let human = by == "human";
        let state = if human {
            BundleState::Approved
        } else {
            BundleState::Proposed
        };
        self.conn.execute(
            "UPDATE bundles SET state = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, state.as_str(), now_ms()],
        )?;
        let why = b
            .failure
            .map(|f| format!("（前回の失敗: {}）", f.label()))
            .unwrap_or_default();
        self.add_message(&NewMessage {
            epic_id: None,
            kind: if human {
                MessageKind::Judgment
            } else {
                MessageKind::System
            },
            author: by.into(),
            body: if human {
                format!("人間が Bundle #{id} の再挑戦を承認しました{why}。同じ Bundle のまま作り直します。")
            } else if b.auto {
                format!("Main session が Bundle #{id} を再挑戦にしました{why}。事前の許可があるため、承認を待たずに作り直します。")
            } else {
                format!("Main session が Bundle #{id} を承認待ちに戻しました（再挑戦）{why}。人間が承認すると作り直します。")
            },
            reference: Some(format!("bundle:{id}")),
            notify_main: false,
        })?;
        self.get_bundle(id)
    }
}

/// 基準のブランチの表示（分からないものは「?」）。
pub fn branch_label(b: &str) -> &str {
    if b.is_empty() { "?" } else { b }
}
