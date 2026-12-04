//! 他の人の PR のレビュー用の Epic の、ccc2 本体の側（specs/ccc2/github-pr-review-others.md）。
//!
//! - 取り込み: 取り込み待ちの Epic の PR を読み、先頭と base を `refs/ccc/pr/<番号>/{head,base}` に fetch する
//! - 取り込み直し: 下書きの段階（送る直前を含む）で PR の先頭が進んだら、取り込み直して worktree を進め、
//!   下書きを見直し待ちに戻して Epic Agent に知らせる（3.1 章）
//! - 送信: 画面で人間が承認したレビュー（`github.review_send:`）だけを、1 つのレビューとして送る

use super::*;
use ccc2_board::pr_review::pr_ref;
use ccc2_github::api::{ReviewCommentOut, ReviewOut};
use ccc2_github::push::FetchSpec;

impl Hub {
    /// 1 秒ごとに呼ぶ（tick から）。
    pub(super) fn process_reviews(&mut self, now: i64) {
        let Ok(targets) = self.board.pr_review_targets() else {
            return;
        };
        // 承認された送信（先に処理する。送る直前の確かめで取り込み直しに入ることがある）
        let sends = self.board.take_review_send_requests().unwrap_or_default();
        for (epic_id, req) in sends {
            self.send_review(epic_id, &req, now);
        }
        for t in targets {
            let Ok(epic) = self.board.get_epic(t.epic_id) else {
                continue;
            };
            match t.state {
                FetchState::Pending if !epic.state.is_finished() => self.first_fetch(&t, now),
                FetchState::Ready if !epic.state.is_finished() => self.watch_head(&t, now),
                _ => {}
            }
        }
    }

    /// Project の設定・リポジトリ・取り方をそろえる。
    fn review_place(&self, t: &PrReviewTarget) -> Result<(Project, GithubSettings, Repo), String> {
        let p = self
            .board
            .get_project(t.project_id)
            .map_err(|e| e.to_string())?;
        let g = self.board.project_github(p.id).map_err(|e| e.to_string())?;
        if !g.review_prs_on() {
            return Err(format!(
                "Project {} は GitHub 連携の「他の人の PR のレビュー」を入れていません（人間が画面の Project の編集で入れます）",
                p.name
            ));
        }
        let repo = self.repo_of(&p, &g)?;
        Ok((p, g, repo))
    }

    /// PR を読み、先頭と base を取り込んで中身を返す（Task Board にはまだ書かない）。
    fn fetch_pr(
        &mut self,
        t: &PrReviewTarget,
        p: &Project,
        g: &GithubSettings,
        repo: &Repo,
        now: i64,
    ) -> Result<PrInfoData, String> {
        let n = t.number;
        let (info, _) = self
            .with_api(g, now, |api| api.pull(repo, n))
            .map_err(|e| format!("PR #{n} を読めません: {e}"))?;
        if info.state != "open" {
            return Err(format!(
                "PR #{n} は{}です",
                if info.merged {
                    "マージ済み"
                } else {
                    "閉じられています"
                }
            ));
        }
        let local = ccc2_mcp::features::project_repo(p)?;
        let spec = FetchSpec {
            dir: local.root.clone(),
            url: repo.https_url(),
            refspecs: vec![
                format!("+refs/pull/{n}/head:{}", pr_ref(n, "head")),
                format!("+refs/heads/{}:{}", info.base_ref, pr_ref(n, "base")),
            ],
        };
        self.with_token(g, now, |tok, pusher| pusher.fetch(tok, &spec))?;
        let head = local
            .try_rev(&pr_ref(n, "head"))
            .ok_or_else(|| format!("取り込んだ {} がありません", pr_ref(n, "head")))?;
        let base = local
            .try_rev(&pr_ref(n, "base"))
            .ok_or_else(|| format!("取り込んだ {} がありません", pr_ref(n, "base")))?;
        let merge_base = local
            .merge_base(&base, &head)
            .map_err(|e| format!("差分の起点（merge-base）が分かりません: {e}"))?;
        // ほかの人のレビューと会話欄（読めなくても取り込みは続ける）
        let reviews = self
            .with_api(g, now, |api| api.reviews(repo, n))
            .map(|(v, _)| {
                serde_json::Value::Array(
                    v.iter()
                        .filter(|r| r.state != "PENDING")
                        .map(|r| serde_json::json!({"author": r.author, "state": r.state, "body": r.body}))
                        .collect(),
                )
            })
            .unwrap_or_default();
        let comments = self
            .with_api(g, now, |api| api.issue_comments(repo, n))
            .map(|(v, _)| {
                serde_json::Value::Array(
                    v.iter()
                        .map(|c| serde_json::json!({"author": c.author, "body": c.body}))
                        .collect(),
                )
            })
            .unwrap_or_default();
        Ok(PrInfoData {
            repo: repo.slug(),
            title: info.title,
            body: info.body,
            author: info.author,
            url: info.url,
            state: info.state,
            draft: info.draft,
            base_ref: info.base_ref,
            base_sha: base,
            // fetch の間に進んでいれば、取り込んだもの（手元にあるもの）を正とする
            head_sha: head,
            head_label: info.head_label,
            merge_base,
            reviews,
            comments,
            fetched_at: Some(now),
        })
    }

