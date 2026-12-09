//! plugin を入れる・外す依頼（Main session の道具が作り、人間が画面で承認・拒否する）。
//!
//! - 状態: open（確認待ち）→ approved（承認。ccc2 が作業中）→ done / failed、または rejected・withdrawn
//! - 承認・拒否・結果は、Main session へ [ccc] の知らせで届ける（送信待ちに入れる）
//! - 入れた・外した後に、動いている Main session を起動し直すかは人間に聞く（D9）。聞いた答えを `restart` に残す

use crate::db::{query_list, query_one};
use crate::{Board, Error, Result, now_ms};
use rusqlite::{Row, params};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PluginOp {
    Install,
    Remove,
    /// 登録一覧のバージョンを上げる（update.rs）
    Update,
}

impl PluginOp {
    pub fn as_str(self) -> &'static str {
        match self {
            PluginOp::Install => "install",
            PluginOp::Remove => "remove",
            PluginOp::Update => "update",
        }
    }
    pub fn parse(s: &str) -> Option<PluginOp> {
        match s {
            "install" => Some(PluginOp::Install),
            "remove" => Some(PluginOp::Remove),
            "update" => Some(PluginOp::Update),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            PluginOp::Install => "追加",
            PluginOp::Remove => "解除",
            PluginOp::Update => "更新",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RequestState {
    Open,
    Approved,
    Done,
    Failed,
    Rejected,
    Withdrawn,
}

impl RequestState {
    pub fn as_str(self) -> &'static str {
        match self {
            RequestState::Open => "open",
            RequestState::Approved => "approved",
            RequestState::Done => "done",
            RequestState::Failed => "failed",
            RequestState::Rejected => "rejected",
            RequestState::Withdrawn => "withdrawn",
        }
    }
    pub fn parse(s: &str) -> RequestState {
        match s {
            "approved" => RequestState::Approved,
            "done" => RequestState::Done,
            "failed" => RequestState::Failed,
            "rejected" => RequestState::Rejected,
            "withdrawn" => RequestState::Withdrawn,
            _ => RequestState::Open,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            RequestState::Open => "確認待ち",
            RequestState::Approved => "作業中",
            RequestState::Done => "済み",
            RequestState::Failed => "失敗",
            RequestState::Rejected => "拒否",
            RequestState::Withdrawn => "取り下げ",
        }
    }
}

/// 依頼。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PluginRequest {
    pub id: i64,
    pub op: PluginOp,
    /// `name@marketplace`
    pub plugin: String,
    /// 出す先（main / worker / both。外すときは空）
    pub target: String,
    /// 頼んだ理由（Main session が書く）
    pub reason: String,
    /// どこで見つけたか（catalog / account / marketplace。外すときは空。更新のときは update::UpdatePlan の JSON）
    pub source: String,
    /// 人間の確認に出す中身（Markdown。plugin の中身・hooks の全文・同梱の MCP・レベル・起動し直しの要否）
    pub detail: String,
    pub state: RequestState,
    /// 結果・失敗や拒否の理由
    pub result: String,
    /// 起動し直しを聞いた答え（"" = まだ聞いていない / asked / now / later）
    pub restart: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl PluginRequest {
    const COLUMNS: &'static str = "id, op, plugin, target, reason, source, detail, state, result, restart, created_at, updated_at";

    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        Ok(PluginRequest {
            id: r.get(0)?,
            op: PluginOp::parse(&r.get::<_, String>(1)?).unwrap_or(PluginOp::Install),
            plugin: r.get(2)?,
            target: r.get(3)?,
            reason: r.get(4)?,
            source: r.get(5)?,
            detail: r.get(6)?,
            state: RequestState::parse(&r.get::<_, String>(7)?),
            result: r.get(8)?,
            restart: r.get(9)?,
            created_at: r.get(10)?,
            updated_at: r.get(11)?,
        })
    }

    /// 「P3」の形の番号。
    pub fn label(&self) -> String {
        format!("P{}", self.id)
    }

    /// 更新の依頼なら、確認のときに決めた中身（新しい本体・バージョン・中身の指紋）。
    pub fn update_plan(&self) -> Option<super::update::UpdatePlan> {
        (self.op == PluginOp::Update)
            .then(|| super::update::UpdatePlan::parse(&self.source))
            .flatten()
    }

    /// 「x を追加」「x を更新（0.1.1 → 0.4.0）」。
    pub fn title(&self) -> String {
        match self.update_plan() {
            Some(p) => format!(
                "{} を更新（{} → {}）",
                self.plugin,
                if p.old_version.is_empty() {
                    "不明"
                } else {
                    &p.old_version
                },
                p.found.version
            ),
            None => format!("{} を{}", self.plugin, self.op.label()),
        }
    }
}

/// 新しい依頼。
#[derive(Debug, Clone, Default)]
pub struct NewPluginRequest {
    pub op: Option<PluginOp>,
    pub plugin: String,
    pub target: String,
    pub reason: String,
    pub source: String,
    pub detail: String,
}

/// 「P3」「p3」「3」から番号を読む。
pub fn parse_request_ref(s: &str) -> Option<i64> {
    let t = s.trim();
    let t = t
        .strip_prefix('P')
        .or_else(|| t.strip_prefix('p'))
        .unwrap_or(t);
    t.parse().ok()
}

