//! TLS で待ち受け、届いたリクエストを上流（元の ANTHROPIC_BASE_URL）へそのまま流す。
//!
//! 安全の決まり（specs/ccc2/chat.md 2.1）:
//! - リクエストのヘッダーと本文は、hyper から上流へ受け渡すだけ。このコードはヘッダーの値を読まず、
//!   複製も保存もしない。すべての値に「機密」の印を付ける（Debug 出力でも伏せられる）
//! - 書き換えるのは、宛先（Host とパス）と、接続ごとのヘッダー（Connection など）と、
//!   ccc2 が預かった認証のヘッダー（`ANTHROPIC_CUSTOM_HEADERS`。[`Upstream::with_headers`]）だけ。
//!   預かったヘッダーは claude の送ったものより優先して付け、値はメモリにだけ置く（docs/ccc2-daemon-auth.md）
//! - 本文は塊ごとに流し、全体を溜めない
//! - エラーの文言は定型文だけにし、URL・ヘッダー・本文を含めない
//! - 待ち受けは 127.0.0.1 だけ。パスの先頭の合言葉が合わない接続には何も流さない
//! - 上流の証明書は必ず検証する。リダイレクトは追わない（そのまま claude に返す）

use crate::cert::Certs;
use crate::sse::{Delta, Parser};
use bytes::Bytes;
use http::header::{self, HeaderMap, HeaderName, HeaderValue};
use http::uri::{Authority, Scheme};
use http::{Request, Response, StatusCode, Uri};
use http_body::{Body, Frame};
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::body::Incoming;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// 応答から読み取ったことの受け取り手（画面への配信・利用量の記録）。
pub trait Sink: Send + Sync + 'static {
    /// `response` は応答ごとの番号（同じ中継の中で通し番号）。
    fn on_delta(&self, response: u64, delta: Delta);
}

/// 上流（元の ANTHROPIC_BASE_URL）。URL そのものはエラーやログに出さない。
#[derive(Clone)]
pub struct Upstream {
    scheme: Scheme,
    authority: Authority,
    /// パスの頭（末尾の / は除く。無ければ空）
    prefix: String,
    /// 上流へのすべての要求に付けるヘッダー（値は機密の印つき。claude の送った同じ名前のものは除く）
    headers: HeaderMap,
}

impl Upstream {
    pub const DEFAULT: &'static str = "https://api.anthropic.com";

    /// URL を読む。エラーの文言に URL を含めない。
    pub fn parse(url: &str) -> Result<Upstream, &'static str> {
        let uri: Uri = url.trim().parse().map_err(|_| "上流の URL を読めません")?;
        let scheme = uri
            .scheme()
            .cloned()
            .ok_or("上流の URL に https:// がありません")?;
        if scheme != Scheme::HTTPS && scheme != Scheme::HTTP {
            return Err("上流の URL は https か http にしてください");
        }
        let authority = uri
            .authority()
            .cloned()
            .ok_or("上流の URL にホストがありません")?;
        if authority.as_str().contains('@') {
            return Err("上流の URL に利用者の情報（user@）を含めないでください");
        }
        if uri.query().is_some() {
            return Err("上流の URL に ? 以降を含めないでください");
        }
        Ok(Upstream {
            scheme,
            authority,
            prefix: uri.path().trim_end_matches('/').to_string(),
            headers: HeaderMap::new(),
        })
    }

    /// 上流へのすべての要求に `headers` を付ける（[`parse_custom_headers`] で読んだもの）。
    pub fn with_headers(mut self, headers: HeaderMap) -> Upstream {
        self.headers = headers;
        self
    }

    fn uri(&self, rest: &str, query: Option<&str>) -> Result<Uri, http::Error> {
        let pq = match query {
            Some(q) => format!("{}{rest}?{q}", self.prefix),
            None => format!("{}{rest}", self.prefix),
        };
        Uri::builder()
            .scheme(self.scheme.clone())
            .authority(self.authority.clone())
            .path_and_query(pq)
            .build()
    }
}

