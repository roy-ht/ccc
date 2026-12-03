//! GitHub の REST・GraphQL の読み書き（5・6 章）。
//!
//! - 読みは ETag を覚えて `If-None-Match` を付ける（304 は rate limit に数えない）
//! - 401 は 1 度だけトークンを取り直して送り直す。それでも 401 なら再ログインが要る印を付ける（3.3 章）
//! - 403・429 は rate limit か権限の不足かを見分ける（3.4・3.6 章）
//! - 403 のうち、トークンが取り消された・組織の SSO（SAML）で止められたと分かるものは、401 と同じく
//!   1 度だけトークンを捨てて取り直して送り直す（ふつうの権限の不足では取り直さない）
//! - エラーの文にトークン・Authorization を入れない

use crate::http::{Method, Request, Response, Transport};
use crate::remote::Repo;
use crate::secret::{Token, redact};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;

/// 403 の文が、トークンの取り消し・組織の SSO（SAML）で止められたことを示すか
/// （例: "Resource protected by organization SAML enforcement. Your token's access was revoked…"）。
/// ふつうの権限の不足（"Resource not accessible by integration" など）は当たらない。
pub fn token_revoked(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("saml") || m.contains("revoked") || m.contains("single sign-on")
}

/// トークンの出し入れ（取り方の名前ごと。試験では差し替える）。
pub trait Auth {
    fn token(&self) -> Result<Token, ApiError>;
    /// 401（またはトークンの取り消しの 403）を受けた: 覚えたトークンを捨てる
    fn invalidate(&self);
    /// 取り直しても 401: 再ログインが要る
    fn needs_login(&self);
    /// 応答の見出しで期限が分かった
    fn learn_expiry(&self, _exp_ms: i64) {}
    /// 取り直しても、トークンの取り消し・組織の SSO（SAML）の 403 が続いた（`sso_url` は
    /// `X-GitHub-SSO` の見出しにあった認可の URL）。取り方を止めて、ログインし直しを促す
    fn revoked(&self, _sso_url: Option<&str>) {}
}

/// `X-GitHub-SSO` の見出し（例: `required; url=https://github.com/orgs/example-org/sso?authorization_request=…`）
/// から、組織の SSO の認可の URL を取り出す。https でないものは捨てる。
pub fn sso_url(header: &str) -> Option<String> {
    header
        .split(';')
        .map(str::trim)
        .find_map(|p| p.strip_prefix("url="))
        .map(|u| u.trim().trim_matches('"').to_string())
        .filter(|u| u.starts_with("https://") && !u.contains(char::is_whitespace))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// トークンを取れない（取り方の失敗。文は伏せ字済み）
    Token(String),
    /// 取り直しても 401
    Unauthorized,
    /// 権限が足りない（要る権限は `X-Accepted-GitHub-Permissions` から）
    Forbidden {
        needed: Option<String>,
        message: String,
    },
    /// rate limit（この時刻まで待つ。ミリ秒）
    RateLimited {
        until: i64,
    },
    NotFound,
    /// 422 など（GitHub の文）
    Rejected {
        status: u16,
        message: String,
    },
    /// つながらない・時間切れ
    Transport(String),
    /// 応答を読めない
    Parse(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Token(m) => write!(f, "GitHub のトークンを取れません（{m}）"),
            ApiError::Unauthorized => {
                write!(f, "GitHub の認証が通りません（再ログインが要ります）")
            }
            ApiError::Forbidden { needed, message } => {
                write!(f, "権限が足りません（{message}）")?;
                if let Some(n) = needed {
                    write!(f, "。要る権限: {n}")?;
                }
                if token_revoked(message) {
                    write!(
                        f,
                        "。トークンが取り消されたか、組織の SSO（SAML）の認可が済んでいません。\
                         ghtkn の取り方なら、画面の「ログインし直す（revoke → auth）」で古いトークンを捨てて\
                         取り直してください（出てくるコードを GitHub に入れ、組織の SSO も認可します）。\
                         ほかの取り方なら、組織の SSO の認可を済ませるか、トークンを作り直してから\
                         画面の「トークンを取り直す」を押してください"
                    )?;
                }
                Ok(())
            }
            ApiError::RateLimited { .. } => {
                write!(f, "GitHub の rate limit に達しました（待っています）")
            }
            ApiError::NotFound => write!(
                f,
                "見つかりません（リポジトリ・PR が無いか、読む権限がありません）"
            ),
            ApiError::Rejected { status, message } => {
                write!(f, "GitHub が断りました（HTTP {status}: {message}）")
            }
            ApiError::Transport(m) => write!(f, "GitHub につながりません（{m}）"),
            ApiError::Parse(m) => write!(f, "GitHub の応答を読めません（{m}）"),
        }
    }
}

