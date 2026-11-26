//! HTTPS の要求を 1 回送って応答を受け取る（GitHub の API 用。GUI のプロセスが使う）。
//!
//! 安全の決まり（docs/ccc2-security.md）:
//! - 証明書は必ず検証する（中継と同じ CA の一覧）。https だけを受け付ける。リダイレクトは追わない
//! - エラーの文に URL・見出し（Authorization）を含めない
//! - 応答の本文は `MAX_BODY` で打ち切る。待ちは `timeout` で打ち切る

use crate::proxy::{Roots, tls_config};
use bytes::Bytes;
use http::{Method, Request, Uri};
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use std::time::Duration;

/// 応答の本文の上限（GitHub の 1 ページの一覧より十分大きく）。
pub const MAX_BODY: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    BadUrl,
    Tls,
    Connect,
    Timeout,
    TooLarge,
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::BadUrl => write!(f, "URL の形が違います（https だけ）"),
            FetchError::Tls => write!(f, "TLS の設定を作れません"),
            FetchError::Connect => write!(f, "つながりません"),
            FetchError::Timeout => write!(f, "応答がありません（時間切れ）"),
            FetchError::TooLarge => write!(f, "応答が大きすぎます"),
        }
    }
}

impl std::error::Error for FetchError {}

pub struct Fetched {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// 要求を送る（tokio の中で呼ぶ）。
pub async fn fetch(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    roots: Roots,
    timeout: Duration,
) -> Result<Fetched, FetchError> {
    let uri: Uri = url.parse().map_err(|_| FetchError::BadUrl)?;
    if uri.scheme_str() != Some("https") || uri.host().is_none() {
        return Err(FetchError::BadUrl);
    }
    let tls = tls_config(roots).map_err(|_| FetchError::Tls)?;
    let https = hyper_rustls::HttpsConnectorBuilder::new()
        .with_tls_config(tls)
        .https_only()
        .enable_http1()
        .build();
    let client: Client<_, Full<Bytes>> = Client::builder(TokioExecutor::new()).build(https);
    let m = Method::from_bytes(method.as_bytes()).map_err(|_| FetchError::BadUrl)?;
    let mut b = Request::builder().method(m).uri(uri);
    for (k, v) in headers {
        b = b.header(k.as_str(), v.as_str());
    }
    let req = b
        .body(Full::new(Bytes::from(body.unwrap_or_default())))
        .map_err(|_| FetchError::BadUrl)?;
    let work = async {
        let res = client.request(req).await.map_err(|_| FetchError::Connect)?;
        let status = res.status().as_u16();
        let headers = res
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
            .collect();
        let body = Limited::new(res.into_body(), MAX_BODY)
            .collect()
            .await
            .map_err(|_| FetchError::TooLarge)?
            .to_bytes()
            .to_vec();
        Ok(Fetched {
            status,
            headers,
            body,
        })
    };
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| FetchError::Timeout)?
}