/// 動いている中継。
pub struct Relay {
    pub port: u16,
    /// claude に信頼させる CA の証明書（PEM）
    pub ca_pem: String,
    secret: String,
}

impl Relay {
    /// claude に渡す ANTHROPIC_BASE_URL（合言葉を含む。ps で見えるコマンドラインには載せない）。
    pub fn base_url(&self) -> String {
        format!("https://127.0.0.1:{}/a/{}", self.port, self.secret)
    }
}

type ProxyBody = BoxBody<Bytes, hyper::Error>;
type UpClient = Client<hyper_rustls::HttpsConnector<HttpConnector>, ProxyBody>;

struct State {
    upstream: Upstream,
    secret: String,
    client: UpClient,
    sink: Arc<dyn Sink>,
    next: AtomicU64,
}

/// 上流の証明書を確かめる元。
pub enum Roots {
    /// PEM のファイルから読む（通常は `system_root_files` の一覧）。
    /// OS のキーチェーンは開かない（`rustls-native-certs` の OS の一覧はキーチェーンを開くため使わない）
    Files(Vec<std::path::PathBuf>),
    /// 指定した CA だけ（試験用）
    Only(Vec<Vec<u8>>),
}

/// macOS に入っているルート証明書の一覧（PEM）。
pub const SYSTEM_CERT_FILE: &str = "/etc/ssl/cert.pem";

/// 上流を確かめるのに使う PEM のファイル: macOS のルート証明書の一覧と、利用者が
/// `SSL_CERT_FILE`・`NODE_EXTRA_CA_CERTS` で指定したファイル（会社の TLS 検査の CA など）。
/// claude（Node）も、同梱のルート証明書と `NODE_EXTRA_CA_CERTS` を使うので、信頼する先がそろう。
pub fn system_root_files(
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<std::path::PathBuf> {
    let mut v = vec![std::path::PathBuf::from(SYSTEM_CERT_FILE)];
    for k in ["SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS"] {
        if let Some(p) = var(k).filter(|p| !p.is_empty()) {
            let p = std::path::PathBuf::from(p);
            if !v.contains(&p) {
                v.push(p);
            }
        }
    }
    v
}

/// PEM のファイルに入っている証明書の数（読めない・PEM でなければ 0）。設定の画面で確かめるのに使う。
pub fn count_certs(path: &std::path::Path) -> usize {
    rustls_native_certs::load_certs_from_paths(Some(path), None)
        .certs
        .len()
}

/// 上流の証明書を信頼できなかったときに claude へ返す文。
pub const UNTRUSTED_UPSTREAM: &str = "ccc2 relay: the upstream TLS certificate is not trusted. \
If your network inspects TLS (a company proxy), add a PEM file with its CA certificate in \
ccc2 settings (extra CA certificates), or set NODE_EXTRA_CA_CERTS before starting ccc2 \
(see docs/ccc2-security.md).";

/// 中継を始める。待ち受けは 127.0.0.1 の空いているポート。
/// 戻り値の JoinHandle は待ち受けが終わる（壊れる）と終わる。
pub async fn start(
    upstream: Upstream,
    roots: Roots,
    sink: Arc<dyn Sink>,
    now: i64,
) -> std::io::Result<(Relay, tokio::task::JoinHandle<()>)> {
    let certs = crate::cert::generate(now).map_err(std::io::Error::other)?;
    let acceptor = TlsAcceptor::from(Arc::new(server_config(&certs)?));
    let client = client(roots)?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let secret = crate::random_hex(32).map_err(std::io::Error::other)?;
    let relay = Relay {
        port,
        ca_pem: certs.ca_pem.clone(),
        secret: secret.clone(),
    };
    drop(certs);
    let state = Arc::new(State {
        upstream,
        secret,
        client,
        sink,
        next: AtomicU64::new(1),
    });
    let task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                // 待ち受けが壊れたら終わる（呼び出し側が claude ごと止める）
                return;
            };
            let acceptor = acceptor.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let svc = hyper::service::service_fn(move |req| {
                    let state = state.clone();
                    async move { Ok::<_, Infallible>(handle(&state, req).await) }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .keep_alive(true)
                    .serve_connection(TokioIo::new(tls), svc)
                    .await;
            });
        }
    });
    Ok((relay, task))
}

