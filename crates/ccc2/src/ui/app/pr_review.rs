//! 他の人の PR のレビュー用の Epic の画面（Epic の詳細の「PR のレビュー」の欄と、Diff の窓を開く・結果を受ける）。
//! specs/ccc2/github-pr-review-others.md 6 章。承認の印を置くのは、ここ（人間の画面の操作）だけ。

use super::*;
use crate::ui::diff_review::{PrAction as Action, PrMode};
use ccc2_board::{FetchState, NewReviewComment, ReviewDraftState, ReviewEvent};

impl BoardApp {
    /// Epic の詳細に出す「PR のレビュー」の欄（レビュー用の Epic だけ）。
    pub(super) fn pr_review_section(&self, t: &Epic, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.board.pr_review_target(t.id).ok().flatten()?;
        let draft = self.board.review_draft(t.id).ok()?;
        let n = self
            .board
            .review_comments(t.id)
            .map(|v| v.len())
            .unwrap_or(0);
        let d = &target.data;
        let id = t.id;
        let stale = draft.reviewed_sha.is_some() && draft.is_stale(&d.head_sha);
        let state = match (target.state, draft.state) {
            (FetchState::Pending, _) => "取り込み待ち".to_string(),
            (FetchState::Failed, _) => format!(
                "取り込めなかった（{}）",
                target.error.as_deref().unwrap_or("")
            ),
            (_, ReviewDraftState::Draft) if stale => "見直し待ち（先頭が進んだ）".into(),
            (_, s) => s.label().to_string(),
        };
        let color = match draft.state {
            ReviewDraftState::Sent => theme::ok(),
            ReviewDraftState::Failed => theme::danger(),
            _ if stale => theme::warn(),
            _ => theme::accent(),
        };
        let url = d.url.clone();
        let mut col = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(color)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(chip(&format!("PR #{}", target.number), color))
                    .child(chip(&state, color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(self.sel_text(&d.title)),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(self.sel_text(format!(
                    "作者 {}・{} ← 先頭 {}・判定の案 {}・行ごとのコメント {n} 件{}",
                    d.author,
                    d.base_ref,
                    short_rev(&d.head_sha),
                    draft.event.map(|e| e.label()).unwrap_or("（未定）"),
                    draft
                        .revisions
                        .last()
                        .map(|r| format!("・バージョン {}（{}）", r.n, short_rev(&r.sha)))
                        .unwrap_or_default()
                ))),
            );
        if let Some(r) = &draft.result {
            col = col.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(self.sel_text(r)),
            );
        }
        let mut row = div().flex().gap_2();
        if target.state == FetchState::Ready || target.state == FetchState::Cleaned {
            row = row.child(button(
                "pr-review-open",
                "Diff のウィンドウで開く",
                theme::accent(),
                cx.listener(move |this, _, _, cx| this.open_pr_review(id, cx)),
            ));
        }
        if !url.is_empty() {
            row = row.child(button(
                "pr-review-gh",
                "GitHub で開く",
                theme::dim(),
                move |_, _, cx| cx.open_url(&url),
            ));
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(self.sel_title("PR のレビュー"))
                .child(col.child(row))
                .into_any_element(),
        )
    }