/// ETag と、その時の本文（URL ごと）。メモリにだけ持つ。
#[derive(Default)]
pub struct Etags {
    map: Mutex<HashMap<String, (String, Value)>>,
}

impl Etags {
    pub fn new() -> Etags {
        Etags::default()
    }
    pub fn len(&self) -> usize {
        self.map.lock().unwrap().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// PR の状態（`GET /pulls/{n}`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PrInfo {
    pub number: i64,
    /// open / closed
    pub state: String,
    pub merged: bool,
    pub draft: bool,
    pub title: String,
    pub url: String,
    pub head_ref: String,
    pub head_sha: String,
    pub base_ref: String,
    pub author: String,
    /// PR の説明
    pub body: String,
    /// 先頭のブランチ（fork なら `owner:branch`）
    pub head_label: String,
    /// base の先頭のコミット
    pub base_sha: String,
    /// 衝突なくマージできるか（GitHub が計算中なら None）
    pub mergeable: Option<bool>,
    /// clean / dirty（衝突）/ blocked / behind / unstable / has_hooks / draft / unknown（計算中）
    pub mergeable_state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub id: i64,
    pub author: String,
    /// APPROVED / CHANGES_REQUESTED / COMMENTED / DISMISSED / PENDING
    pub state: String,
    pub body: String,
    pub submitted_at: String,
}

/// 会話欄のコメント（`GET /issues/{n}/comments`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueComment {
    pub id: i64,
    pub author: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadComment {
    /// REST のコメントの id（返信の宛先に使う）
    pub id: i64,
    pub author: String,
    pub body: String,
    pub created_at: String,
}

/// レビューのスレッド（GraphQL の reviewThreads）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub node_id: String,
    pub path: String,
    pub line: Option<i64>,
    pub resolved: bool,
    pub outdated: bool,
    pub can_reply: bool,
    pub can_resolve: bool,
    pub diff_hunk: String,
    pub comments: Vec<ThreadComment>,
}

/// 送るレビュー（`POST /pulls/{n}/reviews` の中身）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReviewOut {
    pub commit_id: String,
    pub body: String,
    /// APPROVE / REQUEST_CHANGES / COMMENT
    pub event: String,
    pub comments: Vec<ReviewCommentOut>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewCommentOut {
    pub path: String,
    pub line: i64,
    /// RIGHT / LEFT
    pub side: String,
    pub start_line: Option<i64>,
    pub body: String,
}

/// 書いた結果（作ったものの id と URL）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    pub id: i64,
    pub url: String,
    pub number: Option<i64>,
}

/// 権限の確かめの結果（3.4 章）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Check {
    pub kind: String,
    pub expires_at: Option<i64>,
    /// classic のスコープ（gho_・ghp_ のときだけ）
    pub scopes: Option<String>,
    pub repo_ok: bool,
    pub pr_ok: Option<bool>,
    pub can_push: Option<bool>,
}

pub struct Api<'a> {
    pub transport: &'a dyn Transport,
    pub auth: &'a dyn Auth,
    pub etags: &'a Etags,
    pub now_ms: i64,
}

const VERSION: &str = "2022-11-28";

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

fn login(v: &Value) -> String {
    v["login"].as_str().unwrap_or("ghost").to_string()
}

/// GraphQL の作者の名前。bot は REST と同じく `<名前>[bot]` にそろえる（GraphQL は `[bot]` を付けずに返す）。
fn graphql_login(v: &Value) -> String {
    let l = login(v);
    if v["__typename"].as_str() == Some("Bot") && !l.ends_with("[bot]") {
        format!("{l}[bot]")
    } else {
        l
    }
}

impl<'a> Api<'a> {
    fn build(
        &self,
        method: Method,
        url: &str,
        body: Option<String>,
        token: &Token,
        etag: Option<&str>,
    ) -> Request {
        let mut headers = vec![
            ("Authorization".into(), format!("Bearer {}", token.secret())),
            ("Accept".into(), "application/vnd.github+json".into()),
            ("User-Agent".into(), "ccc2".into()),
            ("X-GitHub-Api-Version".into(), VERSION.into()),
        ];
        if let Some(e) = etag {
            headers.push(("If-None-Match".into(), e.into()));
        }
        if body.is_some() {
            headers.push(("Content-Type".into(), "application/json".into()));
        }
        Request {
            method,
            url: url.into(),
            headers,
            body,
        }
    }

