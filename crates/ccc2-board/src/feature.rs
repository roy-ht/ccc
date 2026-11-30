//! 幹とフィーチャーブランチ（specs/ccc2/feature-branches.md）。
//!
//! git は読まない（ブランチを作る・載せ替えるのは ccc2 本体）。ここでは記録と、
//! Epic をどこに当ててよいか（凍結・幹への直接のマージ）の判定だけを行う。

use super::*;

impl Board {
    /// 幹かフィーチャーブランチを記録する（同じリポジトリ・名前があれば、それを返す）。
    pub fn add_feature(&self, f: &NewFeature) -> Result<Feature> {
        let name = f.name.trim();
        if let Some(why) = bad_branch_name(name) {
            return Err(Error::Invalid(format!(
                "ブランチの名前「{name}」は使えません（{why}）"
            )));
        }
        if let Some(found) = self.find_feature(&f.repo, name)? {
            return Ok(found);
        }
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO features (project_id, repo, name, kind, parent_id, fork_rev, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![
                f.project_id,
                f.repo,
                name,
                f.kind.unwrap_or(FeatureKind::Feature).as_str(),
                f.parent_id,
                f.fork_rev,
                f.state.unwrap_or(FeatureState::Open).as_str(),
                now
            ],
        )?;
        self.get_feature(self.conn.last_insert_rowid())
    }

    pub fn get_feature(&self, id: i64) -> Result<Feature> {
        query_one(
            &self.conn,
            &format!("SELECT {} FROM features WHERE id = ?1", Feature::COLUMNS),
            [id],
            Feature::from_row,
            || format!("feature #{id}"),
        )
    }

    pub fn list_features(&self) -> Result<Vec<Feature>> {
        query_list(
            &self.conn,
            &format!("SELECT {} FROM features ORDER BY id", Feature::COLUMNS),
            [],
            Feature::from_row,
        )
    }

    /// リポジトリと名前で探す。
    pub fn find_feature(&self, repo: &str, name: &str) -> Result<Option<Feature>> {
        Ok(self
            .list_features()?
            .into_iter()
            .find(|f| f.repo == repo && f.name == name))
    }

    /// Project の幹とフィーチャーブランチ（作った順）。
    pub fn project_features(&self, project_id: i64) -> Result<Vec<Feature>> {
        Ok(self
            .list_features()?
            .into_iter()
            .filter(|f| f.project_id == Some(project_id))
            .collect())
    }

    /// Project の中で名前から探す。
    pub fn project_feature(&self, project_id: i64, name: &str) -> Result<Option<Feature>> {
        Ok(self
            .project_features(project_id)?
            .into_iter()
            .find(|f| f.name == name))
    }

    /// 状態を変える（レビュー待ちにするときは PR の時点、マージ済みにするときはマージの時点も記録する）。
    pub fn set_feature_state(&self, id: i64, state: FeatureState, rev: Option<&str>) -> Result<()> {
        let f = self.get_feature(id)?;
        if f.is_trunk() {
            return Err(Error::Invalid(format!(
                "{} は幹なので、状態を変えられません",
                f.name
            )));
        }
        let (pr_rev, merged_rev) = match state {
            FeatureState::InReview => (rev, f.merged_rev.as_deref()),
            FeatureState::Merged => (f.pr_rev.as_deref(), rev),
            _ => (f.pr_rev.as_deref(), f.merged_rev.as_deref()),
        };
        self.conn.execute(
            "UPDATE features SET state = ?2, pr_rev = ?3, merged_rev = ?4, merged_hint = CASE WHEN ?2 = 'in_review' THEN merged_hint ELSE NULL END,
                    updated_at = ?5 WHERE id = ?1",
            params![id, state.as_str(), pr_rev, merged_rev, now_ms()],
        )?;
        Ok(())
    }

    /// PR の URL・番号を記録する（None の欄は変えない）。
    pub fn set_feature_pr(&self, id: i64, url: Option<&str>, number: Option<i64>) -> Result<()> {
        self.conn.execute(
            "UPDATE features SET pr_url = COALESCE(?2, pr_url), pr_number = COALESCE(?3, pr_number), updated_at = ?4 WHERE id = ?1",
            params![id, url.map(str::trim).filter(|u| !u.is_empty()), number, now_ms()],
        )?;
        Ok(())
    }