impl Board {
    /// 依頼を作る。同じ plugin への確認待ち・作業中の依頼があれば断る。
    pub fn add_plugin_request(&self, n: &NewPluginRequest) -> Result<PluginRequest> {
        let op = n.op.unwrap_or(PluginOp::Install);
        self.transaction(|| {
            if let Some(p) = self
                .plugin_requests_active()?
                .into_iter()
                .find(|p| p.plugin == n.plugin)
            {
                return Err(Error::Invalid(format!(
                    "plugin「{}」には{}の依頼 {} があります（{}）",
                    n.plugin,
                    p.op.label(),
                    p.label(),
                    p.state.label()
                )));
            }
            let now = now_ms();
            self.conn.execute(
                "INSERT INTO plugin_requests (op, plugin, target, reason, source, detail, state, result, restart, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open', '', '', ?7, ?7)",
                params![op.as_str(), n.plugin, n.target, n.reason, n.source, n.detail, now],
            )?;
            self.get_plugin_request(self.conn.last_insert_rowid())
        })
    }

    pub fn get_plugin_request(&self, id: i64) -> Result<PluginRequest> {
        query_one(
            &self.conn,
            &format!(
                "SELECT {} FROM plugin_requests WHERE id = ?1",
                PluginRequest::COLUMNS
            ),
            [id],
            PluginRequest::from_row,
            || format!("plugin の依頼 P{id}"),
        )
    }

    /// 確認待ち・作業中の依頼（古い順）。
    pub fn plugin_requests_active(&self) -> Result<Vec<PluginRequest>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM plugin_requests WHERE state IN ('open', 'approved') ORDER BY id",
                PluginRequest::COLUMNS
            ),
            [],
            PluginRequest::from_row,
        )
    }

    /// 新しいものから `limit` 件。
    pub fn plugin_requests_recent(&self, limit: i64) -> Result<Vec<PluginRequest>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM plugin_requests ORDER BY id DESC LIMIT ?1",
                PluginRequest::COLUMNS
            ),
            [limit],
            PluginRequest::from_row,
        )
    }

    /// 起動し直しを聞いている依頼（済んだもので、答えがまだのもの）。
    pub fn plugin_restart_questions(&self) -> Result<Vec<PluginRequest>> {
        query_list(
            &self.conn,
            &format!(
                "SELECT {} FROM plugin_requests WHERE state = 'done' AND restart = 'asked' ORDER BY id",
                PluginRequest::COLUMNS
            ),
            [],
            PluginRequest::from_row,
        )
    }

    fn move_plugin_request(
        &self,
        id: i64,
        from: &[RequestState],
        to: RequestState,
        result: &str,
    ) -> Result<PluginRequest> {
        let r = self.get_plugin_request(id)?;
        if !from.contains(&r.state) {
            return Err(Error::Invalid(format!(
                "依頼 {} は{}です（{}にできません）",
                r.label(),
                r.state.label(),
                to.label()
            )));
        }
        self.conn.execute(
            "UPDATE plugin_requests SET state = ?2, result = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, to.as_str(), result, now_ms()],
        )?;
        self.get_plugin_request(id)
    }

    /// 人間が承認した（ccc2 が作業を始める）。
    pub fn approve_plugin_request(&self, id: i64) -> Result<PluginRequest> {
        self.move_plugin_request(id, &[RequestState::Open], RequestState::Approved, "")
    }

    /// 人間が拒否した。Main session に知らせる。
    pub fn reject_plugin_request(
        &self,
        id: i64,
        reason: &str,
        notify: &str,
    ) -> Result<PluginRequest> {
        self.transaction(|| {
            let r = self.move_plugin_request(
                id,
                &[RequestState::Open],
                RequestState::Rejected,
                reason,
            )?;
            let why = if reason.trim().is_empty() {
                String::new()
            } else {
                format!("理由: {}", reason.trim())
            };
            self.enqueue(
                notify,
                &format!(
                    "[ccc] plugin の依頼 {}（{} を{}）を人間が拒否しました。{why}",
                    r.label(),
                    r.plugin,
                    r.op.label()
                ),
            )?;
            Ok(r)
        })
    }

    /// Main session が取り下げる（確認待ちのものだけ）。
    pub fn withdraw_plugin_request(&self, id: i64) -> Result<PluginRequest> {
        self.move_plugin_request(id, &[RequestState::Open], RequestState::Withdrawn, "")
    }

    /// ccc2 が作業を終えた。済んだら起動し直しを聞く印（asked）を付け、Main session に知らせる。
    pub fn finish_plugin_request(
        &self,
        id: i64,
        ok: bool,
        result: &str,
        notify: &str,
    ) -> Result<PluginRequest> {
        self.transaction(|| {
            let to = if ok { RequestState::Done } else { RequestState::Failed };
            let r = self.move_plugin_request(id, &[RequestState::Approved], to, result)?;
            if ok {
                self.conn.execute(
                    "UPDATE plugin_requests SET restart = 'asked' WHERE id = ?1",
                    [id],
                )?;
            }
            let text = if ok {
                format!(
                    "[ccc] plugin の依頼 {}（{} を{}）を人間が承認し、ccc2 が済ませました。{} \
                     動いている Main session に効かせるには起動し直しが要ります。起動し直すかは画面で人間に聞いています（Epic Agent は次に起動するときから効きます）。",
                    r.label(),
                    r.plugin,
                    r.op.label(),
                    result
                )
            } else {
                format!(
                    "[ccc] plugin の依頼 {}（{} を{}）は人間が承認しましたが、失敗しました: {result}",
                    r.label(),
                    r.plugin,
                    r.op.label()
                )
            };
            self.enqueue(notify, &text)?;
            self.get_plugin_request(id)
        })
    }

    /// 起動し直しの答え（now / later）を残す。
    pub fn answer_plugin_restart(&self, id: i64, now: bool) -> Result<PluginRequest> {
        self.conn.execute(
            "UPDATE plugin_requests SET restart = ?2, updated_at = ?3 WHERE id = ?1 AND restart = 'asked'",
            params![id, if now { "now" } else { "later" }, now_ms()],
        )?;
        self.get_plugin_request(id)
    }
}
