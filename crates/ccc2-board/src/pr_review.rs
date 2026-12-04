//! 他の人の PR のレビュー用の Epic の記録（specs/ccc2/github-pr-review-others.md）。
//!
//! - `pr_review_targets`: レビュー用の Epic と PR の結び付きと、ccc2 本体が取り込んだ PR の中身。
//!   これがある Epic がレビュー用の Epic（取り込みが済むまで起動しない）
//! - `pr_review_drafts`: 全体のコメント・判定の案・動作確認の結果と、送る状態（Epic ごとに 1 つ）
//! - `pr_review_comments`: 行ごとのコメントの下書き
//!
//! 送る頼み（`github.review_send:<epic>`）は**画面で人間が承認したときだけ**置く。
//! エージェントの道具はここに下書きを書くだけで、GitHub と話すのは ccc2 本体。

use super::*;
use rusqlite::Row;
use serde::{Deserialize, Serialize};

/// 承認したレビューを送る頼み（`github.review_send:<epic_id>`。値は JSON の ReviewSendRequest）。
pub const GH_REVIEW_SEND: &str = "github.review_send:";
/// 取り込んだ PR の ref の置き場（`refs/ccc/pr/<番号>/head`・`/base`）。ブランチではない
pub const PR_REF_PREFIX: &str = "refs/ccc/pr/";

/// PR の ref の名前（`which` は head か base）。
pub fn pr_ref(number: i64, which: &str) -> String {
    format!("{PR_REF_PREFIX}{number}/{which}")
}

/// 取り込みの状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FetchState {
    /// 取り込み待ち（Epic は起動しない）
    Pending,
    /// 取り込んだ（worktree を作って起動できる）
    Ready,
    /// 取り込めなかった
    Failed,
    /// 閉じて worktree と ref を片付けた
    Cleaned,
}

impl FetchState {
    pub fn as_str(self) -> &'static str {
        match self {
            FetchState::Pending => "pending",
            FetchState::Ready => "ready",
            FetchState::Failed => "failed",
            FetchState::Cleaned => "cleaned",
        }
    }
    pub fn parse(s: &str) -> FetchState {
        match s {
            "ready" => FetchState::Ready,
            "failed" => FetchState::Failed,
            "cleaned" => FetchState::Cleaned,
            _ => FetchState::Pending,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            FetchState::Pending => "取り込み待ち",
            FetchState::Ready => "取り込み済み",
            FetchState::Failed => "取り込めなかった",
            FetchState::Cleaned => "片付け済み",
        }
    }
}

/// ccc2 本体が取り込んだ PR の中身（`pr_review_targets.data`）。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PrInfoData {
    /// `owner/name`
    pub repo: String,
    pub title: String,
    pub body: String,
    pub author: String,
    pub url: String,
    /// open / closed
    pub state: String,
    pub draft: bool,
    pub base_ref: String,
    /// 取り込んだ base の先頭
    pub base_sha: String,
    /// 取り込んだ PR の先頭（レビューの commit_id）
    pub head_sha: String,
    /// PR の先頭のブランチ（fork なら `owner:branch`）
    pub head_label: String,
    /// 差分の起点（merge-base(base, head)。GitHub の PR の差分と同じ）
    pub merge_base: String,
    /// ほかの人のレビュー（JSON 配列: author・state・body）
    pub reviews: serde_json::Value,
    /// 会話欄のコメント（JSON 配列: author・body）
    pub comments: serde_json::Value,
    /// 取り込んだ時刻（ミリ秒）
    pub fetched_at: Option<i64>,
}

/// レビュー用の Epic と PR の結び付き。
#[derive(Debug, Clone, PartialEq)]
pub struct PrReviewTarget {
    pub epic_id: i64,
    pub project_id: i64,
    pub number: i64,
    pub state: FetchState,
    pub data: PrInfoData,
    pub error: Option<String>,
}

impl PrReviewTarget {
    const COLUMNS: &'static str = "epic_id, project_id, number, state, data, error";

    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        Ok(PrReviewTarget {
            epic_id: r.get(0)?,
            project_id: r.get(1)?,
            number: r.get(2)?,
            state: FetchState::parse(&r.get::<_, String>(3)?),
            data: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
            error: r.get(5)?,
        })
    }
}