    /// 送る（401 と、トークンの取り消しの 403 なら 1 度だけ取り直して送り直す）。2xx・304 以外はエラーにする。
    fn send(
        &self,
        method: Method,
        url: &str,
        body: Option<String>,
        etag: Option<&str>,
    ) -> Result<(Response, Token), ApiError> {
        let mut retried = false;
        loop {
            let token = self.auth.token()?;
            let req = self.build(method, url, body.clone(), &token, etag);
            let res = self
                .transport
                .send(&req)
                .map_err(|e| ApiError::Transport(redact(&e)))?;
            if let Some(exp) = res
                .header("github-authentication-token-expiration")
                .and_then(parse_expiry_header)
            {
                self.auth.learn_expiry(exp);
            }
            if res.status == 401 {
                if retried {
                    self.auth.needs_login();
                    return Err(ApiError::Unauthorized);
                }
                self.auth.invalidate();
                retried = true;
                continue;
            }
            if (200..300).contains(&res.status) || res.status == 304 {
                return Ok((res, token));
            }
            let err = self.error(&res);
            // 取り消されたトークン（SAML の取り消しなど）を期限まで使い続けないよう、1 度だけ取り直す。
            // rate limit は `error` が先に見分けるので、ここに来るのは rate limit でない 403 だけ
            if let ApiError::Forbidden { message, .. } = &err
                && (token_revoked(message) || res.header("x-github-sso").is_some())
            {
                if !retried {
                    self.auth.invalidate();
                    retried = true;
                    continue;
                }
                // 取り直しても同じ: 取り方に知らせる（ghtkn なら revoke → auth でログインし直す）
                self.auth
                    .revoked(res.header("x-github-sso").and_then(sso_url).as_deref());
            }
            return Err(err);
        }
    }

    fn error(&self, res: &Response) -> ApiError {
        let msg = serde_json::from_slice::<Value>(&res.body)
            .ok()
            .and_then(|v| v["message"].as_str().map(str::to_string))
            .unwrap_or_default();
        let msg = redact(&msg);
        let remaining = res
            .header("x-ratelimit-remaining")
            .and_then(|v| v.trim().parse::<i64>().ok());
        let retry_after = res
            .header("retry-after")
            .and_then(|v| v.trim().parse::<i64>().ok());
        let reset = res
            .header("x-ratelimit-reset")
            .and_then(|v| v.trim().parse::<i64>().ok());
        let limited = res.status == 429
            || (res.status == 403
                && (remaining == Some(0)
                    || retry_after.is_some()
                    || msg.to_ascii_lowercase().contains("rate limit")));
        if limited {
            let until = match (retry_after, reset) {
                (Some(r), _) => self.now_ms + r * 1000,
                (None, Some(t)) => t * 1000,
                _ => self.now_ms + 60_000,
            };
            return ApiError::RateLimited { until };
        }
        match res.status {
            403 => ApiError::Forbidden {
                needed: res
                    .header("x-accepted-github-permissions")
                    .map(str::to_string),
                message: msg,
            },
            404 => ApiError::NotFound,
            _ => ApiError::Rejected {
                status: res.status,
                message: msg,
            },
        }
    }

    fn parse(res: &Response) -> Result<Value, ApiError> {
        serde_json::from_slice(&res.body).map_err(|e| ApiError::Parse(e.to_string()))
    }

    /// ETag 付きで読む。（本文, 前から変わったか）を返す。複数のページがあるものは ETag を使わず読み直す。
    /// GitHub の ETag はトークンごとに変わるので、トークンを替えた直後の 1 回は 200 になる。
    fn get_cached(&self, url: &str) -> Result<(Value, bool), ApiError> {
        let cached = self.etags.map.lock().unwrap().get(url).cloned();
        let (res, _) = self.send(
            Method::Get,
            url,
            None,
            cached.as_ref().map(|(e, _)| e.as_str()),
        )?;
        if res.status == 304
            && let Some((_, body)) = cached
        {
            return Ok((body, false));
        }
        let first = Self::parse(&res)?;
        let etag = res.header("etag").map(str::to_string);
        let mut next = res.header("link").and_then(next_link);
        let v = match first {
            Value::Array(mut all) if next.is_some() => {
                let mut pages = 1;
                while let Some(u) = next.take() {
                    let (r, _) = self.send(Method::Get, &u, None, None)?;
                    if let Value::Array(items) = Self::parse(&r)? {
                        all.extend(items);
                    }
                    pages += 1;
                    if pages < 20 {
                        next = r.header("link").and_then(next_link);
                    }
                }
                // 複数のページ: 最初のページの ETag だけでは変化が分からないので覚えない
                self.etags.map.lock().unwrap().remove(url);
                return Ok((Value::Array(all), true));
            }
            v => v,
        };
        let changed = cached.as_ref().is_none_or(|(_, b)| *b != v);
        let mut m = self.etags.map.lock().unwrap();
        match etag {
            Some(e) => {
                m.insert(url.to_string(), (e, v.clone()));
            }
            None => {
                m.remove(url);
            }
        }
        Ok((v, changed))
    }