    /// 分岐元と分岐の時点を変える（載せ替えた後）。
    pub fn set_feature_fork(&self, id: i64, parent_id: Option<i64>, fork_rev: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE features SET parent_id = ?2, fork_rev = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, parent_id, fork_rev, now_ms()],
        )?;
        Ok(())
    }

    /// 記録の名前を変える（削除で手元のブランチを canceled/… に付け替えたとき・戻したとき）。
    /// `canceled_from` は削除したときの元の名前（戻したら None）。
    pub fn rename_feature(&self, id: i64, name: &str, canceled_from: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE features SET name = ?2, canceled_from = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, name, canceled_from, now_ms()],
        )?;
        Ok(())
    }

    /// 種類を変える（共有の印に合わせて、古い幹の記録をフィーチャーブランチにする・幹にするとき）。
    /// 幹にするときは分岐元を外す。
    pub fn set_feature_kind(&self, id: i64, kind: FeatureKind) -> Result<()> {
        self.conn.execute(
            "UPDATE features SET kind = ?2, parent_id = CASE WHEN ?2 = 'trunk' THEN NULL ELSE parent_id END,
                    state = CASE WHEN ?2 = 'trunk' THEN 'open' ELSE state END, updated_at = ?3 WHERE id = ?1",
            params![id, kind.as_str(), now_ms()],
        )?;
        Ok(())
    }

    /// 状態をそのまま書く（共有の印に合わせるとき。幹でも断らず、PR・マージの時点は変えない）。
    pub fn set_feature_state_raw(&self, id: i64, state: FeatureState) -> Result<()> {
        self.conn.execute(
            "UPDATE features SET state = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, state.as_str(), now_ms()],
        )?;
        Ok(())
    }

    /// PR の番号をそのまま書く（None なら消す。共有の印に合わせるとき）。
    pub fn set_feature_pr_number(&self, id: i64, number: Option<i64>) -> Result<()> {
        self.conn.execute(
            "UPDATE features SET pr_number = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, number, now_ms()],
        )?;
        Ok(())
    }

    /// 記録を消す（登録を外す。git に無いブランチだけ。子の付け替えは呼ぶ側が先に行う）。
    pub fn delete_feature(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM features WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// 載せ替えの衝突の印を付ける・消す。
    pub fn set_feature_conflict(&self, id: i64, conflict: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE features SET conflict = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, conflict, now_ms()],
        )?;
        Ok(())
    }

    /// 「マージされたようです」と知らせた先頭を覚える。
    pub fn set_feature_merged_hint(&self, id: i64, rev: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE features SET merged_hint = ?2 WHERE id = ?1",
            params![id, rev],
        )?;
        Ok(())
    }

    /// Project の幹・直接のマージ・PR のマージの方式・マージの前のテストを変える。
    pub fn set_project_branching(
        &self,
        project_id: i64,
        trunk: Option<&str>,
        trunk_merge: bool,
        method: PrMergeMethod,
        merge_test: &str,
    ) -> Result<()> {
        let trunk = trunk.map(str::trim).filter(|t| !t.is_empty());
        if let Some(t) = trunk
            && let Some(why) = bad_branch_name(t)
        {
            return Err(Error::Invalid(format!("幹「{t}」は使えません（{why}）")));
        }
        self.conn.execute(
            "UPDATE projects SET trunk = ?2, trunk_merge = ?3, pr_merge_method = ?4, merge_test = ?5, updated_at = ?6 WHERE id = ?1",
            params![
                project_id,
                trunk,
                trunk_merge as i64,
                method.as_str(),
                merge_test.trim(),
                now_ms()
            ],
        )?;
        Ok(())
    }

    /// Epic の当て先を決める（作るとき・当て先を変えるとき）。決まった名前を返す（None は ccc2 が後で決める）。
    /// - 指定が無ければ決めない（ccc2 が本体の今のブランチにする。対象ブランチは Main session が毎回決める）
    /// - 幹への直接のマージを許さない Project で、幹に当てる（または当て先が決まらない）なら断る
    /// - レビュー待ち（凍結中）のブランチは、レビュー対応（`review_fix`）のときだけ
    /// - マージ済み・取り下げのブランチには当てない
    pub fn epic_target(
        &self,
        project_id: Option<i64>,
        name: Option<&str>,
        review_fix: bool,
    ) -> Result<Option<String>> {
        let Some(pid) = project_id else {
            return Ok(name.map(str::to_string));
        };
        let p = self.get_project(pid)?;
        let name = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string);
        let open_list = || -> Result<String> {
            let v: Vec<String> = self
                .project_features(pid)?
                .into_iter()
                .filter(|f| !f.is_trunk() && f.state == FeatureState::Open)
                .map(|f| f.name)
                .collect();
            Ok(if v.is_empty() {
                "（作業中のフィーチャーブランチはありません）".into()
            } else {
                v.join("・")
            })
        };
        let Some(name) = name else {
            if !p.trunk_merge && p.trunk.is_some() {
                return Err(Error::Invalid(format!(
                    "Project {} は default ブランチへの直接のマージを許していないので、対象ブランチ（feature）にフィーチャーブランチを指定してください（作業中: {}）。分からなければ人間に聞き、無ければ feature_create で作ってください",
                    p.name,
                    open_list()?
                )));
            }
            if review_fix {
                return Err(Error::Invalid(
                    "review_fix は、当て先にレビュー待ちのフィーチャーブランチを選んだときだけ使えます".into(),
                ));
            }
            return Ok(None);
        };
        let is_trunk = p.trunk.as_deref() == Some(name.as_str())
            || self
                .project_feature(pid, &name)?
                .is_some_and(|f| f.is_trunk());
        if is_trunk && !p.trunk_merge {
            return Err(Error::Invalid(format!(
                "Project {} は default ブランチ {name} への直接のマージを許していません。対象ブランチにフィーチャーブランチを指定してください（作業中: {}）。分からなければ人間に聞き、無ければ feature_create で作ってください",
                p.name,
                open_list()?
            )));
        }
        match self.project_feature(pid, &name)? {
            Some(f) if f.state == FeatureState::InReview && !review_fix => {
                Err(Error::Invalid(format!(
                    "{name} はレビュー待ち（凍結中）です。新しい作業は、子のフィーチャーブランチを作って（feature_create(parent={name})）そこに当ててください。レビューの指摘を直す Epic だけ review_fix=true で当てられます"
                )))
            }
            Some(f) if f.state.is_finished() => Err(Error::Invalid(format!(
                "{name} は{}なので、Epic を当てられません",
                f.state.label()
            ))),
            Some(f) if review_fix && f.state != FeatureState::InReview => Err(Error::Invalid(
                format!("{name} はレビュー待ちではないので、review_fix は要りません"),
            )),
            None if review_fix => Err(Error::Invalid(format!(
                "{name} はまだ管理しているフィーチャーブランチではないので、review_fix は使えません"
            ))),
            _ => Ok(Some(name)),
        }
    }

    /// Epic の当て先を変える（まだ worktree を作っていない Epic だけ）。
    pub fn set_epic_target(&self, id: i64, name: Option<&str>, review_fix: bool) -> Result<Epic> {
        let e = self.get_epic(id)?;
        if e.workdir.is_some() {
            return Err(Error::Invalid(format!(
                "Epic #{id} はもう worktree で動いているので、当て先を変えられません"
            )));
        }
        let target = self.epic_target(e.project_id, name, review_fix)?;
        self.conn.execute(
            "UPDATE epics SET base_branch = ?2, review_fix = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, target, review_fix as i64, now_ms()],
        )?;
        self.get_epic(id)
    }

    /// 閉じても自動でマージしない印を変える。
    pub fn set_epic_hold(&self, id: i64, hold: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE epics SET hold = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, hold as i64, now_ms()],
        )?;
        Ok(())
    }

    /// そのブランチに当たっている、終わっていない Epic と片付いていない Change（同じ Project のものだけ）。
    pub fn feature_targets(&self, f: &Feature) -> Result<(Vec<Epic>, Vec<Change>)> {
        let all = self.list_epics()?;
        let changes = self
            .list_changes()?
            .into_iter()
            .filter(|c| f.targeted_by_change(c, &all))
            .collect();
        let epics = all.into_iter().filter(|e| f.targeted_by_epic(e)).collect();
        Ok((epics, changes))
    }

    /// 当て先が変わった（マージされたブランチ `from` の後継 `to` へ付け替えた）Epic と Change の基準のブランチを書き換える。
    /// `from` に当たっている（同じ Project の）終わっていない Epic と、片付いていない Change だけ。
    /// 書き換えた Epic と Change の番号を返す。
    pub fn retarget(&self, from: &Feature, to: &str) -> Result<(Vec<i64>, Vec<i64>)> {
        let (epics, changes) = self.feature_targets(from)?;
        let epics: Vec<i64> = epics.into_iter().map(|e| e.id).collect();
        let changes: Vec<i64> = changes.into_iter().map(|c| c.id).collect();
        let tx = self.tx()?;
        for id in &epics {
            tx.execute(
                "UPDATE epics SET base_branch = ?2, review_fix = 0 WHERE id = ?1",
                params![id, to],
            )?;
        }
        for id in &changes {
            tx.execute(
                "UPDATE changes SET base_branch = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, to, now_ms()],
            )?;
        }
        tx.commit()?;
        Ok((epics, changes))
    }
}
