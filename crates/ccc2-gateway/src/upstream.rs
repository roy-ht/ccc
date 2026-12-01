//! 先（MCP・認可サーバー）への http の要求。
//!
//! - https は証明書を必ず確かめる（API の中継と同じ CA の一覧）。http は 127.0.0.1・localhost・::1 だけ（試験の偽の先）
//! - リダイレクトは追わない
//! - エラーの文に URL・見出しを含めない

use bytes::Bytes;
use ccc2_relay::Roots;
use http::{HeaderMap, Method, Request, Response, StatusCode, Uri};
use http_body_util::{BodyExt, Full, Limited, combinators::BoxBody};
use hyper::body::Incoming;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use std::time::Duration;

pub type UpBody = BoxBody<Bytes, hyper::Error>;
type UpClient = Client<hyper_rustls::HttpsConnector<HttpConnector>, UpBody>;

/// 先へつなぐ道具。
#[derive(Clone)]
pub struct Upstream {
    client: UpClient,
    /// 応答の見出しが来るまでの上限
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpError {
    /// URL の形が違う・http を loopback の外に使った
    BadUrl,
    /// つながらない（TLS・接続）
    Connect,
    /// 時間切れ
    Timeout,
    /// 応答が大きすぎる・途中で切れた
    Body,
}

impl std::fmt::Display for UpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            UpError::BadUrl => "URL の形が違います（https か、127.0.0.1 の http）",
            UpError::Connect => "つながりません",
            UpError::Timeout => "応答がありません（時間切れ）",
            UpError::Body => "応答を読めません",
        })
    }
}

/// http を許す先（loopback だけ）。
pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    h == "localhost" || h == "127.0.0.1" || h == "::1"
}

/// URL が先として使えるか（https か loopback の http）。
pub fn check_url(url: &str) -> Result<Uri, UpError> {
    let uri: Uri = url.parse().map_err(|_| UpError::BadUrl)?;
    let host = uri.host().ok_or(UpError::BadUrl)?;
    match uri.scheme_str() {
        Some("https") => Ok(uri),
        Some("http") if is_loopback_host(host) => Ok(uri),
        _ => Err(UpError::BadUrl),
    }
}

/// スキームとホスト（とポート）だけ（状態に出す）。
pub fn origin_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default()
}

/// 読み切った応答。
pub struct Fetched {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Upstream {
    pub fn new(roots: Roots, timeout: Duration) -> std::io::Result<Upstream> {
        let tls = ccc2_relay::tls_config(roots)?;
        let https = hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(tls)
            .https_or_http()
            .enable_http1()
            .build();
        Ok(Upstream {
            client: Client::builder(TokioExecutor::new()).build(https),
            timeout,
        })
    }

    /// 要求を送り、見出しまでを受け取る（本文は流したまま）。
    pub async fn send(
        &self,
        method: Method,
        url: &str,
        headers: HeaderMap,
        body: Bytes,
    ) -> Result<Response<Incoming>, UpError> {
        self.send_within(method, url, headers, body, self.timeout)
            .await
    }

    /// `send` の待ちの上限を変えたもの。
    pub async fn send_within(
        &self,
        method: Method,
        url: &str,
        headers: HeaderMap,
        body: Bytes,
        timeout: Duration,
    ) -> Result<Response<Incoming>, UpError> {
        let uri = check_url(url)?;
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .body(Full::new(body).map_err(|never| match never {}).boxed())
            .map_err(|_| UpError::BadUrl)?;
        *req.headers_mut() = headers;
        for v in req.headers_mut().values_mut() {
            v.set_sensitive(true);
        }
        match tokio::time::timeout(timeout, self.client.request(req)).await {
            Err(_) => Err(UpError::Timeout),
            Ok(Err(_)) => Err(UpError::Connect),
            Ok(Ok(r)) => Ok(r),
        }
    }

    /// 要求を送り、本文まで読み切る（`limit` バイトまで）。
    pub async fn fetch(
        &self,
        method: Method,
        url: &str,
        headers: HeaderMap,
        body: Bytes,
        limit: usize,
    ) -> Result<Fetched, UpError> {
        let r = self.send(method, url, headers, body).await?;
        let (parts, body) = r.into_parts();
        let body = tokio::time::timeout(self.timeout, Limited::new(body, limit).collect())
            .await
            .map_err(|_| UpError::Timeout)?
            .map_err(|_| UpError::Body)?
            .to_bytes();
        Ok(Fetched {
            status: parts.status,
            headers: parts.headers,
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_only_for_loopback() {
        assert!(check_url("https://mcp.example.invalid/x").is_ok());
        assert!(check_url("http://127.0.0.1:9/x").is_ok());
        assert!(check_url("http://localhost:9/x").is_ok());
        assert!(check_url("http://[::1]:9/x").is_ok());
        assert_eq!(
            check_url("http://mcp.example.invalid/x").unwrap_err(),
            UpError::BadUrl
        );
        assert_eq!(check_url("ftp://x/").unwrap_err(), UpError::BadUrl);
        assert_eq!(
            origin_of("https://mcp.example.invalid:8443/a/b?c=d"),
            "https://mcp.example.invalid:8443"
        );
    }
}
