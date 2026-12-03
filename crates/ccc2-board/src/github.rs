//! GitHub の PR 連携の記録（specs/ccc2/github-pr-review.md）。
//!
//! ここにはトークンを置かない。置くのは、ccc2 本体が読んだ PR の中身（状態・レビュー・スレッド）、
//! Epic Agent と Main session が作った下書き、Project の連携の設定だけ。
//! エージェントの MCP の道具はここを読み書きし、GitHub と話すのは ccc2 本体（GUI のプロセス）だけ。

use super::*;
use rusqlite::Row;
use serde::{Deserialize, Serialize};

/// 読み直しの頼み（`github.refresh:<feature_id>`。値は頼んだ時刻）。道具・画面が置き、ccc2 本体が読む。
pub const GH_REFRESH: &str = "github.refresh:";
/// 承認した返信・コメント・push を送る頼み（`github.send:<feature_id>`。値は JSON の SendRequest）。
/// **画面で人間が承認したときだけ**置く（エージェントの道具からは置かない）
pub const GH_SEND: &str = "github.send:";
/// 承認した PR の作成の頼み（`github.create:<draft_id>`）。画面で人間が承認したときだけ置く
pub const GH_CREATE: &str = "github.create:";
/// 取り方の状態（`github.source:<名前>`。値は JSON。トークンは含めない）。ccc2 本体が書く
pub const GH_SOURCE: &str = "github.source:";
/// review_fix の Epic の対象のスレッド（`epic.pr_threads:<epic_id>`。値は番号の JSON 配列）
pub const EPIC_PR_THREADS: &str = "epic.pr_threads:";
/// GitHub でマージされた PR のブランチの片付け（分岐元を取ってきて確定）を済ませた印（`github.settled:<feature_id>`。値は時刻）
pub const GH_SETTLED: &str = "github.settled:";
/// ghtkn の agent の状態（`github.ghtkn`。値は JSON。ccc2 本体が書く。画面と道具が読む）
pub const GH_GHTKN: &str = "github.ghtkn";

/// Project の GitHub 連携の設定（`projects.github`。既定はすべて切る）。画面の Project の編集で人間が変える。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GithubSettings {
    /// 読む道具・PR の欄を出す（段階 1）
    pub enabled: bool,
    /// 使う取り方の名前（アカウントの設定 `github.token_sources`。既定 `default` = gh）
    pub token_source: String,
    /// 見るリポジトリ（`owner/name`。空なら remote の origin から）
    pub repo: String,
    /// 定期の読み（段階 3）
    pub polling: bool,
    /// 定期の読みの間隔（秒。下限 30）
    pub interval_sec: u64,
    /// 新しい未解決のスレッドに気づいたら、Main session が review_fix の Epic を起こす
    pub auto_review_fix: bool,
    /// 返信・コメントの下書きと送信（段階 4）
    pub replies: bool,
    /// 承認の窓に push を含め、ccc2 が push する（段階 5）
    pub push: bool,
    /// フィーチャーブランチから PR を作る
    pub create_pr: bool,
    /// 他の人の PR のレビュー（取り込み・下書き・承認した送信）
    pub review_prs: bool,
}

impl Default for GithubSettings {
    fn default() -> Self {
        GithubSettings {
            enabled: false,
            token_source: "default".into(),
            repo: String::new(),
            polling: false,
            interval_sec: 60,
            auto_review_fix: false,
            replies: false,
            push: false,
            create_pr: false,
            review_prs: false,
        }
    }
}

impl GithubSettings {
    pub fn interval(&self) -> u64 {
        self.interval_sec.max(30)
    }
    pub fn polling_on(&self) -> bool {
        self.enabled && self.polling
    }
    pub fn replies_on(&self) -> bool {
        self.enabled && self.replies
    }
    pub fn push_on(&self) -> bool {
        self.enabled && self.replies && self.push
    }
    pub fn review_prs_on(&self) -> bool {
        self.enabled && self.review_prs
    }
    pub fn create_on(&self) -> bool {
        self.enabled && self.create_pr
    }
    pub fn source(&self) -> &str {
        if self.token_source.trim().is_empty() {
            "default"
        } else {
            self.token_source.trim()
        }
    }
}