fn server_config(certs: &Certs) -> std::io::Result<rustls::ServerConfig> {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(certs.server_key.clone()));
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| std::io::Error::other("TLS の設定を作れません"))?
        .with_no_client_auth()
        .with_single_cert(
            vec![
                CertificateDer::from(certs.server_der.clone()),
                CertificateDer::from(certs.ca_der.clone()),
            ],
            key,
        )
        .map_err(|_| std::io::Error::other("TLS の設定を作れません"))?;
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(cfg)
}

/// 上流へつなぐ TLS の設定（`roots` の CA で証明書を確かめる。webhook.rs と共有する）。
pub fn tls_config(roots: Roots) -> std::io::Result<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| std::io::Error::other("TLS の設定を作れません"))?;
    let mut store = rustls::RootCertStore::empty();
    match roots {
        Roots::Files(files) => {
            for f in files {
                // 読めないファイル・PEM でない部分は飛ばす（ほかのファイルの証明書で確かめる）
                for c in rustls_native_certs::load_certs_from_paths(Some(&f), None).certs {
                    let _ = store.add(c);
                }
            }
        }
        Roots::Only(list) => {
            for c in list {
                store
                    .add(c.into())
                    .map_err(|_| std::io::Error::other("CA を読めません"))?;
            }
        }
    }
    if store.is_empty() {
        return Err(std::io::Error::other("信頼できる CA がありません"));
    }
    Ok(builder.with_root_certificates(store).with_no_client_auth())
}

fn client(roots: Roots) -> std::io::Result<UpClient> {
    let tls = tls_config(roots)?;
    let https = hyper_rustls::HttpsConnectorBuilder::new()
        .with_tls_config(tls)
        .https_or_http()
        .enable_http1()
        .build();
    Ok(Client::builder(TokioExecutor::new()).build(https))
}

/// 接続ごとのヘッダー（中継で受け渡してはいけないもの）。
const HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// `ANTHROPIC_CUSTOM_HEADERS` の形（1 行に「名前: 値」）を読む。値には機密の印を付ける。
/// エラーの文言には何行目かだけを書き、名前も値も含めない。接続ごとのヘッダーと Host は受け付けない。
pub fn parse_custom_headers(text: &str) -> Result<HeaderMap, String> {
    let mut h = HeaderMap::new();
    for (i, line) in text.split('\n').enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let bad = || format!("ANTHROPIC_CUSTOM_HEADERS の {} 行目を読めません", i + 1);
        let (name, value) = line.split_once(':').ok_or_else(bad)?;
        let name = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|_| bad())?;
        if HOP.contains(&name.as_str()) || name == header::HOST {
            return Err(format!(
                "ANTHROPIC_CUSTOM_HEADERS の {} 行目は中継で付けられないヘッダーです",
                i + 1
            ));
        }
        let mut value = HeaderValue::from_str(value.trim()).map_err(|_| bad())?;
        value.set_sensitive(true);
        h.append(name, value);
    }
    Ok(h)
}

/// 預かったヘッダーを付ける（同じ名前で claude が送ったものは除いて置き換える）。
fn add_headers(h: &mut HeaderMap, extra: &HeaderMap) {
    for name in extra.keys() {
        h.remove(name);
    }
    for (name, value) in extra {
        h.append(name.clone(), value.clone());
    }
}

/// 接続ごとのヘッダーを除き、残りの値すべてに機密の印を付ける。値は読まない。
fn scrub(h: &mut HeaderMap) {
    // Connection に列挙された名前も接続ごとのもの
    let listed: Vec<HeaderName> = h
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|n| HeaderName::from_bytes(n.trim().as_bytes()).ok())
        .collect();
    for n in HOP {
        h.remove(*n);
    }
    for n in listed {
        h.remove(n);
    }
    for (_, v) in h.iter_mut() {
        v.set_sensitive(true);
    }
}