/// レビューの判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewEvent {
    Approve,
    RequestChanges,
    Comment,
}

impl ReviewEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            ReviewEvent::Approve => "approve",
            ReviewEvent::RequestChanges => "request_changes",
            ReviewEvent::Comment => "comment",
        }
    }
    pub fn parse(s: &str) -> Option<ReviewEvent> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "approve" => Some(ReviewEvent::Approve),
            "request_changes" => Some(ReviewEvent::RequestChanges),
            "comment" => Some(ReviewEvent::Comment),
            _ => None,
        }
    }
    /// GitHub の API の値。
    pub fn api(self) -> &'static str {
        match self {
            ReviewEvent::Approve => "APPROVE",
            ReviewEvent::RequestChanges => "REQUEST_CHANGES",
            ReviewEvent::Comment => "COMMENT",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            ReviewEvent::Approve => "Approve",
            ReviewEvent::RequestChanges => "Request changes",
            ReviewEvent::Comment => "Comment",
        }
    }
}

/// レビューの下書きの状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDraftState {
    /// 書いている（エージェントも人間も直せる）
    Draft,
    /// 人間が承認した（ccc2 本体が送るのを待つ）
    Approved,
    /// 送った
    Sent,
    /// 送れなかった（人間が承認し直せる）
    Failed,
    /// 送らないことにした
    Dropped,
}

impl ReviewDraftState {
    pub fn as_str(self) -> &'static str {
        match self {
            ReviewDraftState::Draft => "draft",
            ReviewDraftState::Approved => "approved",
            ReviewDraftState::Sent => "sent",
            ReviewDraftState::Failed => "failed",
            ReviewDraftState::Dropped => "dropped",
        }
    }
    pub fn parse(s: &str) -> ReviewDraftState {
        match s {
            "approved" => ReviewDraftState::Approved,
            "sent" => ReviewDraftState::Sent,
            "failed" => ReviewDraftState::Failed,
            "dropped" => ReviewDraftState::Dropped,
            _ => ReviewDraftState::Draft,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            ReviewDraftState::Draft => "下書き",
            ReviewDraftState::Approved => "承認済み（送信待ち）",
            ReviewDraftState::Sent => "送信済み",
            ReviewDraftState::Failed => "送れなかった",
            ReviewDraftState::Dropped => "送らない",
        }
    }
    /// 書き直せる（送る前）。
    pub fn editable(self) -> bool {
        matches!(self, ReviewDraftState::Draft | ReviewDraftState::Failed)
    }
}

/// レビューの下書き（全体）。
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewDraft {
    pub epic_id: i64,
    pub body: String,
    pub event: Option<ReviewEvent>,
    /// 動作確認の結果（Markdown）
    pub verification: String,
    /// 送るときに動作確認の結果を本文の最後に付ける
    pub append_verification: bool,
    /// この下書きがどの先頭（PR の head の sha）に対するものか（まだ pr_review_summary を呼んでいなければ None）
    pub reviewed_sha: Option<String>,
    /// 版の記録（古い順）
    pub revisions: Vec<Revision>,
    pub state: ReviewDraftState,
    /// 送った結果（レビューの URL）・送れなかった理由
    pub result: Option<String>,
    pub updated_at: i64,
}