    /// `GET /pulls/{n}`。
    pub fn pull(&self, repo: &Repo, number: i64) -> Result<(PrInfo, bool), ApiError> {
        let (v, changed) = self.get_cached(&repo.rest(&format!("/pulls/{number}")))?;
        Ok((pr_info(&v), changed))
    }

    /// `GET /compare/{base}...{head}` の status（identical / ahead / behind / diverged）。
    /// 前の先頭から今の先頭へ、履歴が続いているか（force push でないか）を見るのに使う。
    pub fn compare_status(&self, repo: &Repo, base: &str, head: &str) -> Result<String, ApiError> {
        let (res, _) = self.send(
            Method::Get,
            &repo.rest(&format!("/compare/{base}...{head}?per_page=1")),
            None,
            None,
        )?;
        Ok(s(&Self::parse(&res)?["status"]))
    }

    /// `GET /pulls/{n}/reviews`。
    pub fn reviews(&self, repo: &Repo, number: i64) -> Result<(Vec<Review>, bool), ApiError> {
        let (v, changed) =
            self.get_cached(&repo.rest(&format!("/pulls/{number}/reviews?per_page=100")))?;
        let list = v
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|r| Review {
                        id: r["id"].as_i64().unwrap_or(0),
                        author: login(&r["user"]),
                        state: s(&r["state"]),
                        body: s(&r["body"]),
                        submitted_at: s(&r["submitted_at"]),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok((list, changed))
    }

    /// `GET /pulls/{n}/comments`（変化を知るためだけに読む。中身は GraphQL のスレッドで読む）。
    pub fn review_comments_changed(&self, repo: &Repo, number: i64) -> Result<bool, ApiError> {
        Ok(self
            .get_cached(&repo.rest(&format!("/pulls/{number}/comments?per_page=100")))?
            .1)
    }

    /// `GET /issues/{n}/comments`（会話欄）。
    pub fn issue_comments(
        &self,
        repo: &Repo,
        number: i64,
    ) -> Result<(Vec<IssueComment>, bool), ApiError> {
        let (v, changed) =
            self.get_cached(&repo.rest(&format!("/issues/{number}/comments?per_page=100")))?;
        let list = v
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|c| IssueComment {
                        id: c["id"].as_i64().unwrap_or(0),
                        author: login(&c["user"]),
                        body: s(&c["body"]),
                        created_at: s(&c["created_at"]),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok((list, changed))
    }

    fn graphql(&self, repo: &Repo, query: &str, vars: Value) -> Result<Value, ApiError> {
        let body = json!({"query": query, "variables": vars}).to_string();
        let (res, _) = self.send(Method::Post, &repo.graphql_url(), Some(body), None)?;
        let v = Self::parse(&res)?;
        if let Some(errs) = v["errors"].as_array().filter(|e| !e.is_empty()) {
            let m = errs
                .iter()
                .filter_map(|e| e["message"].as_str())
                .collect::<Vec<_>>()
                .join(" / ");
            let forbidden = errs.iter().any(|e| e["type"].as_str() == Some("FORBIDDEN"));
            return Err(if forbidden {
                ApiError::Forbidden {
                    needed: None,
                    message: redact(&m),
                }
            } else {
                ApiError::Rejected {
                    status: 200,
                    message: redact(&m),
                }
            });
        }
        Ok(v)
    }

    /// レビューのスレッドをすべて読む（GraphQL の reviewThreads。304 が無いので毎回は読まない）。
    pub fn threads(&self, repo: &Repo, number: i64) -> Result<Vec<Thread>, ApiError> {
        let mut out = vec![];
        let mut after: Option<String> = None;
        for _ in 0..20 {
            let v = self.graphql(
                repo,
                THREADS_QUERY,
                json!({"owner": repo.owner, "name": repo.name, "number": number, "after": after}),
            )?;
            let rt = &v["data"]["repository"]["pullRequest"]["reviewThreads"];
            if rt.is_null() {
                return Err(ApiError::NotFound);
            }
            for n in rt["nodes"].as_array().into_iter().flatten() {
                let comments: Vec<ThreadComment> = n["comments"]["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| ThreadComment {
                        id: c["databaseId"].as_i64().unwrap_or(0),
                        author: graphql_login(&c["author"]),
                        body: s(&c["body"]),
                        created_at: s(&c["createdAt"]),
                    })
                    .collect();
                let hunk = n["comments"]["nodes"][0]["diffHunk"].as_str().unwrap_or("");
                out.push(Thread {
                    node_id: s(&n["id"]),
                    path: s(&n["path"]),
                    line: n["line"].as_i64().or_else(|| n["originalLine"].as_i64()),
                    resolved: n["isResolved"].as_bool().unwrap_or(false),
                    outdated: n["isOutdated"].as_bool().unwrap_or(false),
                    can_reply: n["viewerCanReply"].as_bool().unwrap_or(false),
                    can_resolve: n["viewerCanResolve"].as_bool().unwrap_or(false),
                    diff_hunk: tail_lines(hunk, 8),
                    comments,
                });
            }
            if rt["pageInfo"]["hasNextPage"].as_bool() == Some(true) {
                after = rt["pageInfo"]["endCursor"].as_str().map(str::to_string);
            } else {
                break;
            }
        }
        Ok(out)
    }

    /// スレッドへ返信する（REST。`comment_id` はスレッドの先頭のコメント）。
    pub fn reply(
        &self,
        repo: &Repo,
        number: i64,
        comment_id: i64,
        body: &str,
    ) -> Result<Created, ApiError> {
        let (res, _) = self.send(
            Method::Post,
            &repo.rest(&format!("/pulls/{number}/comments/{comment_id}/replies")),
            Some(json!({"body": body}).to_string()),
            None,
        )?;
        let v = Self::parse(&res)?;
        Ok(Created {
            id: v["id"].as_i64().unwrap_or(0),
            url: s(&v["html_url"]),
            number: None,
        })
    }

    /// JSON を POST して応答の JSON を返す（画像を上げる Git Data API など）。
    pub fn post_json(&self, url: &str, body: &Value) -> Result<Value, ApiError> {
        let (res, _) = self.send(Method::Post, url, Some(body.to_string()), None)?;
        Self::parse(&res)
    }

    /// 会話欄へコメントする。
    pub fn comment(&self, repo: &Repo, number: i64, body: &str) -> Result<Created, ApiError> {
        let (res, _) = self.send(
            Method::Post,
            &repo.rest(&format!("/issues/{number}/comments")),
            Some(json!({"body": body}).to_string()),
            None,
        )?;
        let v = Self::parse(&res)?;
        Ok(Created {
            id: v["id"].as_i64().unwrap_or(0),
            url: s(&v["html_url"]),
            number: None,
        })
    }

    /// スレッドを解決済みにする（GraphQL の resolveReviewThread）。
    pub fn resolve(&self, repo: &Repo, thread_node_id: &str) -> Result<(), ApiError> {
        let v = self.graphql(
            repo,
            "mutation($id:ID!){resolveReviewThread(input:{threadId:$id}){thread{isResolved}}}",
            json!({"id": thread_node_id}),
        )?;
        if v["data"]["resolveReviewThread"]["thread"]["isResolved"].as_bool() == Some(true) {
            Ok(())
        } else {
            Err(ApiError::Parse("解決済みになりませんでした".into()))
        }
    }

    /// PR を作る。
    pub fn create_pull(
        &self,
        repo: &Repo,
        head: &str,
        base: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<Created, ApiError> {
        let (res, _) = self.send(
            Method::Post,
            &repo.rest("/pulls"),
            Some(
                json!({"title": title, "head": head, "base": base, "body": body, "draft": draft})
                    .to_string(),
            ),
            None,
        )?;
        let v = Self::parse(&res)?;
        Ok(Created {
            id: v["id"].as_i64().unwrap_or(0),
            url: s(&v["html_url"]),
            number: v["number"].as_i64(),
        })
    }

    /// レビューを 1 つ送る（`POST /pulls/{n}/reviews`。行ごとのコメントも同時に）。
    pub fn submit_review(
        &self,
        repo: &Repo,
        number: i64,
        r: &ReviewOut,
    ) -> Result<Created, ApiError> {
        let comments: Vec<Value> = r
            .comments
            .iter()
            .map(|c| {
                let mut o = json!({"path": c.path, "line": c.line, "side": c.side, "body": c.body});
                if let Some(st) = c.start_line {
                    o["start_line"] = json!(st);
                    o["start_side"] = json!(c.side);
                }
                o
            })
            .collect();
        let body = json!({
            "commit_id": r.commit_id,
            "body": r.body,
            "event": r.event,
            "comments": comments,
        });
        let (res, _) = self.send(
            Method::Post,
            &repo.rest(&format!("/pulls/{number}/reviews")),
            Some(body.to_string()),
            None,
        )?;
        let v = Self::parse(&res)?;
        Ok(Created {
            id: v["id"].as_i64().unwrap_or(0),
            url: s(&v["html_url"]),
            number: None,
        })
    }

    /// 権限を確かめる（3.4 章）: リポジトリと、あれば PR を読む。書いて試すことはしない。
    pub fn check(&self, repo: &Repo, number: Option<i64>) -> Result<Check, ApiError> {
        let (res, token) = self.send(Method::Get, &repo.rest(""), None, None)?;
        let v = Self::parse(&res)?;
        let mut c = Check {
            kind: token.kind.label().into(),
            expires_at: token.expires_at.or_else(|| {
                res.header("github-authentication-token-expiration")
                    .and_then(parse_expiry_header)
            }),
            scopes: token
                .kind
                .has_scopes()
                .then(|| res.header("x-oauth-scopes").unwrap_or("").to_string()),
            repo_ok: true,
            pr_ok: None,
            can_push: v["permissions"]["push"].as_bool(),
        };
        if let Some(n) = number {
            c.pr_ok = Some(
                self.send(Method::Get, &repo.rest(&format!("/pulls/{n}")), None, None)
                    .is_ok(),
            );
        }
        Ok(c)
    }
}

const THREADS_QUERY: &str = "query($owner:String!,$name:String!,$number:Int!,$after:String){repository(owner:$owner,name:$name){pullRequest(number:$number){reviewThreads(first:100,after:$after){pageInfo{hasNextPage endCursor} nodes{id isResolved isOutdated path line originalLine viewerCanReply viewerCanResolve comments(first:50){nodes{databaseId author{login __typename} body createdAt diffHunk}}}}}}}";

pub fn pr_info(v: &Value) -> PrInfo {
    PrInfo {
        number: v["number"].as_i64().unwrap_or(0),
        state: s(&v["state"]),
        merged: v["merged"].as_bool().unwrap_or(false) || !v["merged_at"].is_null(),
        draft: v["draft"].as_bool().unwrap_or(false),
        title: s(&v["title"]),
        url: s(&v["html_url"]),
        head_ref: s(&v["head"]["ref"]),
        head_sha: s(&v["head"]["sha"]),
        base_ref: s(&v["base"]["ref"]),
        author: login(&v["user"]),
        body: s(&v["body"]),
        head_label: s(&v["head"]["label"]),
        base_sha: s(&v["base"]["sha"]),
        mergeable: v["mergeable"].as_bool(),
        mergeable_state: s(&v["mergeable_state"]),
    }
}

/// 差分の断片の最後の数行（スレッドの行のまわり）。
fn tail_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// `Link` の見出しから次のページの URL を読む。
fn next_link(link: &str) -> Option<String> {
    link.split(',').find_map(|part| {
        let (url, rel) = part.split_once(';')?;
        rel.contains("rel=\"next\"").then(|| {
            url.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_string()
        })
    })
}

/// `GitHub-Authentication-Token-Expiration`（`2026-11-26 12:00:00 UTC` / `+0900` など）をミリ秒に。
pub fn parse_expiry_header(v: &str) -> Option<i64> {
    let v = v.trim();
    let (dt, zone) = v.rsplit_once(' ')?;
    let dt = dt.replacen(' ', "T", 1);
    let zone = match zone {
        "UTC" | "Z" => "Z".to_string(),
        z if z.len() == 5 && (z.starts_with('+') || z.starts_with('-')) => {
            format!("{}:{}", &z[..3], &z[3..])
        }
        _ => return None,
    };
    crate::source::parse_rfc3339(&format!("{dt}{zone}"))
}