/// ccc2 本体が読んだ PR（フィーチャーブランチごと）。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PrRead {
    pub feature_id: i64,
    /// `owner/name`
    pub repo: String,
    pub number: i64,
    /// open / closed
    pub state: String,
    pub merged: bool,
    pub title: String,
    pub url: String,
    pub head_ref: String,
    pub head_sha: String,
    pub base_ref: String,
    /// レビュー本体（JSON 配列: id・author・state・body・submitted_at）
    pub reviews: serde_json::Value,
    /// 会話欄のコメント（JSON 配列: id・author・body・created_at）
    pub comments: serde_json::Value,
    /// 最後に読んだ時刻（ミリ秒）
    pub read_at: Option<i64>,
    /// 最後にスレッドを読んだ時刻
    pub threads_at: Option<i64>,
    /// 読めなかった理由（読めたら None）
    pub error: Option<String>,
    /// rate limit で待つ時刻（ミリ秒）
    pub wait_until: Option<i64>,
    /// base の先頭のコミット（GitHub 上）
    #[serde(default)]
    pub base_sha: String,
    /// GitHub の mergeable_state（clean / dirty / blocked / behind / unstable / unknown など。読んだときのまま）
    #[serde(default)]
    pub mergeable_state: String,
    /// 最後に分かった衝突の有無（Some(true) = 衝突あり）。GitHub が計算中のときは前の値を残す
    #[serde(default)]
    pub conflict: Option<bool>,
    /// 今の先頭（head_sha）に初めて気づいた時刻（ミリ秒）
    #[serde(default)]
    pub head_seen_at: Option<i64>,
    /// 前の先頭（先頭が変わったときの、その前の値）
    #[serde(default)]
    pub prev_head_sha: Option<String>,
    /// 前の先頭から今の先頭への push が force push だったか（分からなければ None）
    #[serde(default)]
    pub force_pushed: Option<bool>,
    /// 読んだ時点の、手元のブランチと GitHub 上の先頭の関係（画面に出す文。道具は読むたびに確かめ直す）
    #[serde(default)]
    pub relation: String,
    /// 会話欄のコメントを Main に知らせた位置（知らせた中で最大のコメントの id。これより後が「新しい」）
    #[serde(default)]
    pub comments_seen: i64,
    /// 本文だけのレビューを Main に知らせた位置（知らせた中で最大のレビューの id。これより後が「新しい」）
    #[serde(default)]
    pub reviews_seen: i64,
}

impl PrRead {
    /// GitHub が衝突の有無を計算中（開いている PR で、mergeable_state が unknown・空）。
    pub fn conflict_computing(&self) -> bool {
        self.state == "open"
            && !self.merged
            && matches!(self.mergeable_state.as_str(), "" | "unknown")
    }

    /// 衝突の有無の短い文（閉じた PR・まだ読んでいなければ空）。
    pub fn conflict_text(&self) -> String {
        if self.read_at.is_none() || self.state != "open" || self.merged {
            return String::new();
        }
        let known = match self.conflict {
            Some(true) => "衝突あり",
            Some(false) => "衝突なし",
            None => "",
        };
        if self.conflict_computing() {
            if known.is_empty() {
                "衝突: GitHub が計算中".into()
            } else {
                format!("衝突: GitHub が計算中（前回は{known}）")
            }
        } else if known.is_empty() {
            String::new()
        } else if self.mergeable_state == "behind" && self.conflict == Some(false) {
            "衝突なし（base が先に進んでいる）".into()
        } else {
            known.into()
        }
    }
}

/// レビューのスレッド（番号は ccc2 の中の番号）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrThread {
    pub id: i64,
    pub feature_id: i64,
    pub node_id: String,
    pub path: String,
    pub line: Option<i64>,
    pub resolved: bool,
    pub outdated: bool,
    pub can_reply: bool,
    pub can_resolve: bool,
    pub diff_hunk: String,
    /// コメント（JSON 配列: id・author・body・created_at）
    pub comments: serde_json::Value,
    /// Main session に知らせた時点のコメントの数（これより増えた未解決のスレッドは「新しい」）
    pub notified: i64,
}

impl PrThread {
    const COLUMNS: &'static str = "id, feature_id, node_id, path, line, resolved, outdated, can_reply, can_resolve, diff_hunk, comments, notified";

    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        Ok(PrThread {
            id: r.get(0)?,
            feature_id: r.get(1)?,
            node_id: r.get(2)?,
            path: r.get(3)?,
            line: r.get(4)?,
            resolved: r.get::<_, i64>(5)? != 0,
            outdated: r.get::<_, i64>(6)? != 0,
            can_reply: r.get::<_, i64>(7)? != 0,
            can_resolve: r.get::<_, i64>(8)? != 0,
            diff_hunk: r.get(9)?,
            comments: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
            notified: r.get(11)?,
        })
    }

    pub fn comment_count(&self) -> i64 {
        self.comments
            .as_array()
            .map(|a| a.len() as i64)
            .unwrap_or(0)
    }

    /// 返信の宛先（先頭のコメントの REST の id）。
    pub fn first_comment_id(&self) -> Option<i64> {
        self.comments.get(0)?.get("id")?.as_i64()
    }

    /// 未解決で、知らせた後にコメントが増えた（または知らせていない）。
    pub fn is_new(&self) -> bool {
        !self.resolved && self.comment_count() > self.notified
    }
}