impl ReviewDraft {
    fn empty(epic_id: i64) -> ReviewDraft {
        ReviewDraft {
            epic_id,
            body: String::new(),
            event: None,
            verification: String::new(),
            append_verification: true,
            reviewed_sha: None,
            revisions: vec![],
            state: ReviewDraftState::Draft,
            result: None,
            updated_at: 0,
        }
    }

    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        Ok(ReviewDraft {
            epic_id: r.get(0)?,
            body: r.get(1)?,
            event: r
                .get::<_, Option<String>>(2)?
                .and_then(|s| ReviewEvent::parse(&s)),
            verification: r.get(3)?,
            append_verification: r.get::<_, i64>(4)? != 0,
            state: ReviewDraftState::parse(&r.get::<_, String>(5)?),
            result: r.get(6)?,
            updated_at: r.get(7)?,
            reviewed_sha: r.get(8)?,
            revisions: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
        })
    }

    /// 今書いている版の番号（pr_review_summary を呼ぶと、この番号の版になる）。
    pub fn working_rev(&self, head_sha: &str) -> i64 {
        let n = self.revisions.len() as i64;
        match self.reviewed_sha.as_deref() {
            Some(s) if s == head_sha => n.max(1),
            _ => n + 1,
        }
    }

    /// 前の版の先頭（先頭が進んで見直しているときは、見直す前に見た sha）。
    pub fn previous_sha(&self, head_sha: &str) -> Option<&str> {
        match self.reviewed_sha.as_deref() {
            Some(s) if s != head_sha => Some(s),
            _ => self.revisions.iter().rev().nth(1).map(|r| r.sha.as_str()),
        }
    }

    /// 下書きが PR の今の先頭に対するものではない（先頭が進んで見直し待ち）。
    pub fn is_stale(&self, head_sha: &str) -> bool {
        self.reviewed_sha.as_deref() != Some(head_sha)
    }

    /// 送る本文（動作確認の結果を付けるなら最後に付ける）。
    pub fn send_body(&self) -> String {
        let body = self.body.trim();
        let v = self.verification.trim();
        if !self.append_verification || v.is_empty() {
            return body.to_string();
        }
        if body.is_empty() {
            format!("## 動作確認\n\n{v}")
        } else {
            format!("{body}\n\n## 動作確認\n\n{v}")
        }
    }
}

/// 下書きの版（pr_review_summary を呼ぶたび。同じ先頭で呼び直したときは版を進めない）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    pub n: i64,
    /// この版が見た先頭
    pub sha: String,
    /// 前の版からの変化（最初の版は空）
    pub changes: String,
    pub at: i64,
}

/// 行の側（RIGHT = 変更後、LEFT = 変更前）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    #[serde(rename = "RIGHT")]
    Right,
    #[serde(rename = "LEFT")]
    Left,
}

impl Side {
    pub fn as_str(self) -> &'static str {
        match self {
            Side::Right => "RIGHT",
            Side::Left => "LEFT",
        }
    }
    pub fn parse(s: &str) -> Option<Side> {
        match s.trim().to_ascii_uppercase().as_str() {
            "" | "RIGHT" => Some(Side::Right),
            "LEFT" => Some(Side::Left),
            _ => None,
        }
    }
}

/// 行ごとのコメントの下書き。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewComment {
    pub id: i64,
    pub epic_id: i64,
    pub path: String,
    pub line: i64,
    pub side: Side,
    /// 複数行のときの最初の行（同じ側）
    pub start_line: Option<i64>,
    pub body: String,
    /// 書いた人（Epic Agent の名前か human）
    pub author: String,
    /// 最後に書いた版
    pub rev: i64,
}

impl ReviewComment {
    const COLUMNS: &'static str = "id, epic_id, path, line, side, start_line, body, author, rev";

    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        Ok(ReviewComment {
            id: r.get(0)?,
            epic_id: r.get(1)?,
            path: r.get(2)?,
            line: r.get(3)?,
            side: Side::parse(&r.get::<_, String>(4)?).unwrap_or(Side::Right),
            start_line: r.get(5)?,
            body: r.get(6)?,
            author: r.get(7)?,
            rev: r.get(8)?,
        })
    }

    /// 場所の文（`src/a.rs:10`・`src/a.rs:8-10`・変更前なら「（変更前）」）。
    pub fn place(&self) -> String {
        let lines = match self.start_line {
            Some(s) if s < self.line => format!("{s}-{}", self.line),
            _ => self.line.to_string(),
        };
        format!(
            "{}:{lines}{}",
            self.path,
            if self.side == Side::Left {
                "（変更前）"
            } else {
                ""
            }
        )
    }
}

/// 画面や道具から置く行ごとのコメント（番号は保存のときに振る）。
#[derive(Debug, Clone, PartialEq)]
pub struct NewReviewComment {
    /// 前の版から変えていないコメントの版（画面で置き換えるときに保つ。None なら今の版）
    pub rev: Option<i64>,
    pub path: String,
    pub line: i64,
    pub side: Side,
    pub start_line: Option<i64>,
    pub body: String,
    pub author: String,
}

/// 送る頼み（画面で人間が承認したときだけ置く）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ReviewSendRequest {
    /// 承認した下書きの先頭（送る直前に PR の先頭がこれと違えば送らずに取り込み直す）
    pub sha: String,
    pub at: i64,
}