    /// 取り込み待ちの Epic の最初の取り込み。
    fn first_fetch(&mut self, t: &PrReviewTarget, now: i64) {
        let r = self
            .review_place(t)
            .and_then(|(p, g, repo)| self.fetch_pr(t, &p, &g, &repo, now));
        match r {
            Ok(d) => {
                let _ =
                    self.board
                        .set_pr_review_fetch(t.epic_id, FetchState::Ready, Some(&d), None);
                self.post(ccc_msg(
                    Some(t.epic_id),
                    MessageKind::System,
                    format!(
                        "PR #{}「{}」（作者 {}）を取り込みました: 先頭 {}（{}）・差分の起点 {}（{} の merge-base）",
                        t.number,
                        d.title,
                        d.author,
                        short_rev(&d.head_sha),
                        pr_ref(t.number, "head"),
                        short_rev(&d.merge_base),
                        d.base_ref
                    ),
                ));
            }
            Err(e) => {
                let _ =
                    self.board
                        .set_pr_review_fetch(t.epic_id, FetchState::Failed, None, Some(&e));
                let _ = self.board.set_epic_state(t.epic_id, EpicState::Failed);
                self.post(
                    ccc_msg(
                        Some(t.epic_id),
                        MessageKind::Failure,
                        format!("PR #{} を取り込めませんでした: {e}", t.number),
                    )
                    .notify(true),
                );
            }
        }
    }

    /// 下書きの段階の Epic の PR の先頭を、polling の間隔で読む（ETag 付き）。進んでいれば取り込み直す。
    fn watch_head(&mut self, t: &PrReviewTarget, now: i64) {
        let d = self.board.review_draft(t.epic_id).ok();
        if d.as_ref()
            .is_some_and(|d| matches!(d.state, ReviewDraftState::Sent | ReviewDraftState::Dropped))
        {
            return;
        }
        let Ok((_, g, repo)) = self.review_place(t) else {
            return;
        };
        let key = -t.epic_id; // フィーチャーブランチの番号と混ざらないよう負の数で覚える
        let last = self.polled.get(&key).copied().unwrap_or(0);
        if now - last < g.interval() as i64 * 1000 {
            return;
        }
        self.polled.insert(key, now);
        if let Ok((info, _)) = self.with_api(&g, now, |api| api.pull(&repo, t.number))
            && !info.head_sha.is_empty()
            && info.head_sha != t.data.head_sha
        {
            self.refetch(t, &info.head_sha, "PR の先頭が進みました", now);
        }
    }