/// スレッドを合わせるときの入力（ccc2 本体が GraphQL で読んだもの）。
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadIn {
    pub node_id: String,
    pub path: String,
    pub line: Option<i64>,
    pub resolved: bool,
    pub outdated: bool,
    pub can_reply: bool,
    pub can_resolve: bool,
    pub diff_hunk: String,
    pub comments: serde_json::Value,
}

/// 下書きの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftKind {
    /// スレッドへの返信
    Reply,
    /// 会話欄へのコメント
    Comment,
    /// PR の作成（タイトル・説明）
    Create,
}

impl DraftKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DraftKind::Reply => "reply",
            DraftKind::Comment => "comment",
            DraftKind::Create => "create",
        }
    }
    pub fn parse(s: &str) -> Option<DraftKind> {
        Some(match s {
            "reply" => DraftKind::Reply,
            "comment" => DraftKind::Comment,
            "create" => DraftKind::Create,
            _ => return None,
        })
    }
}

/// 下書きの状態。`approved` にするのは画面の人間の承認だけ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftState {
    Draft,
    Approved,
    Sent,
    Failed,
    Dropped,
}

impl DraftState {
    pub fn as_str(self) -> &'static str {
        match self {
            DraftState::Draft => "draft",
            DraftState::Approved => "approved",
            DraftState::Sent => "sent",
            DraftState::Failed => "failed",
            DraftState::Dropped => "dropped",
        }
    }
    pub fn parse(s: &str) -> Option<DraftState> {
        Some(match s {
            "draft" => DraftState::Draft,
            "approved" => DraftState::Approved,
            "sent" => DraftState::Sent,
            "failed" => DraftState::Failed,
            "dropped" => DraftState::Dropped,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            DraftState::Draft => "下書き",
            DraftState::Approved => "承認済み（送信待ち）",
            DraftState::Sent => "送信済み",
            DraftState::Failed => "送れなかった",
            DraftState::Dropped => "取り下げ",
        }
    }
    /// まだ直せる・送れる（下書きか、送れなかったもの）。
    pub fn is_open(self) -> bool {
        matches!(self, DraftState::Draft | DraftState::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrDraft {
    pub id: i64,
    pub feature_id: i64,
    pub epic_id: Option<i64>,
    pub kind: DraftKind,
    /// 返信の宛先のスレッド（ccc2 の中の番号）
    pub thread_id: Option<i64>,
    /// PR のタイトル（作成のときだけ）
    pub title: String,
    pub body: String,
    /// 送った後にスレッドを解決済みにする
    pub resolve: bool,
    /// PR の base（作成のときだけ。分岐元のブランチ）
    pub base: Option<String>,
    /// draft の PR として作る
    pub draft_pr: bool,
    pub state: DraftState,
    /// 送った結果（URL・失敗の理由）・直しを求めたときのコメント
    pub result: Option<String>,
    pub author: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// 添付する画像（写しは `Board::asset_path`）
    pub attachments: Vec<crate::pr_assets::Attachment>,
    /// 画像を上げた結果（上げる前は None）
    pub assets: Option<crate::pr_assets::Uploaded>,
}

impl PrDraft {
    const COLUMNS: &'static str = "id, feature_id, epic_id, kind, thread_id, title, body, resolve, base, draft_pr, state, result, author, created_at, updated_at, attachments, assets";

    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        Ok(PrDraft {
            id: r.get(0)?,
            feature_id: r.get(1)?,
            epic_id: r.get(2)?,
            kind: DraftKind::parse(&r.get::<_, String>(3)?).unwrap_or(DraftKind::Comment),
            thread_id: r.get(4)?,
            title: r.get(5)?,
            body: r.get(6)?,
            resolve: r.get::<_, i64>(7)? != 0,
            base: r.get(8)?,
            draft_pr: r.get::<_, i64>(9)? != 0,
            state: DraftState::parse(&r.get::<_, String>(10)?).unwrap_or(DraftState::Draft),
            result: r.get(11)?,
            author: r.get(12)?,
            created_at: r.get(13)?,
            updated_at: r.get(14)?,
            attachments: serde_json::from_str(&r.get::<_, String>(15)?).unwrap_or_default(),
            assets: r
                .get::<_, Option<String>>(16)?
                .and_then(|s| serde_json::from_str(&s).ok()),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewPrDraft {
    pub feature_id: i64,
    pub epic_id: Option<i64>,
    pub kind: Option<DraftKind>,
    pub thread_id: Option<i64>,
    pub title: String,
    pub body: String,
    pub resolve: bool,
    pub base: Option<String>,
    pub draft_pr: bool,
    pub author: String,
    /// 添付する画像（`Board::store_asset` で写したもの）
    pub attachments: Vec<crate::pr_assets::Attachment>,
}

/// 承認した送信の頼み（`github.send:<feature_id>` の値）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SendRequest {
    /// 先に push する（段階 5。PR の時点を新しい先頭にする）
    pub push: bool,
    /// 承認した下書きの番号
    pub drafts: Vec<i64>,
    pub at: i64,
}

/// 下書きの本文の長さの上限（GitHub のコメントの上限 65536 より短くする）。
pub const DRAFT_MAX_CHARS: usize = 60_000;

impl Board {
    /// Project の GitHub 連携の設定（読めなければ既定 = 切る）。
    pub fn project_github(&self, project_id: i64) -> Result<GithubSettings> {
        let s: String = self.conn.query_row(
            "SELECT github FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&s).unwrap_or_default())
    }

    /// Project の GitHub 連携の設定を変える（画面の Project の編集から。Main session の道具からは変えない）。
    pub fn set_project_github(&self, project_id: i64, g: &GithubSettings) -> Result<()> {
        if !g.repo.trim().is_empty() {
            let r = g.repo.trim();
            let ok = r.split('/').count() == 2
                && r.split('/').all(|p| {
                    !p.is_empty()
                        && p.chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                });
            if !ok {
                return Err(Error::Invalid(format!(
                    "リポジトリは owner/name の形で書いてください（「{r}」）"
                )));
            }
        }
        let v = serde_json::to_string(g).map_err(|e| Error::Invalid(e.to_string()))?;
        self.conn.execute(
            "UPDATE projects SET github = ?2, updated_at = ?3 WHERE id = ?1",
            params![project_id, v, now_ms()],
        )?;
        Ok(())
    }

    /// フィーチャーブランチの PR の読みの結果。
    pub fn pr_read(&self, feature_id: i64) -> Result<Option<PrRead>> {
        Ok(self
            .conn
            .query_row(
                "SELECT data FROM pr_reads WHERE feature_id = ?1",
                [feature_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|s| serde_json::from_str(&s).ok()))
    }

    pub fn save_pr_read(&self, r: &PrRead) -> Result<()> {
        let v = serde_json::to_string(r).map_err(|e| Error::Invalid(e.to_string()))?;
        self.conn.execute(
            "INSERT INTO pr_reads (feature_id, data, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(feature_id) DO UPDATE SET data = ?2, updated_at = ?3",
            params![r.feature_id, v, now_ms()],
        )?;
        Ok(())
    }

    /// 会話欄のコメントと本文だけのレビューを知らせた: 知らせた位置を今の最後に進める。
    pub fn mark_pr_comments_seen(&self, feature_id: i64) -> Result<()> {
        if let Some(mut r) = self.pr_read(feature_id)? {
            let max_id = |v: &serde_json::Value| {
                v.as_array()
                    .into_iter()
                    .flatten()
                    .filter(|c| c["state"].as_str() != Some("PENDING"))
                    .filter_map(|c| c["id"].as_i64())
                    .max()
                    .unwrap_or(0)
            };
            let (c, rv) = (max_id(&r.comments), max_id(&r.reviews));
            if c > r.comments_seen || rv > r.reviews_seen {
                r.comments_seen = r.comments_seen.max(c);
                r.reviews_seen = r.reviews_seen.max(rv);
                self.save_pr_read(&r)?;
            }
        }
        Ok(())
    }

    /// 読んだスレッドを記録に合わせる。新しいものは番号を振る。返すのは、いま「新しい」スレッドの番号。
    pub fn sync_pr_threads(&self, feature_id: i64, threads: &[ThreadIn]) -> Result<Vec<i64>> {
        let now = now_ms();
        let tx = self.tx()?;
        for t in threads {
            let comments = t.comments.to_string();
            tx.execute(
                "INSERT INTO pr_threads (feature_id, node_id, path, line, resolved, outdated, can_reply, can_resolve, diff_hunk, comments, notified, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11, ?11)
                 ON CONFLICT(feature_id, node_id) DO UPDATE SET path = ?3, line = ?4, resolved = ?5, outdated = ?6,
                     can_reply = ?7, can_resolve = ?8, diff_hunk = ?9, comments = ?10, updated_at = ?11",
                params![
                    feature_id,
                    t.node_id,
                    t.path,
                    t.line,
                    t.resolved as i64,
                    t.outdated as i64,
                    t.can_reply as i64,
                    t.can_resolve as i64,
                    t.diff_hunk,
                    comments,
                    now
                ],
            )?;
        }
        tx.commit()?;
        Ok(self
            .pr_threads(feature_id)?
            .into_iter()
            .filter(|t| t.is_new())
            .map(|t| t.id)
            .collect())
    }

    pub fn pr_threads(&self, feature_id: i64) -> Result<Vec<PrThread>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM pr_threads WHERE feature_id = ?1 ORDER BY id",
                PrThread::COLUMNS
            ),
            [feature_id],
            PrThread::from_row,
        )
    }

    pub fn get_pr_thread(&self, id: i64) -> Result<PrThread> {
        query_one(
            &self.conn,
            &format!("SELECT {} FROM pr_threads WHERE id = ?1", PrThread::COLUMNS),
            [id],
            PrThread::from_row,
            || format!("スレッド #{id}"),
        )
    }

    /// Main session に知らせた（今のコメントの数を覚える。これより増えたら、また新しい）。
    pub fn mark_pr_threads_notified(&self, feature_id: i64) -> Result<()> {
        for t in self.pr_threads(feature_id)? {
            self.conn.execute(
                "UPDATE pr_threads SET notified = ?2 WHERE id = ?1",
                params![t.id, t.comment_count()],
            )?;
        }
        Ok(())
    }

    /// 自分の返信を送った: そのスレッドのコメントが 1 つ増えたことを覚える（自分の返信を「新しい」にしない）。
    pub fn bump_pr_thread_notified(&self, id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE pr_threads SET notified = notified + 1 WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    /// 下書きを足す。返信は同じスレッドの開いている下書きがあれば書き直す。
    pub fn add_pr_draft(&self, d: &NewPrDraft) -> Result<PrDraft> {
        let body = d.body.trim();
        if d.attachments.len() > crate::pr_assets::ASSET_MAX_COUNT {
            return Err(Error::Invalid(format!(
                "添付する画像が多すぎます（1 件 {} 枚まで）",
                crate::pr_assets::ASSET_MAX_COUNT
            )));
        }
        let atts = serde_json::to_string(&d.attachments).unwrap_or_else(|_| "[]".into());
        if body.is_empty() && d.kind != Some(DraftKind::Create) && d.attachments.is_empty() {
            return Err(Error::Invalid("本文が空です".into()));
        }
        if body.chars().count() > DRAFT_MAX_CHARS {
            return Err(Error::Invalid(format!(
                "本文が長すぎます（{DRAFT_MAX_CHARS} 文字まで）"
            )));
        }
        let kind = d.kind.unwrap_or(DraftKind::Comment);
        if kind == DraftKind::Create && d.title.trim().is_empty() {
            return Err(Error::Invalid("PR のタイトルが空です".into()));
        }
        let now = now_ms();
        if let Some(found) = self.list_pr_drafts(d.feature_id)?.into_iter().find(|x| {
            x.state.is_open()
                && x.kind == kind
                && match kind {
                    DraftKind::Reply => x.thread_id == d.thread_id,
                    DraftKind::Create => true,
                    DraftKind::Comment => false,
                }
        }) {
            self.conn.execute(
                "UPDATE pr_drafts SET body = ?2, title = ?3, resolve = ?4, base = ?5, draft_pr = ?6, epic_id = COALESCE(?7, epic_id),
                     state = 'draft', result = NULL, author = ?8, updated_at = ?9, attachments = ?10, assets = NULL WHERE id = ?1",
                params![
                    found.id,
                    body,
                    d.title.trim(),
                    d.resolve as i64,
                    d.base,
                    d.draft_pr as i64,
                    d.epic_id,
                    d.author,
                    now,
                    atts
                ],
            )?;
            return self.get_pr_draft(found.id);
        }
        self.conn.execute(
            "INSERT INTO pr_drafts (feature_id, epic_id, kind, thread_id, title, body, resolve, base, draft_pr, state, author, created_at, updated_at, attachments)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'draft', ?10, ?11, ?11, ?12)",
            params![
                d.feature_id,
                d.epic_id,
                kind.as_str(),
                d.thread_id,
                d.title.trim(),
                body,
                d.resolve as i64,
                d.base,
                d.draft_pr as i64,
                d.author,
                now,
                atts
            ],
        )?;
        self.get_pr_draft(self.conn.last_insert_rowid())
    }

    pub fn get_pr_draft(&self, id: i64) -> Result<PrDraft> {
        query_one(
            &self.conn,
            &format!("SELECT {} FROM pr_drafts WHERE id = ?1", PrDraft::COLUMNS),
            [id],
            PrDraft::from_row,
            || format!("下書き #{id}"),
        )
    }

    /// フィーチャーブランチの下書き（古い順）。
    pub fn list_pr_drafts(&self, feature_id: i64) -> Result<Vec<PrDraft>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM pr_drafts WHERE feature_id = ?1 ORDER BY id",
                PrDraft::COLUMNS
            ),
            [feature_id],
            PrDraft::from_row,
        )
    }

    /// すべての下書き（画面の一覧用。古い順）。
    pub fn all_pr_drafts(&self) -> Result<Vec<PrDraft>> {
        query_list(
            &self.conn,
            &format!("SELECT {} FROM pr_drafts ORDER BY id", PrDraft::COLUMNS),
            [],
            PrDraft::from_row,
        )
    }

    /// 下書きの状態と結果を変える。`approved` は画面の承認（`approve_pr_drafts`）からだけ。
    pub fn set_pr_draft_state(
        &self,
        id: i64,
        state: DraftState,
        result: Option<&str>,
    ) -> Result<()> {
        if state == DraftState::Approved {
            return Err(Error::Invalid(
                "承認は画面の承認の窓からだけできます".into(),
            ));
        }
        self.conn.execute(
            "UPDATE pr_drafts SET state = ?2, result = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, state.as_str(), result, now_ms()],
        )?;
        Ok(())
    }

    /// 下書きを 1 件だけ送らない（取り下げ）にする。まだ送っていないもの（下書き・送れなかった）だけ。
    /// 承認済み（送っている途中）・送信済み・取り下げ済みは断る。画面の「削除」と Main session の `pr_draft_withdraw` から。
    pub fn withdraw_pr_draft(&self, id: i64, reason: &str) -> Result<PrDraft> {
        let d = self.get_pr_draft(id)?;
        let refuse = |label: &str| {
            Err(Error::Invalid(format!(
                "下書き #{id} は{label}なので取り消せません"
            )))
        };
        match d.state {
            DraftState::Draft | DraftState::Failed => {}
            DraftState::Approved => return refuse("承認済み（送っている途中）"),
            DraftState::Sent => return refuse("送信済み"),
            DraftState::Dropped => return refuse("もう取り下げ済み"),
        }
        let reason = reason.trim();
        // 読んだ後に送り始めていたら変えない（状態を条件にして書く）
        let n = self.conn.execute(
            "UPDATE pr_drafts SET state = 'dropped', result = ?2, updated_at = ?3 WHERE id = ?1 AND state IN ('draft', 'failed')",
            params![
                id,
                if reason.is_empty() { None } else { Some(reason) },
                now_ms()
            ],
        )?;
        if n == 0 {
            let now = self.get_pr_draft(id)?;
            return refuse(now.state.label());
        }
        self.get_pr_draft(id)
    }

    /// 人間が画面で承認した（下書きを承認済みにし、ccc2 本体への送る頼みを置く）。
    /// 返信・コメントは `github.send:<feature>`、PR の作成は `github.create:<draft>`。
    pub fn approve_pr_drafts(&self, feature_id: i64, ids: &[i64], push: bool) -> Result<()> {
        let drafts = self.list_pr_drafts(feature_id)?;
        let now = now_ms();
        let tx = self.tx()?;
        let mut send = vec![];
        for id in ids {
            let Some(d) = drafts.iter().find(|d| d.id == *id) else {
                return Err(Error::NotFound(format!("下書き #{id}")));
            };
            if !d.state.is_open() {
                return Err(Error::Invalid(format!(
                    "下書き #{id} は{}なので承認できません",
                    d.state.label()
                )));
            }
            tx.execute(
                "UPDATE pr_drafts SET state = 'approved', result = NULL, updated_at = ?2 WHERE id = ?1",
                params![id, now],
            )?;
            if d.kind == DraftKind::Create {
                tx.execute(
                    "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
                    params![format!("{GH_CREATE}{id}"), now.to_string()],
                )?;
            } else {
                send.push(*id);
            }
        }
        if !send.is_empty() || push {
            let req = SendRequest {
                push,
                drafts: send,
                at: now,
            };
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
                params![
                    format!("{GH_SEND}{feature_id}"),
                    serde_json::to_string(&req).unwrap_or_default()
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// review_fix の Epic の対象のスレッド（空ならすべての未解決）。
    pub fn epic_pr_threads(&self, epic_id: i64) -> Result<Vec<i64>> {
        Ok(self
            .get_meta(&format!("{EPIC_PR_THREADS}{epic_id}"))?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default())
    }

    pub fn set_epic_pr_threads(&self, epic_id: i64, ids: &[i64]) -> Result<()> {
        let key = format!("{EPIC_PR_THREADS}{epic_id}");
        if ids.is_empty() {
            return self.delete_meta(&key);
        }
        self.set_meta(&key, &serde_json::to_string(ids).unwrap_or_default())
    }

    /// review_fix の Epic の当て先のフィーチャーブランチ。
    pub fn review_fix_feature(&self, epic_id: i64) -> Result<Option<Feature>> {
        let e = self.get_epic(epic_id)?;
        if !e.review_fix {
            return Ok(None);
        }
        let (Some(pid), Some(name)) = (e.project_id, e.base_branch.as_deref()) else {
            return Ok(None);
        };
        self.project_feature(pid, name)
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
        let f = b
            .add_feature(&NewFeature {
                project_id: Some(p.id),
                repo: "/src/p".into(),
                name: "feat/a".into(),
                ..Default::default()
            })
            .unwrap();
        (b, p.id, f.id)
    }

    fn th(node: &str, resolved: bool, n: usize) -> ThreadIn {
        ThreadIn {
            node_id: node.into(),
            path: "src/a.rs".into(),
            line: Some(3),
            resolved,
            outdated: false,
            can_reply: true,
            can_resolve: true,
            diff_hunk: String::new(),
            comments: serde_json::Value::Array(
                (0..n)
                    .map(|i| serde_json::json!({"id": 100 + i, "author": "r", "body": "x", "created_at": ""}))
                    .collect(),
            ),
        }
    }

    #[test]
    fn settings_default_off_and_round_trip() {
        let (b, pid, _) = setup();
        let g = b.project_github(pid).unwrap();
        assert!(!g.enabled && !g.polling_on() && !g.replies_on() && !g.push_on() && !g.create_on());
        assert_eq!(g.source(), "default");
        let g = GithubSettings {
            enabled: true,
            polling: true,
            interval_sec: 5,
            repo: "example-org/example-repo".into(),
            ..Default::default()
        };
        b.set_project_github(pid, &g).unwrap();
        let g2 = b.project_github(pid).unwrap();
        assert_eq!(g2, g);
        assert_eq!(g2.interval(), 30);
        let bad = GithubSettings {
            repo: "nope".into(),
            ..Default::default()
        };
        assert!(b.set_project_github(pid, &bad).is_err());
    }

    #[test]
    fn threads_get_stable_numbers_and_new_marks() {
        let (b, _, f) = setup();
        let new = b
            .sync_pr_threads(f, &[th("A", false, 1), th("B", true, 1)])
            .unwrap();
        assert_eq!(new.len(), 1);
        let a = b.pr_threads(f).unwrap()[0].clone();
        assert_eq!(a.first_comment_id(), Some(100));
        b.mark_pr_threads_notified(f).unwrap();
        assert!(
            b.sync_pr_threads(f, &[th("A", false, 1)])
                .unwrap()
                .is_empty()
        );
        // 返信が付いた
        let new = b.sync_pr_threads(f, &[th("A", false, 2)]).unwrap();
        assert_eq!(new, vec![a.id]);
        // 自分の返信を送ったら「新しい」にしない
        b.mark_pr_threads_notified(f).unwrap();
        b.bump_pr_thread_notified(a.id).unwrap();
        assert!(
            b.sync_pr_threads(f, &[th("A", false, 3)])
                .unwrap()
                .is_empty()
        );
        assert_eq!(b.get_pr_thread(a.id).unwrap().node_id, "A");
    }

    #[test]
    fn drafts_are_rewritten_and_only_approved_by_the_screen() {
        let (b, _, f) = setup();
        let d = b
            .add_pr_draft(&NewPrDraft {
                feature_id: f,
                epic_id: Some(3),
                kind: Some(DraftKind::Reply),
                thread_id: Some(1),
                body: "直しました".into(),
                author: "epic-3".into(),
                ..Default::default()
            })
            .unwrap();
        let d2 = b
            .add_pr_draft(&NewPrDraft {
                feature_id: f,
                kind: Some(DraftKind::Reply),
                thread_id: Some(1),
                body: "直しました（abc）".into(),
                resolve: true,
                author: "epic-3".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(d.id, d2.id);
        assert!(d2.resolve && d2.epic_id == Some(3));
        assert!(
            b.set_pr_draft_state(d.id, DraftState::Approved, None)
                .is_err()
        );
        assert!(b.list_meta(GH_SEND).unwrap().is_empty());
        b.approve_pr_drafts(f, &[d.id], true).unwrap();
        assert_eq!(b.get_pr_draft(d.id).unwrap().state, DraftState::Approved);
        let req: SendRequest =
            serde_json::from_str(&b.get_meta(&format!("{GH_SEND}{f}")).unwrap().unwrap()).unwrap();
        assert!(req.push && req.drafts == vec![d.id]);
        // 承認済みは承認し直せない
        assert!(b.approve_pr_drafts(f, &[d.id], false).is_err());
        let c = b
            .add_pr_draft(&NewPrDraft {
                feature_id: f,
                kind: Some(DraftKind::Create),
                title: "T".into(),
                body: String::new(),
                base: Some("main".into()),
                author: "main".into(),
                ..Default::default()
            })
            .unwrap();
        b.approve_pr_drafts(f, &[c.id], false).unwrap();
        assert!(
            b.get_meta(&format!("{GH_CREATE}{}", c.id))
                .unwrap()
                .is_some()
        );
        assert!(
            b.add_pr_draft(&NewPrDraft {
                feature_id: f,
                body: " ".into(),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn withdraw_drops_only_one_unsent_draft() {
        let (b, _, f) = setup();
        let add = |body: &str| {
            b.add_pr_draft(&NewPrDraft {
                feature_id: f,
                kind: Some(DraftKind::Comment),
                body: body.into(),
                author: "epic-3".into(),
                ..Default::default()
            })
            .unwrap()
            .id
        };
        let (a, c, s, ap, fl) = (
            add("古い"),
            add("新しい"),
            add("送った"),
            add("送信中"),
            add("失敗"),
        );
        b.set_pr_draft_state(s, DraftState::Sent, Some("https://example.invalid/1"))
            .unwrap();
        b.approve_pr_drafts(f, &[ap], false).unwrap();
        b.set_pr_draft_state(fl, DraftState::Failed, Some("失敗（架空）"))
            .unwrap();
        // 1 件だけ取り下げになり、ほかは変わらない
        let d = b.withdraw_pr_draft(a, "人間が削除しました").unwrap();
        assert_eq!(
            (d.state, d.result.as_deref()),
            (DraftState::Dropped, Some("人間が削除しました"))
        );
        assert_eq!(b.get_pr_draft(c).unwrap().state, DraftState::Draft);
        // 送れなかったものは取り消せる
        assert_eq!(
            b.withdraw_pr_draft(fl, "").unwrap().state,
            DraftState::Dropped
        );
        // 送った・送っている途中・取り下げ済みは断る
        for (id, word) in [(s, "送信済み"), (ap, "送っている途中"), (a, "取り下げ済み")]
        {
            let e = b.withdraw_pr_draft(id, "x").unwrap_err().to_string();
            assert!(e.contains(word), "{e}");
        }
        assert_eq!(b.get_pr_draft(s).unwrap().state, DraftState::Sent);
        assert_eq!(b.get_pr_draft(ap).unwrap().state, DraftState::Approved);
        assert!(b.withdraw_pr_draft(999, "x").is_err());
    }

    #[test]
    fn pr_read_round_trip_and_epic_threads() {
        let (b, _, f) = setup();
        assert!(b.pr_read(f).unwrap().is_none());
        let r = PrRead {
            feature_id: f,
            repo: "o/r".into(),
            number: 19,
            state: "open".into(),
            ..Default::default()
        };
        b.save_pr_read(&r).unwrap();
        assert_eq!(b.pr_read(f).unwrap().unwrap().number, 19);
        b.set_epic_pr_threads(7, &[1, 2]).unwrap();
        assert_eq!(b.epic_pr_threads(7).unwrap(), vec![1, 2]);
        b.set_epic_pr_threads(7, &[]).unwrap();
        assert!(b.epic_pr_threads(7).unwrap().is_empty());
    }
}