/// コメントの本文の長さの上限（GitHub の上限 65536 より短くする）。
pub const REVIEW_MAX_CHARS: usize = 60_000;

fn check_body(s: &str) -> Result<()> {
    if s.chars().count() > REVIEW_MAX_CHARS {
        return Err(Error::Invalid(format!(
            "本文が長すぎます（{REVIEW_MAX_CHARS} 文字まで）"
        )));
    }
    Ok(())
}

impl Board {
    /// 同じ Project・同じ PR の、閉じていないレビュー用の Epic が無いか確かめる。
    pub(crate) fn check_pr_review_free(
        &self,
        project_id: i64,
        number: i64,
        except: Option<i64>,
    ) -> Result<()> {
        if number <= 0 {
            return Err(Error::Invalid(format!("PR の番号が不正です: {number}")));
        }
        for t in self.pr_review_targets()? {
            if t.project_id == project_id
                && t.number == number
                && Some(t.epic_id) != except
                && self
                    .get_epic(t.epic_id)
                    .is_ok_and(|e| !e.state.is_finished())
            {
                return Err(Error::Invalid(format!(
                    "PR #{number} は Epic #{} でレビュー中です（閉じてから作り直してください）",
                    t.epic_id
                )));
            }
        }
        Ok(())
    }

    pub fn pr_review_target(&self, epic_id: i64) -> Result<Option<PrReviewTarget>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {} FROM pr_review_targets WHERE epic_id = ?1",
                    PrReviewTarget::COLUMNS
                ),
                [epic_id],
                PrReviewTarget::from_row,
            )
            .optional()?)
    }

    pub fn pr_review_targets(&self) -> Result<Vec<PrReviewTarget>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM pr_review_targets ORDER BY epic_id",
            PrReviewTarget::COLUMNS
        ))?;
        let v = st
            .query_map([], PrReviewTarget::from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// 取り込みの結果を記録する（ccc2 本体が書く）。
    pub fn set_pr_review_fetch(
        &self,
        epic_id: i64,
        state: FetchState,
        data: Option<&PrInfoData>,
        error: Option<&str>,
    ) -> Result<()> {
        let now = now_ms();
        match data {
            Some(d) => {
                let v = serde_json::to_string(d).map_err(|e| Error::Invalid(e.to_string()))?;
                self.conn.execute(
                    "UPDATE pr_review_targets SET state = ?2, data = ?3, error = ?4, updated_at = ?5 WHERE epic_id = ?1",
                    params![epic_id, state.as_str(), v, error, now],
                )?
            }
            None => self.conn.execute(
                "UPDATE pr_review_targets SET state = ?2, error = ?3, updated_at = ?4 WHERE epic_id = ?1",
                params![epic_id, state.as_str(), error, now],
            )?,
        };
        Ok(())
    }

    /// 全体の下書き（無ければ空の下書き）。
    pub fn review_draft(&self, epic_id: i64) -> Result<ReviewDraft> {
        Ok(self
            .conn
            .query_row(
                "SELECT epic_id, body, event, verification, append_verification, state, result, updated_at,
                        reviewed_sha, revisions
                 FROM pr_review_drafts WHERE epic_id = ?1",
                [epic_id],
                ReviewDraft::from_row,
            )
            .optional()?
            .unwrap_or_else(|| ReviewDraft::empty(epic_id)))
    }

    fn ensure_editable(&self, epic_id: i64) -> Result<ReviewDraft> {
        self.ensure_editable_with(epic_id).map(|(d, _)| d)
    }

    fn ensure_editable_with(&self, epic_id: i64) -> Result<(ReviewDraft, PrReviewTarget)> {
        let Some(t) = self.pr_review_target(epic_id)? else {
            return Err(Error::Invalid(format!(
                "Epic #{epic_id} はレビュー用の Epic ではありません"
            )));
        };
        let d = self.review_draft(epic_id)?;
        if !d.state.editable() {
            return Err(Error::Invalid(format!(
                "レビューの下書きは{}なので書き直せません",
                d.state.label()
            )));
        }
        Ok((d, t))
    }

    fn save_review_draft(&self, d: &ReviewDraft) -> Result<()> {
        self.conn.execute(
            "INSERT INTO pr_review_drafts (epic_id, body, event, verification, append_verification, state, result,
                 reviewed_sha, revisions, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
             ON CONFLICT(epic_id) DO UPDATE SET body = ?2, event = ?3, verification = ?4,
                 append_verification = ?5, state = ?6, result = ?7, reviewed_sha = ?8, revisions = ?9, updated_at = ?10",
            params![
                d.epic_id,
                d.body,
                d.event.map(|e| e.as_str()),
                d.verification,
                d.append_verification as i64,
                d.state.as_str(),
                d.result,
                d.reviewed_sha,
                serde_json::to_string(&d.revisions).unwrap_or_else(|_| "[]".into()),
                now_ms()
            ],
        )?;
        Ok(())
    }

    /// 全体のコメント・判定の案・動作確認の結果を書く（指定しないものは前のまま）。
    /// 呼ぶと下書きは PR の今の先頭に対するものになる（先頭が進んでいれば版を 1 つ進め、`changes` が要る）。
    pub fn set_review_summary(
        &self,
        epic_id: i64,
        body: Option<&str>,
        event: Option<ReviewEvent>,
        verification: Option<&str>,
        changes: Option<&str>,
    ) -> Result<ReviewDraft> {
        let (mut d, t) = self.ensure_editable_with(epic_id)?;
        let head = t.data.head_sha.clone();
        if t.state != FetchState::Ready || head.is_empty() {
            return Err(Error::Invalid(format!(
                "PR #{} はまだ取り込めていません（{}）",
                t.number,
                t.state.label()
            )));
        }
        let changes = changes.map(str::trim).unwrap_or("");
        if d.is_stale(&head) {
            if d.reviewed_sha.is_some() && changes.is_empty() {
                return Err(Error::Invalid(format!(
                    "PR の先頭が {} から {} に進んでいます。前のバージョンからの変化（changes）を書いてください",
                    short_rev(d.reviewed_sha.as_deref().unwrap_or("")),
                    short_rev(&head)
                )));
            }
            let n = d.revisions.len() as i64 + 1;
            d.revisions.push(Revision {
                n,
                sha: head.clone(),
                changes: changes.to_string(),
                at: now_ms(),
            });
            d.reviewed_sha = Some(head);
        } else if !changes.is_empty()
            && let Some(last) = d.revisions.last_mut()
        {
            last.changes = changes.to_string();
        }
        if let Some(b) = body {
            check_body(b)?;
            d.body = b.trim().to_string();
        }
        if let Some(e) = event {
            d.event = Some(e);
        }
        if let Some(v) = verification {
            check_body(v)?;
            d.verification = v.trim().to_string();
        }
        d.state = ReviewDraftState::Draft;
        d.result = None;
        self.save_review_draft(&d)?;
        self.review_draft(epic_id)
    }

    pub fn review_comments(&self, epic_id: i64) -> Result<Vec<ReviewComment>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {} FROM pr_review_comments WHERE epic_id = ?1 ORDER BY path, line, id",
            ReviewComment::COLUMNS
        ))?;
        let v = st
            .query_map([epic_id], ReviewComment::from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// 行ごとのコメントを足す（`id` があれば書き直す）。番号を返す。
    pub fn put_review_comment(
        &self,
        epic_id: i64,
        id: Option<i64>,
        c: &NewReviewComment,
    ) -> Result<i64> {
        self.ensure_editable(epic_id)?;
        if c.body.trim().is_empty() {
            return Err(Error::Invalid("コメントの本文が空です".into()));
        }
        check_body(&c.body)?;
        if c.line <= 0 || c.start_line.is_some_and(|s| s <= 0 || s > c.line) {
            return Err(Error::Invalid(
                "行の番号が不正です（start_line は line 以下の正の数）".into(),
            ));
        }
        let now = now_ms();
        let start = c.start_line.filter(|s| *s < c.line);
        let rev = self.comment_rev(epic_id)?;
        match id {
            Some(id) => {
                let n = self.conn.execute(
                    "UPDATE pr_review_comments SET path = ?3, line = ?4, side = ?5, start_line = ?6, body = ?7, updated_at = ?8, rev = ?9
                     WHERE id = ?1 AND epic_id = ?2",
                    params![id, epic_id, c.path, c.line, c.side.as_str(), start, c.body.trim(), now, rev],
                )?;
                if n == 0 {
                    return Err(Error::NotFound(format!("行のコメント #{id}")));
                }
                Ok(id)
            }
            None => {
                self.conn.execute(
                    "INSERT INTO pr_review_comments (epic_id, path, line, side, start_line, body, author, created_at, updated_at, rev)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)",
                    params![epic_id, c.path, c.line, c.side.as_str(), start, c.body.trim(), c.author, now, rev],
                )?;
                Ok(self.conn.last_insert_rowid())
            }
        }
    }

    pub fn delete_review_comment(&self, epic_id: i64, id: i64) -> Result<()> {
        self.ensure_editable(epic_id)?;
        let n = self.conn.execute(
            "DELETE FROM pr_review_comments WHERE id = ?1 AND epic_id = ?2",
            params![id, epic_id],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("行のコメント #{id}")));
        }
        Ok(())
    }

    /// 画面で直した下書きで置き換える（行のコメントもすべて置き換える）。
    pub fn replace_review_draft(
        &self,
        epic_id: i64,
        body: &str,
        event: Option<ReviewEvent>,
        append_verification: bool,
        comments: &[NewReviewComment],
    ) -> Result<()> {
        let mut d = self.ensure_editable(epic_id)?;
        check_body(body)?;
        for c in comments {
            check_body(&c.body)?;
        }
        d.body = body.trim().to_string();
        d.event = event;
        d.append_verification = append_verification;
        let rev = self.comment_rev(epic_id)?;
        let now = now_ms();
        let tx = self.tx()?;
        tx.execute(
            "DELETE FROM pr_review_comments WHERE epic_id = ?1",
            [epic_id],
        )?;
        for c in comments.iter().filter(|c| !c.body.trim().is_empty()) {
            tx.execute(
                "INSERT INTO pr_review_comments (epic_id, path, line, side, start_line, body, author, created_at, updated_at, rev)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)",
                params![epic_id, c.path, c.line, c.side.as_str(), c.start_line.filter(|s| *s < c.line), c.body.trim(), c.author, now, c.rev.unwrap_or(rev)],
            )?;
        }
        tx.commit()?;
        self.save_review_draft(&d)
    }

    /// 人間が画面で承認した（承認済みにし、ccc2 本体への送る頼みを置く）。**画面からだけ呼ぶ**。
    pub fn approve_review_draft(&self, epic_id: i64) -> Result<()> {
        let (mut d, t) = self.ensure_editable_with(epic_id)?;
        if t.state != FetchState::Ready {
            return Err(Error::Invalid(format!(
                "PR #{} は{}です",
                t.number,
                t.state.label()
            )));
        }
        if d.is_stale(&t.data.head_sha) {
            return Err(Error::Invalid(format!(
                "下書きは PR の今の先頭 {} に対するものではありません（Epic Agent の見直しを待ってください）",
                short_rev(&t.data.head_sha)
            )));
        }
        let Some(_) = d.event else {
            return Err(Error::Invalid("判定を選んでください".into()));
        };
        if d.event == Some(ReviewEvent::RequestChanges)
            && d.send_body().is_empty()
            && self.review_comments(epic_id)?.is_empty()
        {
            return Err(Error::Invalid(
                "Request changes には本文か行のコメントが要ります".into(),
            ));
        }
        let now = now_ms();
        d.state = ReviewDraftState::Approved;
        d.result = None;
        self.save_review_draft(&d)?;
        let req = ReviewSendRequest {
            sha: t.data.head_sha,
            at: now,
        };
        self.set_meta(
            &format!("{GH_REVIEW_SEND}{epic_id}"),
            &serde_json::to_string(&req).unwrap_or_default(),
        )
    }

    /// 今書いている版の番号（行のコメントに付ける）。
    fn comment_rev(&self, epic_id: i64) -> Result<i64> {
        let d = self.review_draft(epic_id)?;
        let head = self
            .pr_review_target(epic_id)?
            .map(|t| t.data.head_sha)
            .unwrap_or_default();
        Ok(d.working_rev(&head))
    }

    /// 先頭が進んだので下書きを見直し待ちに戻す（ccc2 本体が取り込み直したとき。承認済み・送れなかったものも下書きに）。
    /// 送った・送らないにしたものは変えない。戻したら true。
    pub fn reopen_review_draft(&self, epic_id: i64, why: &str) -> Result<bool> {
        let mut d = self.review_draft(epic_id)?;
        if matches!(d.state, ReviewDraftState::Sent | ReviewDraftState::Dropped) {
            return Ok(false);
        }
        let _ = self.delete_meta(&format!("{GH_REVIEW_SEND}{epic_id}"));
        d.state = ReviewDraftState::Draft;
        d.result = Some(why.to_string());
        self.save_review_draft(&d)?;
        Ok(true)
    }

    /// 送らないことにする（画面から）。
    pub fn drop_review_draft(&self, epic_id: i64) -> Result<()> {
        let mut d = self.ensure_editable(epic_id)?;
        d.state = ReviewDraftState::Dropped;
        self.save_review_draft(&d)
    }

    /// 送った結果を記録する（ccc2 本体が書く）。
    pub fn finish_review_send(&self, epic_id: i64, ok: bool, result: &str) -> Result<()> {
        let mut d = self.review_draft(epic_id)?;
        d.state = if ok {
            ReviewDraftState::Sent
        } else {
            ReviewDraftState::Failed
        };
        d.result = Some(result.to_string());
        self.save_review_draft(&d)
    }

    /// ccc2 本体が受け取る、送る頼み（取ったら消す）。
    pub fn take_review_send_requests(&self) -> Result<Vec<(i64, ReviewSendRequest)>> {
        let mut out = vec![];
        for (k, v) in self.list_meta(GH_REVIEW_SEND)? {
            let Some(id) = k
                .strip_prefix(GH_REVIEW_SEND)
                .and_then(|s| s.parse::<i64>().ok())
            else {
                continue;
            };
            self.delete_meta(&k)?;
            out.push((id, serde_json::from_str(&v).unwrap_or_default()));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Board, i64, i64) {
        let b = Board::open_in_memory().unwrap();
        let p = b
            .create_project(&NewProject {
                name: "p".into(),
                dir: "/src/p".into(),
                ..Default::default()
            })
            .unwrap();
        let e = b
            .create_epic(&NewEpic {
                project_id: Some(p.id),
                ..NewEpic::new("review", "goal")
            })
            .unwrap();
        (b, p.id, e.id)
    }

    fn review_epic(b: &Board, p: i64, n: i64) -> Result<i64> {
        b.create_epic(&NewEpic {
            project_id: Some(p),
            review_pr: Some(n),
            ..NewEpic::new("review", "goal")
        })
        .map(|e| e.id)
    }

    fn ready(b: &Board, e: i64, head: &str) {
        b.set_pr_review_fetch(
            e,
            FetchState::Ready,
            Some(&PrInfoData {
                head_sha: head.into(),
                ..Default::default()
            }),
            None,
        )
        .unwrap();
    }

    fn comment(line: i64, body: &str) -> NewReviewComment {
        NewReviewComment {
            rev: None,
            path: "src/a.rs".into(),
            line,
            side: Side::Right,
            start_line: None,
            body: body.into(),
            author: "epic-1".into(),
        }
    }

    #[test]
    fn pending_review_epics_wait_for_the_fetch() {
        let (b, p, plain) = setup();
        assert_eq!(b.ready_epics().unwrap().len(), 1);
        let e = review_epic(&b, p, 12).unwrap();
        assert_eq!(b.ready_epics().unwrap().len(), 1, "取り込むまで起動しない");
        assert_eq!(b.get_epic(e).unwrap().base_branch, None);
        assert!(b.pr_review_target(plain).unwrap().is_none());
        let err = review_epic(&b, p, 12).unwrap_err();
        assert!(err.to_string().contains("レビュー中"), "{err}");
        ready(&b, e, "abc");
        let ready: Vec<i64> = b.ready_epics().unwrap().iter().map(|x| x.id).collect();
        assert!(ready.contains(&e), "{ready:?}");
        assert_eq!(b.pr_review_target(e).unwrap().unwrap().data.head_sha, "abc");
    }

    #[test]
    fn drafts_are_sent_only_after_approval() {
        let (b, p, plain) = setup();
        assert!(b.put_review_comment(plain, None, &comment(3, "x")).is_err());
        let e = review_epic(&b, p, 7).unwrap();
        // 取り込む前は全体の下書きを置けない
        assert!(
            b.set_review_summary(e, Some("x"), None, None, None)
                .is_err()
        );
        ready(&b, e, "aaa");
        let id = b.put_review_comment(e, None, &comment(3, "x")).unwrap();
        b.put_review_comment(e, Some(id), &comment(4, "y")).unwrap();
        assert_eq!(b.review_comments(e).unwrap()[0].line, 4);
        // pr_review_summary を呼ぶまでは承認できない（どの先頭に対するものか決まっていない）
        assert!(b.approve_review_draft(e).is_err());
        b.set_review_summary(
            e,
            Some("全体"),
            Some(ReviewEvent::Comment),
            Some("- テスト通過"),
            None,
        )
        .unwrap();
        assert!(b.take_review_send_requests().unwrap().is_empty());
        b.approve_review_draft(e).unwrap();
        // 承認の後は書き直せない
        assert!(b.put_review_comment(e, None, &comment(5, "z")).is_err());
        let reqs = b.take_review_send_requests().unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].1.sha, "aaa");
        assert!(b.take_review_send_requests().unwrap().is_empty());
        let d = b.review_draft(e).unwrap();
        assert_eq!(d.send_body(), "全体\n\n## 動作確認\n\n- テスト通過");
        b.finish_review_send(e, false, "422").unwrap();
        // 送れなかったら直して承認し直せる
        b.replace_review_draft(
            e,
            "直した",
            Some(ReviewEvent::Comment),
            false,
            &[comment(9, "w")],
        )
        .unwrap();
        let d = b.review_draft(e).unwrap();
        assert_eq!(d.send_body(), "直した");
        assert_eq!(b.review_comments(e).unwrap().len(), 1);
    }

    #[test]
    fn a_moved_head_needs_a_new_revision() {
        let (b, p, _) = setup();
        let e = review_epic(&b, p, 7).unwrap();
        ready(&b, e, "aaa");
        let keep = b.put_review_comment(e, None, &comment(3, "残す")).unwrap();
        b.set_review_summary(e, Some("v1"), Some(ReviewEvent::Comment), Some("ok"), None)
            .unwrap();
        b.approve_review_draft(e).unwrap();
        // 送る前に先頭が進んだ: 取り込み直して見直し待ちに戻す
        ready(&b, e, "bbb");
        assert!(b.reopen_review_draft(e, "先頭が進んだ").unwrap());
        assert!(b.take_review_send_requests().unwrap().is_empty());
        let d = b.review_draft(e).unwrap();
        assert_eq!(d.state, ReviewDraftState::Draft);
        assert!(d.is_stale("bbb"));
        assert_eq!(d.previous_sha("bbb"), Some("aaa"));
        // 古い先頭のままでは承認できない
        assert!(b.approve_review_draft(e).is_err());
        // 見直し: 新しいコメントはこの版の印が付く。変化を書かないと版を進められない
        let added = b
            .put_review_comment(e, None, &comment(8, "新しい指摘"))
            .unwrap();
        assert!(b.set_review_summary(e, None, None, None, None).is_err());
        let d = b
            .set_review_summary(e, None, None, None, Some("8 行目の指摘を足した"))
            .unwrap();
        assert_eq!(d.reviewed_sha.as_deref(), Some("bbb"));
        assert_eq!(d.revisions.len(), 2);
        assert_eq!(d.revisions[1].changes, "8 行目の指摘を足した");
        assert_eq!(d.previous_sha("bbb"), Some("aaa"));
        let cs = b.review_comments(e).unwrap();
        assert_eq!(cs.iter().find(|c| c.id == keep).unwrap().rev, 1);
        assert_eq!(cs.iter().find(|c| c.id == added).unwrap().rev, 2);
        b.approve_review_draft(e).unwrap();
        assert_eq!(b.take_review_send_requests().unwrap()[0].1.sha, "bbb");
    }

    #[test]
    fn request_changes_needs_some_text() {
        let (b, p, _) = setup();
        let e = review_epic(&b, p, 7).unwrap();
        ready(&b, e, "aaa");
        assert!(b.approve_review_draft(e).is_err());
        b.set_review_summary(e, None, Some(ReviewEvent::RequestChanges), None, None)
            .unwrap();
        assert!(b.approve_review_draft(e).is_err());
        b.put_review_comment(e, None, &comment(3, "x")).unwrap();
        b.approve_review_draft(e).unwrap();
    }
}