    /// 先頭が進んだ: 取り込み直し、worktree を進め、下書きを見直し待ちに戻して Epic Agent に知らせる（3.1 章）。
    fn refetch(&mut self, t: &PrReviewTarget, new_head: &str, why: &str, now: i64) {
        let r = self
            .review_place(t)
            .and_then(|(p, g, repo)| self.fetch_pr(t, &p, &g, &repo, now));
        let data = match r {
            Ok(d) => d,
            Err(e) => {
                self.post(
                    ccc_msg(
                        Some(t.epic_id),
                        MessageKind::Failure,
                        format!(
                            "{why}（{} → {}）が、取り込み直せませんでした: {e}",
                            short_rev(&t.data.head_sha),
                            short_rev(new_head)
                        ),
                    )
                    .notify(true),
                );
                return;
            }
        };
        let old = self
            .board
            .review_draft(t.epic_id)
            .ok()
            .and_then(|d| d.reviewed_sha)
            .unwrap_or_else(|| t.data.head_sha.clone());
        let _ = self
            .board
            .set_pr_review_fetch(t.epic_id, FetchState::Ready, Some(&data), None);
        let reason = format!(
            "{why}（{} → {}）。Epic Agent が見直すまで承認できません",
            short_rev(&old),
            short_rev(&data.head_sha)
        );
        let _ = self.board.reopen_review_draft(t.epic_id, &reason);
        // worktree を新しい先頭に進める
        let epic = self.board.get_epic(t.epic_id).ok();
        let moved = match epic.as_ref().and_then(|e| e.workdir.clone()) {
            Some(wd) if std::path::Path::new(&wd).is_dir() => {
                let out = ccc2_stack::local_git(std::path::Path::new(&wd))
                    .args(["checkout", "--detach", "--quiet", &data.head_sha])
                    .output();
                match out {
                    Ok(o) if o.status.success() => Ok(()),
                    Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
                    Err(e) => Err(e.to_string()),
                }
            }
            _ => Err("worktree がありません".into()),
        };
        let head_ref = pr_ref(t.number, "head");
        let wt_text = match &moved {
            Ok(()) => format!(
                "worktree は新しい先頭 {} に進めました",
                short_rev(&data.head_sha)
            ),
            Err(e) => format!(
                "worktree を進められませんでした（{e}）。手元の変更を片付けてから `git checkout --detach {head_ref}` で進めてください"
            ),
        };
        let body = format!(
            "PR #{} の先頭が {} から {} に進んだので取り込み直しました（{head_ref}）。{wt_text}。\
             レビューの下書きは見直し待ちに戻しました（承認済みだったものも送っていません）。",
            t.number,
            short_rev(&old),
            short_rev(&data.head_sha)
        );
        self.post(ccc_msg(Some(t.epic_id), MessageKind::System, body.clone()));
        if let Some(e) = &epic {
            // 確認待ち（完了を報告した）なら作業中に戻す
            if e.state == EpicState::Reported {
                let _ = self.board.set_epic_state(e.id, EpicState::Running);
            }
            let _ = self.board.enqueue(
                &e.agent_name(),
                &format!(
                    "[ccc] {body}\n見直してください: `git diff {old}..{new}` で前に見た先頭からの差分を読み、要るなら動作確認をし直し、\
                     行が動いたコメントの位置を pr_review_comment(id=…) で付け直し、直されて要らなくなったコメントは消し（delete=true）、\
                     新しい指摘を足し、判定の案と動作確認の結果も見直してから、pr_review_summary(changes=前のバージョンからの変化) を呼んでください。\
                     差分の起点は {mb} のままです（{base} の merge-base）。",
                    old = old,
                    new = data.head_sha,
                    mb = data.merge_base,
                    base = data.base_ref
                ),
            );
        }
    }