/// 定型文だけの応答（中身に URL もヘッダーも入れない）。
fn plain(status: StatusCode, text: &'static str) -> Response<ProxyBody> {
    let mut r = Response::new(
        Full::new(Bytes::from_static(text.as_bytes()))
            .map_err(|never| match never {})
            .boxed(),
    );
    *r.status_mut() = status;
    r.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    r
}

/// パスの先頭の合言葉を確かめ、残りのパスを返す（比べる時間は中身によらない）。
fn strip_secret<'a>(path: &'a str, secret: &str) -> Option<&'a str> {
    let rest = path.strip_prefix("/a/")?;
    let (given, tail) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let ok = given.len() == secret.len()
        && given
            .bytes()
            .zip(secret.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0;
    ok.then_some(if tail.is_empty() { "/" } else { tail })
}

/// 上流の証明書を信頼できなかったための失敗か（エラーの原因をたどって rustls の証明書のエラーを探す）。
/// io::Error は中に別の io::Error を包むことがあるので、`get_ref` でも中へたどる。
fn is_certificate_error(e: &(dyn std::error::Error + 'static)) -> bool {
    if matches!(
        e.downcast_ref::<rustls::Error>(),
        Some(rustls::Error::InvalidCertificate(_))
    ) {
        return true;
    }
    if let Some(inner) = e
        .downcast_ref::<std::io::Error>()
        .and_then(|io| io.get_ref())
        && is_certificate_error(inner)
    {
        return true;
    }
    e.source().is_some_and(is_certificate_error)
}

async fn handle(state: &State, req: Request<Incoming>) -> Response<ProxyBody> {
    let (mut parts, body) = req.into_parts();
    let Some(rest) = strip_secret(parts.uri.path(), &state.secret) else {
        let mut r = plain(StatusCode::NOT_FOUND, "not found");
        r.headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
        return r;
    };
    let Ok(uri) = state.upstream.uri(rest, parts.uri.query()) else {
        return plain(StatusCode::BAD_REQUEST, "ccc2 relay: bad request");
    };
    parts.uri = uri;
    scrub(&mut parts.headers);
    let Ok(host) = HeaderValue::from_str(state.upstream.authority.as_str()) else {
        return plain(StatusCode::BAD_GATEWAY, "ccc2 relay: upstream error");
    };
    parts.headers.insert(header::HOST, host);
    add_headers(&mut parts.headers, &state.upstream.headers);
    let up = Request::from_parts(parts, body.boxed());
    let res = match state.client.request(up).await {
        Ok(r) => r,
        Err(e) if is_certificate_error(&e) => {
            return plain(StatusCode::BAD_GATEWAY, UNTRUSTED_UPSTREAM);
        }
        Err(_) => return plain(StatusCode::BAD_GATEWAY, "ccc2 relay: upstream error"),
    };
    let (mut parts, body) = res.into_parts();
    scrub(&mut parts.headers);
    let sse = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"));
    let body: ProxyBody = if sse {
        Tee {
            inner: body,
            parser: Parser::default(),
            sink: state.sink.clone(),
            id: state.next.fetch_add(1, Ordering::Relaxed),
            stopped: false,
        }
        .boxed()
    } else {
        body.boxed()
    };
    Response::from_parts(parts, body)
}

/// 応答をそのまま流しながら、SSE を読み取って受け取り手に渡す。
struct Tee {
    inner: Incoming,
    parser: Parser,
    sink: Arc<dyn Sink>,
    id: u64,
    stopped: bool,
}

impl Tee {
    fn emit(&mut self, d: Delta) {
        if d == Delta::Stop {
            if self.stopped {
                return;
            }
            self.stopped = true;
        }
        self.sink.on_delta(self.id, d);
    }
}

impl Body for Tee {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        let this = self.get_mut();
        let r = Pin::new(&mut this.inner).poll_frame(cx);
        match &r {
            Poll::Ready(Some(Ok(f))) => {
                if let Some(d) = f.data_ref() {
                    for x in this.parser.feed(d) {
                        this.emit(x);
                    }
                }
            }
            Poll::Ready(None) | Poll::Ready(Some(Err(_))) => this.emit(Delta::Stop),
            Poll::Pending => {}
        }
        r
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }
}

