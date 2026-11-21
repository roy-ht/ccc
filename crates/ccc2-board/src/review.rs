//! 人間へのレビュー依頼（specs/ccc2/task-board.md 3.6）。
//!
//! Epic Agent が Task について出し、出している間その Task は「待ち」になる。
//! 人間が画面で（または Main session に伝えて）結果を返すと、Epic Agent に届き、Task は作業中に戻る。

use super::*;
use crate::db::{query_list, query_one};

/// 待ちの理由に書く目印（結果を返したときに、この依頼で待っていたかを見分ける）。
fn wait_reason(id: i64) -> String {
    format!("人間のレビュー待ち（レビュー #{id}）")
}

/// 行ごとのコメントを Epic Agent に渡す文にする（無ければ空。あれば最後に改行を付ける）。
pub fn line_comments_text(lines: &[LineComment]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut s = String::from("行ごとのコメント:\n");
    for l in lines {
        let text = l.text.replace('\n', "\n    ");
        s.push_str(&format!("- {}: {text}\n", l.place()));
    }
    s
}

/// web のレビューで開いてよい URL か（http / https だけ。空白・制御文字は受け付けない）。
pub fn valid_review_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"));
    rest.is_some_and(|r| !r.is_empty() && !r.starts_with('/'))
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

impl Board {
    /// レビューを依頼する。同じ Task のまだ答えていない依頼は取り下げ、Task を待ちにし、Main session に知らせる。
    pub fn request_review(&self, r: &NewReview) -> Result<Review> {
        let task = self.get_task(r.epic_id, r.task_seq)?;
        if task.state.is_closed() {
            return Err(Error::Invalid(format!(
                "Task {} は{}です",
                task.label(),
                task.state.label()
            )));
        }
        if r.note.trim().is_empty() {
            return Err(Error::Invalid(
                "何を・どう見てほしいか（note）を書いてください".into(),
            ));
        }
        let files_of = |r: &NewReview| -> Result<Vec<String>> {
            let files: Vec<String> = r
                .files
                .iter()
                .map(|f| f.trim().to_string())
                .filter(|f| !f.is_empty())
                .collect();
            if files.is_empty() {
                return Err(Error::Invalid("files を 1 つ以上書いてください".into()));
            }
            if let Some(f) = files.iter().find(|f| !Path::new(f).is_absolute()) {
                return Err(Error::Invalid(format!("絶対パスにしてください: {f}")));
            }
            Ok(files)
        };
        let (mut base, mut head, mut fork_base) = (None, None, None);
        let (url, files) = match r.kind {
            ReviewKind::Web => {
                let url = r.url.as_deref().map(str::trim).unwrap_or("");
                if !valid_review_url(url) {
                    return Err(Error::Invalid(format!(
                        "url は http:// か https:// で始まる URL にしてください: {url}"
                    )));
                }
                (Some(url.to_string()), vec![])
            }
            ReviewKind::Files => (None, files_of(r)?),
            ReviewKind::Diff => {
                let b = r.base.as_deref().map(str::trim).unwrap_or("");
                if !valid_rev(b) {
                    return Err(Error::Invalid(format!(
                        "Diff の基準（base）のコミットを指定してください（英数字と ._/~^@{{}}-+ だけ・- で始めない）: {b}"
                    )));
                }
                if let Some(h) = r.head.as_deref().map(str::trim).filter(|h| !h.is_empty()) {
                    if !valid_rev(h) {
                        return Err(Error::Invalid(format!(
                            "Diff の先（head）のコミットの名前が使えません: {h}"
                        )));
                    }
                    head = Some(h.to_string());
                }
                if let Some(f) = r
                    .fork_base
                    .as_deref()
                    .map(str::trim)
                    .filter(|f| !f.is_empty())
                {
                    if !valid_rev(f) {
                        return Err(Error::Invalid(format!(
                            "分岐元（fork_base）のコミットの名前が使えません: {f}"
                        )));
                    }
                    fork_base = Some(f.to_string());
                }
                base = Some(b.to_string());
                (None, files_of(r)?)
            }
        };
        let now = now_ms();
        let tx = self.tx()?;
        let old: Vec<i64> = {
            query_list(
                &tx,
                "SELECT id FROM reviews WHERE epic_id = ?1 AND task_seq = ?2 AND state = 'requested'",
                params![r.epic_id, r.task_seq],
                |row| row.get(0),
            )?
        };
        tx.execute(
            "INSERT INTO reviews (epic_id, task_seq, kind, url, files, note, state, created_by, created_at, updated_at, base, head,
                                  base_note, head_note, fork_base)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'requested', ?7, ?8, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                r.epic_id,
                r.task_seq,
                r.kind.as_str(),
                url,
                serde_json::to_string(&files).unwrap(),
                r.note.trim(),
                r.created_by,
                now,
                base,
                head,
                r.base_note.as_deref().filter(|_| r.kind == ReviewKind::Diff),
                r.head_note.as_deref().filter(|_| r.kind == ReviewKind::Diff),
                fork_base
            ],
        )?;
        let id = tx.last_insert_rowid();
        for o in &old {
            tx.execute(
                "UPDATE reviews SET state = 'withdrawn', response = ?2, updated_at = ?3 WHERE id = ?1",
                params![o, format!("新しい依頼 #{id} に置き換えました"), now],
            )?;
        }
        tx.execute(
            "UPDATE tasks SET state = 'waiting', wait_reason = ?3, updated_at = ?4
             WHERE epic_id = ?1 AND seq = ?2",
            params![r.epic_id, r.task_seq, wait_reason(id), now],
        )?;
        let review = self.get_review(id)?;
        let what = match review.kind {
            ReviewKind::Web => format!("ブラウザで {} を開いて見てください", review.target()),
            ReviewKind::Files => format!("ファイル {} を見てください", review.target()),
            ReviewKind::Diff => format!(
                "変更（Diff）{} を見てください。{}画面の「Diff を見る」で、行ごとにコメントを付けて承認・修正を求めるを返せます",
                review.target(),
                if review.narrowed() {
                    format!("範囲を絞っています: {}。", review.range_text())
                } else {
                    String::new()
                }
            ),
        };
        self.add_message(&NewMessage {
            epic_id: Some(r.epic_id),
            kind: MessageKind::Review,
            author: r.created_by.clone(),
            body: format!(
                "レビュー #{id}（Task {}「{}」）: {}\n{what}",
                task.label(),
                task.title,
                review.note
            ),
            reference: Some(format!("review:{id}")),
            notify_main: true,
        })?;
        tx.commit()?;
        Ok(review)
    }

    /// レビューの結果を返す。直してほしいときはコメントが要る。
    /// Epic Agent に届け、この依頼で待っていた Task は作業中に戻す。人間が返したものは Main session にも知らせる。
    pub fn resolve_review(
        &self,
        id: i64,
        approve: bool,
        comment: &str,
        by: &str,
    ) -> Result<Review> {
        self.resolve_review_with_lines(id, approve, comment, &[], by)
    }

    /// レビューの結果を、行ごとのコメント（Diff のレビュー）と一緒に返す。
    /// 直してほしいときは、全体のコメントか行ごとのコメントのどちらかが要る。
    pub fn resolve_review_with_lines(
        &self,
        id: i64,
        approve: bool,
        comment: &str,
        lines: &[LineComment],
        by: &str,
    ) -> Result<Review> {
        let r = self.get_review(id)?;
        let lines: Vec<LineComment> = lines
            .iter()
            .filter(|l| !l.text.trim().is_empty() && !l.file.trim().is_empty())
            .map(|l| LineComment {
                file: l.file.trim().to_string(),
                line: l.line,
                old: l.old,
                text: l.text.trim().to_string(),
                full: l.full && r.narrowed(),
            })
            .collect();
        if r.state != ReviewState::Requested {
            return Err(Error::Invalid(format!(
                "レビュー #{id} は既に{}です",
                r.state.label()
            )));
        }
        let comment = comment.trim();
        if !approve && comment.is_empty() && lines.is_empty() {
            return Err(Error::Invalid(
                "直してほしい点（コメント）を書いてください".into(),
            ));
        }
        let state = if approve {
            ReviewState::Approved
        } else {
            ReviewState::ChangesRequested
        };
        let epic = self.get_epic(r.epic_id)?;
        let now = now_ms();
        let tx = self.tx()?;
        tx.execute(
            "UPDATE reviews SET state = ?2, response = ?3, responded_by = ?4, updated_at = ?5, line_comments = ?6 WHERE id = ?1",
            params![
                id,
                state.as_str(),
                comment,
                by,
                now,
                serde_json::to_string(&lines).unwrap()
            ],
        )?;
        tx.execute(
            "UPDATE tasks SET state = 'doing', wait_reason = '', updated_at = ?4
             WHERE epic_id = ?1 AND seq = ?2 AND state = 'waiting' AND wait_reason = ?3",
            params![r.epic_id, r.task_seq, wait_reason(id), now],
        )?;
        let who = if by == "human" {
            "人間"
        } else {
            "人間（Main session が伝えた）"
        };
        let verdict = if approve {
            "承認しました"
        } else {
            "直してほしい点があります"
        };
        let with_comment = if comment.is_empty() {
            String::new()
        } else {
            format!(": {comment}")
        };
        // 行ごとのコメント（Epic Agent にはすべて、記録には件数だけ）
        let mut line_text = line_comments_text(&lines);
        if r.kind == ReviewKind::Diff && !lines.is_empty() {
            // 行の番号がどの差分のものか（変更前の行は起点のファイルの行）
            let full = if r.narrowed() && lines.iter().any(|l| l.full) {
                format!(
                    "。「分岐元からの全体の差分」と付いたものは {}.. の差分の行",
                    short_rev(r.fork_base.as_deref().unwrap_or(""))
                )
            } else {
                String::new()
            };
            line_text = format!("差分の範囲: {}{full}\n{line_text}", r.range_text());
        }
        let line_count = if lines.is_empty() {
            String::new()
        } else {
            format!("（行ごとのコメント {} 件）", lines.len())
        };
        self.add_message(&NewMessage {
            epic_id: Some(r.epic_id),
            kind: MessageKind::Judgment,
            author: by.into(),
            body: format!(
                "{who}がレビュー #{id}（Task {}）を{}{with_comment}{line_count}",
                r.task_label(),
                if approve {
                    "承認しました"
                } else {
                    "差し戻しました"
                }
            ),
            reference: Some(format!("review:{id}")),
            notify_main: by == "human",
        })?;
        if !epic.state.is_finished() {
            let next = if approve {
                "続けてください（このレビューのために起動したサービスは止めてかまいません）。"
            } else {
                "直してください。もう一度見てほしいときは review_request で依頼し直してください。"
            };
            self.enqueue(
                &epic.agent_name(),
                &format!(
                    "[ccc] レビュー #{id}（Task {}）の結果: {verdict}{with_comment}\n{line_text}{next}",
                    r.task_label()
                ),
            )?;
            if !approve && epic.state == EpicState::Reported {
                tx.execute(
                    "UPDATE epics SET state = 'running', updated_at = ?2 WHERE id = ?1",
                    params![r.epic_id, now],
                )?;
            }
        }
        tx.commit()?;
        self.get_review(id)
    }

    /// 同じ Task の、人間が答えた（承認・修正を求めた）いちばん新しい Diff のレビュー。
    /// review_request の since=last_review の起点に使う。
    pub fn last_answered_diff_review(&self, epic_id: i64, task_seq: i64) -> Result<Option<Review>> {
        let mut v: Vec<Review> = query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM reviews WHERE epic_id = ?1 AND task_seq = ?2 AND kind = 'diff'
                   AND state IN ('approved', 'changes_requested') ORDER BY id DESC LIMIT 1",
                Review::COLUMNS
            ),
            params![epic_id, task_seq],
            Review::from_row,
        )?;
        Ok(v.pop())
    }

    /// まだ答えていない依頼を取り下げる（Task を閉じた・Epic が終わったときなど）。
    pub(crate) fn withdraw_reviews(
        &self,
        epic_id: i64,
        task_seq: Option<i64>,
        reason: &str,
    ) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE reviews SET state = 'withdrawn', response = ?3, updated_at = ?4
             WHERE epic_id = ?1 AND (?2 IS NULL OR task_seq = ?2) AND state = 'requested'",
            params![epic_id, task_seq, reason, now_ms()],
        )?)
    }

    pub fn get_review(&self, id: i64) -> Result<Review> {
        query_one(
            &self.conn,
            &format!("SELECT {} FROM reviews WHERE id = ?1", Review::COLUMNS),
            [id],
            Review::from_row,
            || format!("review #{id}"),
        )
    }

    /// Epic のレビュー依頼（新しい順）。
    pub fn list_reviews(&self, epic_id: i64) -> Result<Vec<Review>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM reviews WHERE epic_id = ?1 ORDER BY id DESC",
                Review::COLUMNS
            ),
            [epic_id],
            Review::from_row,
        )
    }

    /// すべてのレビュー依頼（答えたもの・取り下げたものも。古い順）。
    pub fn all_reviews(&self) -> Result<Vec<Review>> {
        query_list(
            &self.conn,
            &format!("SELECT {} FROM reviews ORDER BY id", Review::COLUMNS),
            [],
            Review::from_row,
        )
    }

    /// まだ答えていないレビュー依頼（すべての Epic。古い順）。
    pub fn open_reviews(&self) -> Result<Vec<Review>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM reviews WHERE state = 'requested' ORDER BY id",
                Review::COLUMNS
            ),
            [],
            Review::from_row,
        )
    }
}
