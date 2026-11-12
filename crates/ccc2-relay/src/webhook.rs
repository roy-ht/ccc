//! Webhook（Slack の Incoming Webhook）へ JSON を 1 回 POST する。
//!
//! 安全の決まり（docs/ccc2-security.md）:
//! - URL は秘密として扱う。エラーの文言・Debug 出力に URL を含めない（定型文と HTTP の状態の番号だけ）
//! - 証明書は必ず検証する（中継と同じ CA の一覧）。リダイレクトは追わない
//! - 応答の本文は読まない（状態の番号だけを見る）
//! - 待ちは `timeout` で打ち切る

use crate::proxy::{Roots, tls_config};
use bytes::Bytes;
use http::{Request, Uri};
use http_body_util::Full;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use std::time::Duration;

/// 送れなかった理由（URL を含めない）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostError {
    /// URL の形が違う（http / https 以外など）
    BadUrl,
    /// TLS の設定を作れない（CA が無いなど）
    Tls,
    /// つながらない・途中で切れた
    Connect,
    /// 時間切れ
    Timeout,
    /// 2xx 以外の応答
    Status(u16),
}

impl std::fmt::Display for PostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PostError::BadUrl => write!(f, "Webhook の URL の形が違います"),
            PostError::Tls => write!(f, "TLS の設定を作れません"),
            PostError::Connect => write!(f, "Webhook の送り先につながりません"),
            PostError::Timeout => write!(f, "Webhook の送り先が応答しません（時間切れ）"),
            PostError::Status(c) => write!(f, "Webhook の送り先がエラーを返しました（HTTP {c}）"),
        }
    }
}

impl std::error::Error for PostError {}

/// `url` へ `json` を POST する（tokio の中で呼ぶ）。成功なら HTTP の状態の番号。
pub async fn post_json(
    url: &str,
    json: String,
    roots: Roots,
    timeout: Duration,
) -> Result<u16, PostError> {
    let uri: Uri = url.parse().map_err(|_| PostError::BadUrl)?;
    if !matches!(uri.scheme_str(), Some("https") | Some("http")) || uri.host().is_none() {
        return Err(PostError::BadUrl);
    }
    let tls = tls_config(roots).map_err(|_| PostError::Tls)?;
    let https = hyper_rustls::HttpsConnectorBuilder::new()
        .with_tls_config(tls)
        .https_or_http()
        .enable_http1()
        .build();
    let client: Client<_, Full<Bytes>> = Client::builder(TokioExecutor::new()).build(https);
    let req = Request::post(uri)
        .header(http::header::CONTENT_TYPE, "application/json")
        .header(http::header::USER_AGENT, "ccc2")
        .body(Full::new(Bytes::from(json)))
        .map_err(|_| PostError::BadUrl)?;
    let res = tokio::time::timeout(timeout, client.request(req))
        .await
        .map_err(|_| PostError::Timeout)?
        .map_err(|_| PostError::Connect)?;
    let code = res.status().as_u16();
    if res.status().is_success() {
        Ok(code)
    } else {
        Err(PostError::Status(code))
    }
}