impl Drop for Tee {
    fn drop(&mut self) {
        // 途中で切れた応答も、画面の「書いている途中」を終わらせる
        self.emit(Delta::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_urls() {
        let u = Upstream::parse("https://proxy.example.com/base/").unwrap();
        assert_eq!(
            u.uri("/v1/messages", Some("beta=true"))
                .unwrap()
                .to_string(),
            "https://proxy.example.com/base/v1/messages?beta=true"
        );
        let u = Upstream::parse(Upstream::DEFAULT).unwrap();
        assert_eq!(
            u.uri("/v1/messages", None).unwrap().to_string(),
            "https://api.anthropic.com/v1/messages"
        );
        for bad in [
            "ftp://x",
            "proxy.example.com",
            "https://u:p@x",
            "https://x/?k=v",
            "",
        ] {
            let e = Upstream::parse(bad).err().unwrap();
            assert!(!e.contains("example") && !e.contains("u:p"), "{e}");
        }
    }

    #[test]
    fn secret_must_match_exactly() {
        let s = "abcd";
        assert_eq!(strip_secret("/a/abcd/v1/messages", s), Some("/v1/messages"));
        assert_eq!(strip_secret("/a/abcd", s), Some("/"));
        assert_eq!(strip_secret("/a/abce/v1", s), None);
        assert_eq!(strip_secret("/a/abc/v1", s), None);
        assert_eq!(strip_secret("/a/abcde/v1", s), None);
        assert_eq!(strip_secret("/v1/messages", s), None);
    }

    #[test]
    fn hop_by_hop_headers_are_removed_and_values_hidden() {
        let mut h = HeaderMap::new();
        h.insert(
            "connection",
            HeaderValue::from_static("keep-alive, x-trace"),
        );
        h.insert("x-trace", HeaderValue::from_static("1"));
        h.insert("keep-alive", HeaderValue::from_static("timeout=5"));
        h.insert("authorization", HeaderValue::from_static("Bearer CANARY"));
        scrub(&mut h);
        assert!(h.get("connection").is_none() && h.get("x-trace").is_none());
        assert!(h.get("keep-alive").is_none());
        let v = h.get("authorization").unwrap();
        assert!(v.is_sensitive());
        assert!(!format!("{v:?}").contains("CANARY"));
        assert!(!format!("{h:?}").contains("CANARY"));
    }

    /// 預かった認証のヘッダーは、claude の送った同じ名前のものを置き換えて付ける。値は伏せる
    #[test]
    fn custom_headers_are_parsed_and_replace_the_same_names() {
        let extra =
            parse_custom_headers("Authorization: Bearer CANARY-1\r\n\nX-Team: a\nx-team: b\n")
                .unwrap();
        assert!(extra.values().all(|v| v.is_sensitive()));
        assert!(!format!("{extra:?}").contains("CANARY"));
        let mut h = HeaderMap::new();
        h.insert(
            "authorization",
            HeaderValue::from_static("Bearer from-claude"),
        );
        h.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        add_headers(&mut h, &extra);
        let auth: Vec<_> = h.get_all("authorization").iter().collect();
        assert_eq!(auth, [&HeaderValue::from_static("Bearer CANARY-1")]);
        assert_eq!(h.get_all("x-team").iter().count(), 2);
        assert_eq!(h["anthropic-version"], "2023-06-01");
        // 読めない行・付けてはいけないヘッダーは、何行目かだけを返す（値は出さない）
        for (bad, line) in [
            ("Authorization Bearer CANARY-2", "1 行目"),
            ("X-Ok: 1\nHost: CANARY-2", "2 行目"),
            ("X-Ok: 1\n\nConnection: CANARY-2", "3 行目"),
            ("Bad Name: CANARY-2", "1 行目"),
        ] {
            let e = parse_custom_headers(bad).unwrap_err();
            assert!(e.contains(line) && !e.contains("CANARY"), "{e}");
        }
        assert!(parse_custom_headers("").unwrap().is_empty());
    }
}