    /// 承認されたレビューを送る。送る直前に PR の先頭を読み、進んでいれば送らずに取り込み直す。
    fn send_review(&mut self, epic_id: i64, req: &ReviewSendRequest, now: i64) {
        let Ok(Some(t)) = self.board.pr_review_target(epic_id) else {
            return;
        };
        let Ok(d) = self.board.review_draft(epic_id) else {
            return;
        };
        if d.state != ReviewDraftState::Approved {
            return;
        }
        let fail = |hub: &Hub, why: &str| {
            let _ = hub.board.finish_review_send(epic_id, false, why);
            hub.report_review(&t, false, why);
        };
        let (_, g, repo) = match self.review_place(&t) {
            Ok(x) => x,
            Err(e) => return fail(self, &e),
        };
        let Some(event) = d.event else {
            return fail(self, "判定がありません");
        };
        let info = match self.with_api(&g, now, |api| api.pull(&repo, t.number)) {
            Ok((i, _)) => i,
            Err(e) => return fail(self, &format!("PR を読めません: {e}")),
        };
        if info.head_sha != req.sha || d.reviewed_sha.as_deref() != Some(req.sha.as_str()) {
            let finished = self
                .board
                .get_epic(epic_id)
                .is_ok_and(|e| e.state.is_finished());
            if finished {
                return fail(
                    self,
                    &format!(
                        "送る直前に PR の先頭が {} から {} に進んでいたので送っていません。Epic は閉じているので、開き直すと取り込み直して見直します",
                        short_rev(&req.sha),
                        short_rev(&info.head_sha)
                    ),
                );
            }
            self.refetch(
                &t,
                &info.head_sha,
                "送る直前に PR の先頭が進んでいたので送っていません",
                now,
            );
            self.report_review(
                &t,
                false,
                &format!(
                    "送る直前に PR の先頭が {} から {} に進んでいたので送らず、取り込み直して Epic Agent に見直しを頼みました。見直した下書きをもう一度承認してください",
                    short_rev(&req.sha),
                    short_rev(&info.head_sha)
                ),
            );
            return;
        }
        let comments: Vec<ReviewCommentOut> = self
            .board
            .review_comments(epic_id)
            .unwrap_or_default()
            .into_iter()
            .map(|c| ReviewCommentOut {
                path: c.path,
                line: c.line,
                side: c.side.as_str().into(),
                start_line: c.start_line,
                body: c.body,
            })
            .collect();
        let out = ReviewOut {
            commit_id: req.sha.clone(),
            body: d.send_body(),
            event: event.api().into(),
            comments,
        };
        let n = out.comments.len();
        match self.with_api(&g, now, |api| api.submit_review(&repo, t.number, &out)) {
            Ok(c) => {
                let text = format!(
                    "PR #{} にレビュー（{}・行ごとのコメント {n} 件・先頭 {}）を送りました {}",
                    t.number,
                    event.label(),
                    short_rev(&req.sha),
                    c.url
                );
                let _ = self.board.finish_review_send(epic_id, true, &text);
                self.report_review(&t, true, &text);
            }
            Err(e) => {
                let hint = match &e {
                    ApiError::Rejected { status: 422, .. } if event != ReviewEvent::Comment => {
                        "。自分の PR には Approve・Request changes を送れません。判定を Comment に変えて承認し直してください"
                    }
                    ApiError::Rejected { status: 422, .. } => {
                        "。行のコメントが差分の外にあると断られます。位置を直して承認し直してください"
                    }
                    _ => "",
                };
                fail(self, &format!("レビューを送れませんでした: {e}{hint}"));
            }
        }
    }

    /// 送った結果を Main session と Epic に残す。
    fn report_review(&self, t: &PrReviewTarget, ok: bool, text: &str) {
        let kind = if ok {
            MessageKind::System
        } else {
            MessageKind::Failure
        };
        let body = format!("GitHub（Epic #{}）: {text}", t.epic_id);
        self.post(ccc_msg(None, kind, body.clone()).notify(true));
        self.post(ccc_msg(Some(t.epic_id), kind, body));
    }
}