    /// Diff の窓を PR のレビューの形で開く。
    pub(super) fn open_pr_review(&mut self, epic_id: i64, cx: &mut Context<Self>) {
        let Ok(Some(t)) = self.board.pr_review_target(epic_id) else {
            self.flash(format!(
                "Epic #{epic_id} はレビュー用の Epic ではありません"
            ));
            return;
        };
        let Some(e) = self.epic(epic_id).cloned() else {
            return;
        };
        let Ok(p) = self.board.get_project(t.project_id) else {
            return;
        };
        let (Ok(draft), Ok(comments)) = (
            self.board.review_draft(epic_id),
            self.board.review_comments(epic_id),
        ) else {
            return;
        };
        let d = &t.data;
        // git を動かす場所（worktree があればそこ、無ければ Project のリポジトリ。ref はリポジトリに共通）
        let dir = e
            .workdir
            .clone()
            .filter(|w| std::path::Path::new(w).is_dir())
            .unwrap_or_else(|| p.dir.clone());
        let files: Vec<String> = ccc2_stack::local_git(std::path::Path::new(&dir))
            .args([
                "diff",
                "--name-only",
                "--no-renames",
                &d.merge_base,
                &d.head_sha,
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let prev = draft.previous_sha(&d.head_sha).map(str::to_string);
        let now = ccc2_board::now_ms();
        // Diff の窓は Review の形で範囲を受け取る（起点 = merge-base、先 = 先頭、前の版の先頭を「範囲を絞る前」に）
        let review = Review {
            id: epic_id,
            epic_id,
            task_seq: 0,
            kind: ccc2_board::ReviewKind::Diff,
            url: None,
            files,
            note: if draft.verification.is_empty() {
                "（Epic Agent はまだ動作確認の結果を書いていません）".into()
            } else {
                draft.verification.clone()
            },
            state: ccc2_board::ReviewState::Requested,
            response: String::new(),
            responded_by: None,
            created_by: e.agent_name(),
            created_at: now,
            updated_at: now,
            base: Some(d.merge_base.clone()),
            head: Some(d.head_sha.clone()),
            line_comments: vec![],
            base_note: Some(format!("{} との merge-base", d.base_ref)),
            head_note: Some("PR の先頭".into()),
            fork_base: prev.filter(|s| s != &d.merge_base),
        };
        crate::ui::diff_review::open(
            crate::ui::diff_review::Target {
                review,
                account: self.account.id.clone(),
                workdir: dir,
                task: format!("Epic #{epic_id}"),
                pr: Some(PrMode {
                    epic_id,
                    number: t.number,
                    title: d.title.clone(),
                    author: d.author.clone(),
                    url: d.url.clone(),
                    base_ref: d.base_ref.clone(),
                    head_sha: d.head_sha.clone(),
                    merge_base: d.merge_base.clone(),
                    draft,
                    comments,
                }),
            },
            self.account.color,
            cx,
        );
    }

    /// Diff の窓（PR のレビューの形）の操作を Task Board に書く。承認の印はここでだけ置く。
    #[allow(clippy::too_many_arguments)]
    pub fn pr_review_action(
        &mut self,
        epic_id: i64,
        action: &Action,
        body: &str,
        event: Option<ReviewEvent>,
        append: bool,
        comments: &[NewReviewComment],
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let b = &self.board;
        let number = b
            .pr_review_target(epic_id)
            .map_err(|e| e.to_string())?
            .map(|t| t.number)
            .ok_or("レビュー用の Epic ではありません")?;
        let res = (|| -> Result<String, String> {
            if *action == Action::Drop {
                b.drop_review_draft(epic_id).map_err(|e| e.to_string())?;
                return Ok(format!("PR #{number} のレビューは送らないことにしました"));
            }
            b.replace_review_draft(epic_id, body, event, append, comments)
                .map_err(|e| e.to_string())?;
            match action {
                Action::Save => Ok("下書きを保存しました".into()),
                Action::Approve => {
                    b.approve_review_draft(epic_id).map_err(|e| e.to_string())?;
                    let _ = b.add_message(&human_msg(
                        Some(epic_id),
                        MessageKind::Judgment,
                        format!("（画面で）PR #{number} のレビューの下書きを承認しました。ccc2 が GitHub に送ります"),
                    ));
                    Ok(format!(
                        "承認しました。ccc2 が PR #{number} にレビューを送ります（結果は Main session とこの Epic に届きます）"
                    ))
                }
                Action::Ask(text) => {
                    let body = format!(
                        "人間が PR #{number} のレビューの下書きの修正を依頼しました: {}",
                        text.trim()
                    );
                    let live = self.epic(epic_id).is_some_and(|e| !e.state.is_finished());
                    if live {
                        let _ = b.enqueue(
                            &format!("epic-{epic_id}"),
                            &format!(
                                "[ccc] {body}。画面で直された下書きを pr_review_draft で読み、pr_review_comment・pr_review_summary で直してください"
                            ),
                        );
                        let _ = b.add_message(&human_msg(
                            Some(epic_id),
                            MessageKind::Instruction,
                            body,
                        ));
                        Ok("Epic Agent に修正を依頼しました（画面の下書きも保存しました）".into())
                    } else {
                        self.tell_main(
                            Some(epic_id),
                            format!("epic:{epic_id}"),
                            &format!(
                                "{body}（Epic は終わっているので、開き直すか指示してください）"
                            ),
                        );
                        Ok("Epic は終わっているので、Main session に伝えました".into())
                    }
                }
                Action::Drop => unreachable!(),
            }
        })();
        if let Ok(m) = &res {
            self.flash(m.clone());
        }
        self.reload();
        cx.notify();
        res
    }
}
