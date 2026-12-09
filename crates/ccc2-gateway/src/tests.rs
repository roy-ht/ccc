//! 偽の MCP（127.0.0.1 の http）と偽の OAuth のサーバーで gateway を確かめる。本物の外の MCP にはつながない。

use crate::control;
use crate::gateway::{Config, Gateway, GwBody, route};
use crate::model::{Auth, Conn, ServerDef, ServerKey, StdioSpec, Transport, fingerprint};
use crate::tokens::Tokens;
use crate::upstream::Upstream;
use base64::Engine;
use bytes::Bytes;
use ccc2_secrets::Memory;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

// ---------------- 偽の MCP と認可サーバー（同じポート） ----------------

#[derive(Default)]
struct Fake {
    /// 認証を求めるか
    oauth: bool,
    /// 503 を返す（先が落ちた）
    down: bool,
    sessions: Vec<String>,
    next: u32,
    /// 受けた要求（パス・メソッド・Authorization・JSON-RPC のメソッド）
    seen: Vec<(String, String, Option<String>, String)>,
    /// 有効な access token
    valid: Vec<String>,
    refresh: Vec<String>,
    reject_refresh: bool,
    /// トークンの口が 503 を返す（認可サーバーが一時的に落ちた）
    token_down: bool,
    codes: HashMap<String, String>,
    clients: Vec<String>,
    expires_in: i64,
    /// GET の流れ
    streams: Vec<mpsc::Sender<Bytes>>,
    /// 古い形の SSE（`/sse` の流れ。セッションの ID → 流れ）
    sse: HashMap<String, mpsc::Sender<Bytes>>,
    static_header: Option<String>,
}

#[derive(Clone)]
struct FakeServer {
    port: u16,
    st: Arc<Mutex<Fake>>,
}

type FBody = http_body_util::combinators::BoxBody<Bytes, std::convert::Infallible>;

fn fjson(status: StatusCode, v: Value) -> Response<FBody> {
    let mut r = Response::new(Full::new(Bytes::from(v.to_string())).boxed());
    *r.status_mut() = status;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    r
}

struct ChanBody(mpsc::Receiver<Bytes>);
impl http_body::Body for ChanBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        self.0
            .poll_recv(cx)
            .map(|o| o.map(|b| Ok(http_body::Frame::data(b))))
    }
}

impl FakeServer {
    async fn start(oauth: bool) -> FakeServer {
        let l = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = l.local_addr().unwrap().port();
        let st = Arc::new(Mutex::new(Fake {
            oauth,
            expires_in: 3600,
            ..Default::default()
        }));
        let f = FakeServer { port, st };
        let f2 = f.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = l.accept().await.unwrap();
                let f = f2.clone();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |req| {
                        let f = f.clone();
                        async move { Ok::<_, std::convert::Infallible>(f.handle(req).await) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(s), svc)
                        .await;
                });
            }
        });
        f
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    fn url(&self) -> String {
        format!("{}/mcp", self.origin())
    }
    fn sse_url(&self) -> String {
        format!("{}/sse", self.origin())
    }

    fn push(&self, v: Value) {
        let ev = Bytes::from(format!("event: message\ndata: {v}\n\n"));
        self.st
            .lock()
            .unwrap()
            .streams
            .retain(|t| t.try_send(ev.clone()).is_ok());
    }

    async fn handle(&self, req: Request<Incoming>) -> Response<FBody> {
        let path = req.uri().path().to_string();
        let query = req.uri().query().unwrap_or("").to_string();
        let method = req.method().clone();
        let headers = req.headers().clone();
        let body = req.into_body().collect().await.unwrap().to_bytes();
        let origin = self.origin();
        match (method.as_str(), path.as_str()) {
            ("GET", "/.well-known/oauth-protected-resource/mcp")
            | ("GET", "/.well-known/oauth-protected-resource") => {
                return fjson(
                    StatusCode::OK,
                    json!({"resource": self.url(), "authorization_servers": [origin], "scopes_supported": ["mcp"]}),
                );
            }
            ("GET", "/.well-known/oauth-authorization-server") => {
                return fjson(
                    StatusCode::OK,
                    json!({"issuer": origin, "authorization_endpoint": format!("{origin}/authorize"),
                           "token_endpoint": format!("{origin}/token"), "registration_endpoint": format!("{origin}/register"),
                           "code_challenge_methods_supported": ["S256"]}),
                );
            }
            ("POST", "/register") => {
                let v: Value = serde_json::from_slice(&body).unwrap();
                let mut st = self.st.lock().unwrap();
                st.next += 1;
                let id = format!("client-{}", st.next);
                st.clients.push(id.clone());
                return fjson(
                    StatusCode::CREATED,
                    json!({"client_id": id, "redirect_uris": v["redirect_uris"]}),
                );
            }
            ("GET", "/authorize") => {
                // 人間がブラウザで同意したことにして、戻り先へ送り返す
                let q: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
                    .into_owned()
                    .collect();
                assert_eq!(q["code_challenge_method"], "S256");
                assert!(
                    q["resource"] == self.url() || q["resource"] == self.sse_url(),
                    "{}",
                    q["resource"]
                );
                let mut st = self.st.lock().unwrap();
                assert!(st.clients.contains(&q["client_id"]));
                st.next += 1;
                let code = format!("code-{}", st.next);
                st.codes.insert(code.clone(), q["code_challenge"].clone());
                let loc = format!("{}?code={code}&state={}", q["redirect_uri"], q["state"]);
                let mut r = Response::new(Full::new(Bytes::new()).boxed());
                *r.status_mut() = StatusCode::FOUND;
                r.headers_mut()
                    .insert(header::LOCATION, HeaderValue::from_str(&loc).unwrap());
                return r;
            }
            ("POST", "/token") => {
                let q: HashMap<String, String> =
                    url::form_urlencoded::parse(&body).into_owned().collect();
                let mut st = self.st.lock().unwrap();
                if st.token_down {
                    return fjson(StatusCode::SERVICE_UNAVAILABLE, json!({}));
                }
                let ok = match q["grant_type"].as_str() {
                    "authorization_code" => {
                        let ch = st.codes.remove(&q["code"]);
                        let want = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
                            ring::digest::digest(
                                &ring::digest::SHA256,
                                q["code_verifier"].as_bytes(),
                            ),
                        );
                        ch == Some(want)
                    }
                    "refresh_token" => {
                        !st.reject_refresh && st.refresh.contains(&q["refresh_token"])
                    }
                    _ => false,
                };
                if !ok {
                    return fjson(StatusCode::BAD_REQUEST, json!({"error": "invalid_grant"}));
                }
                st.next += 1;
                let (a, r) = (format!("AT-{}", st.next), format!("RT-{}", st.next));
                st.valid = vec![a.clone()];
                st.refresh = vec![r.clone()];
                return fjson(
                    StatusCode::OK,
                    json!({"access_token": a, "refresh_token": r, "token_type": "Bearer", "expires_in": st.expires_in}),
                );
            }
            _ => {}
        }
        if path == "/sse" || path == "/messages" {
            return self.handle_sse(&method, &path, &query, &headers, &body);
        }
        if path != "/mcp" {
            return fjson(StatusCode::NOT_FOUND, json!({}));
        }
        let auth = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let msg: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let rpc_method = msg["method"].as_str().unwrap_or("").to_string();
        let mut st = self.st.lock().unwrap();
        st.static_header = headers
            .get("x-acme-key")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        st.seen.push((
            path.clone(),
            method.to_string(),
            auth.clone(),
            rpc_method.clone(),
        ));
        if st.down {
            return fjson(StatusCode::SERVICE_UNAVAILABLE, json!({}));
        }
        if st.oauth {
            let tok = auth.as_deref().and_then(|a| a.strip_prefix("Bearer "));
            if !tok.is_some_and(|t| st.valid.iter().any(|v| v == t)) {
                let mut r = fjson(StatusCode::UNAUTHORIZED, json!({}));
                r.headers_mut().insert(
                    header::WWW_AUTHENTICATE,
                    HeaderValue::from_str(&format!(
                        "Bearer resource_metadata=\"{origin}/.well-known/oauth-protected-resource/mcp\""
                    ))
                    .unwrap(),
                );
                return r;
            }
        }
        let sid = headers
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        if method == Method::GET {
            if !sid.as_ref().is_some_and(|s| st.sessions.contains(s)) {
                return fjson(StatusCode::NOT_FOUND, json!({}));
            }
            let (tx, rx) = mpsc::channel(16);
            st.streams.push(tx);
            let mut r = Response::new(ChanBody(rx).boxed());
            r.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream"),
            );
            return r;
        }
        if method == Method::DELETE {
            st.sessions.retain(|s| Some(s) != sid.as_ref());
            return fjson(StatusCode::OK, json!({}));
        }
        let id = msg["id"].clone();
        if rpc_method == "initialize" {
            st.next += 1;
            let s = format!("up-session-{}", st.next);
            st.sessions.push(s.clone());
            let mut r = fjson(
                StatusCode::OK,
                json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": msg["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "1"}}}),
            );
            r.headers_mut()
                .insert("mcp-session-id", HeaderValue::from_str(&s).unwrap());
            return r;
        }
        if !sid.as_ref().is_some_and(|s| st.sessions.contains(s)) {
            return fjson(StatusCode::NOT_FOUND, json!({}));
        }
        if id.is_null() {
            let mut r = fjson(StatusCode::ACCEPTED, json!({}));
            *r.body_mut() = Full::new(Bytes::new()).boxed();
            return r;
        }
        match rpc_method.as_str() {
            "tools/list" => fjson(
                StatusCode::OK,
                json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [
                    {"name": "echo", "inputSchema": {"type": "object"}},
                    {"name": "slow", "inputSchema": {"type": "object"}}]}}),
            ),
            "tools/call" if msg["params"]["name"] == "slow" => {
                // SSE で進み具合を送ってから結果
                let (tx, rx) = mpsc::channel(8);
                tokio::spawn(async move {
                    let p = json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progressToken": 1, "progress": 1}});
                    let _ = tx
                        .send(Bytes::from(format!("event: message\ndata: {p}\n\n")))
                        .await;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let r = json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": "done"}]}});
                    let _ = tx
                        .send(Bytes::from(format!("event: message\ndata: {r}\n\n")))
                        .await;
                });
                let mut r = Response::new(ChanBody(rx).boxed());
                r.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream"),
                );
                r
            }
            "tools/call" => fjson(
                StatusCode::OK,
                json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": format!("echo:{}", msg["params"]["arguments"]["text"].as_str().unwrap_or(""))}]}}),
            ),
            _ => fjson(
                StatusCode::OK,
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "nope"}}),
            ),
        }
    }
}

impl FakeServer {
    /// 401 を返すべきか（認証を求める先で、有効なトークンが無い）。
    fn unauthorized(&self, st: &Fake, headers: &HeaderMap) -> Option<Response<FBody>> {
        if !st.oauth {
            return None;
        }
        let tok = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|a| a.strip_prefix("Bearer "));
        if tok.is_some_and(|t| st.valid.iter().any(|v| v == t)) {
            return None;
        }
        let mut r = fjson(StatusCode::UNAUTHORIZED, json!({}));
        r.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_str(&format!(
                "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"",
                self.origin()
            ))
            .unwrap(),
        );
        Some(r)
    }

    /// 古い形の SSE の MCP: `GET /sse` で流れを開き（最初に endpoint を知らせる）、`POST /messages?sid=` の答えを流れで返す。
    fn handle_sse(
        &self,
        method: &Method,
        path: &str,
        query: &str,
        headers: &HeaderMap,
        body: &Bytes,
    ) -> Response<FBody> {
        let msg: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let rpc_method = msg["method"].as_str().unwrap_or("").to_string();
        let mut st = self.st.lock().unwrap();
        let auth = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        st.static_header = headers
            .get("x-acme-key")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        st.seen
            .push((path.into(), method.to_string(), auth, rpc_method.clone()));
        if st.down {
            return fjson(StatusCode::SERVICE_UNAVAILABLE, json!({}));
        }
        if let Some(r) = self.unauthorized(&st, headers) {
            return r;
        }
        if *method == Method::GET && path == "/sse" {
            st.next += 1;
            let sid = format!("sse-{}", st.next);
            let (tx, rx) = mpsc::channel(32);
            let _ = tx.try_send(Bytes::from(format!(
                "event: endpoint\ndata: /messages?sid={sid}\n\n"
            )));
            st.sse.insert(sid, tx.clone());
            st.streams.push(tx);
            let mut r = Response::new(ChanBody(rx).boxed());
            r.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream"),
            );
            return r;
        }
        if *method != Method::POST || path != "/messages" {
            return fjson(StatusCode::NOT_FOUND, json!({}));
        }
        let sid = query.strip_prefix("sid=").unwrap_or("").to_string();
        let Some(tx) = st.sse.get(&sid).cloned() else {
            return fjson(StatusCode::NOT_FOUND, json!({}));
        };
        let id = msg["id"].clone();
        let answer = match rpc_method.as_str() {
            _ if id.is_null() => None,
            "initialize" => Some(
                json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": msg["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "fake-sse", "version": "1"}}}),
            ),
            "tools/list" => Some(
                json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [{"name": "echo", "inputSchema": {"type": "object"}}]}}),
            ),
            "tools/call" => Some(
                json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": format!("sse:{}", msg["params"]["arguments"]["text"].as_str().unwrap_or(""))}]}}),
            ),
            _ => Some(
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "nope"}}),
            ),
        };
        if let Some(a) = answer {
            let _ = tx.try_send(Bytes::from(format!("event: message\ndata: {a}\n\n")));
        }
        let mut r = fjson(StatusCode::ACCEPTED, json!({}));
        *r.body_mut() = Full::new(Bytes::new()).boxed();
        r
    }
}

// ---------------- claude の代わり ----------------

struct Agent {
    client: Client<HttpConnector, Full<Bytes>>,
    base: String,
    key: String,
    session: Option<String>,
    /// `X-Ccc2-Cwd`（エージェントの作業ディレクトリ。符号化した後）
    cwd: Option<String>,
}

struct Got {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Got {
    fn json(&self) -> Value {
        if self.text.starts_with('{') {
            return serde_json::from_str(&self.text).unwrap();
        }
        crate::rpc::response_from_body("text/event-stream", self.text.as_bytes(), &Value::Null)
            .unwrap_or(Value::Null)
    }
}

impl Agent {
    fn new(gw_port: u16, account: &str, key: &ServerKey, secret: &str) -> Agent {
        Agent {
            client: Client::builder(TokioExecutor::new()).build_http(),
            base: format!("http://127.0.0.1:{gw_port}{}", route(account, key)),
            key: secret.into(),
            session: None,
            cwd: None,
        }
    }

    async fn send(&self, method: Method, url: &str, body: Option<Value>) -> Got {
        let mut b = Request::builder()
            .method(method)
            .uri(url)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.key))
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-ccc2-agent", "main");
        if let Some(s) = &self.session {
            b = b.header("mcp-session-id", s);
        }
        if let Some(c) = &self.cwd {
            b = b.header("x-ccc2-cwd", c);
        }
        let req = b
            .body(Full::new(Bytes::from(
                body.map(|v| v.to_string()).unwrap_or_default(),
            )))
            .unwrap();
        let r = self.client.request(req).await.unwrap();
        let status = r.status();
        let headers = r.headers().clone();
        let text =
            String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
        Got {
            status,
            headers,
            text,
        }
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Got {
        let id = json!(7);
        let g = self
            .send(
                Method::POST,
                &self.base.clone(),
                Some(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})),
            )
            .await;
        if method == "initialize"
            && let Some(s) = g.headers.get("mcp-session-id")
        {
            self.session = Some(s.to_str().unwrap().to_string());
        }
        g
    }

    async fn init(&mut self) -> Value {
        let g = self
            .rpc(
                "initialize",
                json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "claude-code", "version": "x"}}),
            )
            .await;
        assert_eq!(g.status, StatusCode::OK, "{}", g.text);
        let _ = self
            .send(
                Method::POST,
                &self.base.clone(),
                Some(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
            )
            .await;
        g.json()
    }

    /// GET の流れを開き、届いたものを受け取る口を返す。
    async fn open_stream(&self) -> mpsc::Receiver<String> {
        let req = Request::builder()
            .method(Method::GET)
            .uri(&self.base)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.key))
            .header(header::ACCEPT, "text/event-stream")
            .header("mcp-session-id", self.session.clone().unwrap())
            .body(Full::new(Bytes::new()))
            .unwrap();
        let r = self.client.request(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let (tx, rx) = mpsc::channel(32);
        let mut body = r.into_body();
        tokio::spawn(async move {
            while let Some(Ok(f)) = body.frame().await {
                if let Ok(d) = f.into_data() {
                    let _ = tx.send(String::from_utf8_lossy(&d).to_string()).await;
                }
            }
        });
        rx
    }
}

async fn wait_for(rx: &mut mpsc::Receiver<String>, needle: &str) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some(s)) if s.contains(needle) => return true,
            Ok(Some(_)) => {}
            _ => return false,
        }
    }
}

async fn eventually(mut f: impl FnMut() -> bool) -> bool {
    for _ in 0..100 {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

fn def(key: &ServerKey, url: &str) -> ServerDef {
    let mut headers = BTreeMap::new();
    headers.insert("x-acme-key".to_string(), "STATIC-CANARY".to_string());
    ServerDef {
        key: key.clone(),
        transport: Transport::Http,
        url: url.into(),
        fingerprint: fingerprint("http", url, &["x-acme-key"]),
        headers,
        unusable: None,
        quiet: false,
    }
}

struct Setup {
    gw: Gateway,
    mem: Arc<Memory>,
    _dir: tempfile::TempDir,
    dir: std::path::PathBuf,
}

async fn gateway(account: &str, servers: Vec<ServerDef>) -> Setup {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("gw");
    let mem = Arc::new(Memory::default());
    let (gw, _task) = Gateway::start(Config {
        account: account.into(),
        key: format!("KEY-{account}"),
        port: 0,
        dir: dir.clone(),
        upstream: Upstream::new(ccc2_relay::Roots::Only(vec![]), Duration::from_secs(5))
            .or_else(|_| {
                Upstream::new(
                    ccc2_relay::Roots::Files(vec![ccc2_relay::SYSTEM_CERT_FILE.into()]),
                    Duration::from_secs(5),
                )
            })
            .unwrap(),
        tokens: Tokens::new(mem.clone(), account),
        servers,
    })
    .await
    .unwrap();
    Setup {
        gw,
        mem,
        _dir: t,
        dir,
    }
}

fn wiki() -> ServerKey {
    ServerKey::new("acme-bridge", "acme-bridge-wiki")
}

// ---------------- 試験 ----------------

#[tokio::test]
async fn relays_list_call_and_streaming_and_keeps_names() {
    let up = FakeServer::start(false).await;
    let s = gateway("work", vec![def(&wiki(), &up.url())]).await;
    let mut a = Agent::new(s.gw.port(), "work", &wiki(), "KEY-work");
    let init = a.init().await;
    assert_eq!(init["result"]["serverInfo"]["name"], "fake");
    assert_eq!(init["result"]["capabilities"]["tools"]["listChanged"], true);
    let sid = a.session.clone().unwrap();
    assert!(
        !sid.starts_with("up-session"),
        "gateway は自分のセッションの ID を出す"
    );

    let list = a.rpc("tools/list", json!({})).await.json();
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["echo", "slow"], "道具の名前は先のまま");

    let r = a
        .rpc(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "hi"}}),
        )
        .await;
    assert_eq!(r.json()["result"]["content"][0]["text"], "echo:hi");
    assert_eq!(r.headers["mcp-session-id"], sid.as_str());

    // SSE の応答（進み具合の知らせ → 結果）はそのまま流す
    let r = a
        .rpc("tools/call", json!({"name": "slow", "arguments": {}}))
        .await;
    assert!(
        r.headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    assert!(r.text.contains("notifications/progress"), "{}", r.text);
    assert_eq!(r.json()["result"]["content"][0]["text"], "done");

    // 先からの知らせ（GET の流れ）も claude へ届く
    let mut rx = a.open_stream().await;
    assert!(eventually(|| !up.st.lock().unwrap().streams.is_empty()).await);
    up.push(json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}));
    assert!(wait_for(&mut rx, "list_changed").await);

    // 先には固定の見出しが渡り、claude の鍵は渡らない
    {
        let st = up.st.lock().unwrap();
        assert_eq!(st.static_header.as_deref(), Some("STATIC-CANARY"));
        assert!(st.seen.iter().all(|(.., auth, _)| auth.is_none()));
    }
    let status = s.gw.status();
    let ss = status.server(&wiki()).unwrap();
    assert!(matches!(ss.conn, Conn::Connected { .. }));
    assert_eq!(ss.auth, Auth::NotRequired);
    assert_eq!(ss.tools, Some(2));
    assert_eq!(ss.calls, 2);
    // 見回り（つながっている先では何もしない。止まらない）
    tokio::time::timeout(Duration::from_secs(5), s.gw.tick())
        .await
        .expect("見回りが止まった");
    let saved = std::fs::read_to_string(s.dir.join("status.json")).unwrap();
    assert!(!saved.contains("STATIC-CANARY") && !saved.contains("KEY-work"));
    assert!(!saved.contains("/mcp"), "URL のパスは状態に出さない");
}

#[tokio::test]
async fn keys_accounts_and_unexpanded_variables_are_refused() {
    let up = FakeServer::start(false).await;
    let work = gateway("work", vec![def(&wiki(), &up.url())]).await;
    let home = gateway("home", vec![]).await;
    // 別のアカウントの鍵では入れない
    let mut a = Agent::new(work.gw.port(), "work", &wiki(), "KEY-home");
    assert_eq!(
        a.rpc("initialize", json!({})).await.status,
        StatusCode::FORBIDDEN
    );
    // 鍵が合っていても、パスのアカウントが違えば入れない
    let mut a = Agent::new(work.gw.port(), "home", &wiki(), "KEY-work");
    assert_eq!(
        a.rpc("initialize", json!({})).await.status,
        StatusCode::FORBIDDEN
    );
    // home の gateway には work のサーバーは無い（鍵が合っても）
    let mut a = Agent::new(home.gw.port(), "home", &wiki(), "KEY-home");
    assert_eq!(
        a.rpc("initialize", json!({})).await.status,
        StatusCode::NOT_FOUND
    );
    // 展開されていない変数は拒む
    let mut a = Agent::new(work.gw.port(), "work", &wiki(), "${CCC2_GW_KEY}");
    assert_eq!(
        a.rpc("initialize", json!({})).await.status,
        StatusCode::BAD_REQUEST
    );
    // 401 にしない（claude が gateway に OAuth を始めないように）
    let mut a = Agent::new(work.gw.port(), "work", &wiki(), "wrong");
    let g = a.rpc("initialize", json!({})).await;
    assert_eq!(g.status, StatusCode::FORBIDDEN);
    assert!(g.headers.get(header::WWW_AUTHENTICATE).is_none());
    assert!(
        up.st
            .lock()
            .unwrap()
            .seen
            .iter()
            .all(|(.., m)| m != "tools/call")
    );
}

#[tokio::test]
async fn upstream_session_loss_and_outage_are_recovered() {
    let up = FakeServer::start(false).await;
    let s = gateway("work", vec![def(&wiki(), &up.url())]).await;
    let mut a = Agent::new(s.gw.port(), "work", &wiki(), "KEY-work");
    a.init().await;
    let mut rx = a.open_stream().await;
    // 先のセッションが消えた（先が起動し直した）: gateway が張り直してやり直す
    up.st.lock().unwrap().sessions.clear();
    let r = a
        .rpc(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "again"}}),
        )
        .await;
    assert_eq!(r.json()["result"]["content"][0]["text"], "echo:again");
    // 先が落ちた: 理由つきのエラー（道具の結果）と状態
    up.st.lock().unwrap().down = true;
    let r = a
        .rpc(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "x"}}),
        )
        .await
        .json();
    assert_eq!(r["result"]["isError"], true);
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("先につながりません")
    );
    assert!(matches!(
        s.gw.status().server(&wiki()).unwrap().conn,
        Conn::Unreachable { .. }
    ));
    // 一覧は最後に知ったものを出す（名前を消さない）
    let l = a.rpc("tools/list", json!({})).await.json();
    assert_eq!(l["result"]["tools"].as_array().unwrap().len(), 2);
    // 先が戻り、人間が「つなぎ直す」: つながり、一覧の変化を知らせる
    up.st.lock().unwrap().down = false;
    let text = s.gw.reconnect(&wiki()).await.unwrap();
    assert!(text.contains("つながっています"), "{text}");
    assert!(wait_for(&mut rx, "notifications/tools/list_changed").await);
    let r = a
        .rpc(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "back"}}),
        )
        .await;
    assert_eq!(r.json()["result"]["content"][0]["text"], "echo:back");
}

#[tokio::test]
async fn removed_and_changed_servers_notify_and_answer_locally() {
    let up = FakeServer::start(false).await;
    let s = gateway("work", vec![def(&wiki(), &up.url())]).await;
    let mut a = Agent::new(s.gw.port(), "work", &wiki(), "KEY-work");
    a.init().await;
    let mut rx = a.open_stream().await;
    s.gw.set_servers(vec![]).await;
    assert!(wait_for(&mut rx, "notifications/tools/list_changed").await);
    let l = a.rpc("tools/list", json!({})).await.json();
    assert_eq!(l["result"]["tools"], json!([]));
    let r = a
        .rpc("tools/call", json!({"name": "echo", "arguments": {}}))
        .await
        .json();
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("外されました")
    );
    assert_eq!(s.gw.status().server(&wiki()).unwrap().conn, Conn::Removed);
    // 戻すと（先が変わっても同じ名前なら）次の呼び出しから使える
    let up2 = FakeServer::start(false).await;
    s.gw.set_servers(vec![def(&wiki(), &up2.url())]).await;
    let r = a
        .rpc(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "new"}}),
        )
        .await;
    assert_eq!(r.json()["result"]["content"][0]["text"], "echo:new");
    assert!(
        up2.st
            .lock()
            .unwrap()
            .seen
            .iter()
            .any(|(.., m)| m == "tools/call")
    );
}

/// ブラウザの代わりに認可の URL を開き、戻り先（gateway）へ行く。
async fn consent_in_browser(url: &str) -> String {
    let c: Client<HttpConnector, Full<Bytes>> = Client::builder(TokioExecutor::new()).build_http();
    let r = c
        .request(Request::get(url).body(Full::new(Bytes::new())).unwrap())
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FOUND);
    let back = r.headers()[header::LOCATION].to_str().unwrap().to_string();
    let r = c
        .request(Request::get(&back).body(Full::new(Bytes::new())).unwrap())
        .await
        .unwrap();
    String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

#[tokio::test]
async fn oauth_consent_refresh_and_relogin() {
    let up = FakeServer::start(true).await;
    let s = gateway("work", vec![def(&wiki(), &up.url())]).await;
    // 起動の試しで「同意待ち」になる
    assert!(
        eventually(|| matches!(
            s.gw.status().server(&wiki()).unwrap().auth,
            Auth::NeedsConsent { .. }
        ))
        .await
    );
    let mut a = Agent::new(s.gw.port(), "work", &wiki(), "KEY-work");
    let init = a.init().await;
    // claude からは認証の要らないサーバーに見える（authenticate の道具は出ない）
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("同意")
    );
    let r = a
        .rpc("tools/call", json!({"name": "echo", "arguments": {}}))
        .await
        .json();
    assert_eq!(r["result"]["isError"], true);
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("人間の同意を待っています")
    );
    let mut rx = a.open_stream().await;

    // 人間が「ブラウザで同意する」を押す
    let url = s.gw.start_consent(&wiki(), false).await.unwrap();
    assert!(url.contains("code_challenge="));
    assert!(matches!(
        s.gw.status().server(&wiki()).unwrap().auth,
        Auth::Pending { .. }
    ));
    let page = consent_in_browser(&url).await;
    assert!(page.contains("同意が済みました"), "{page}");
    let st = s.gw.status();
    assert!(matches!(
        st.server(&wiki()).unwrap().auth,
        Auth::Ok {
            expires_at: Some(_)
        }
    ));
    assert!(wait_for(&mut rx, "notifications/tools/list_changed").await);
    let r = a
        .rpc(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "ok"}}),
        )
        .await;
    assert_eq!(r.json()["result"]["content"][0]["text"], "echo:ok");

    // トークンはアカウントの Keychain の項目にだけあり、状態・ファイルに出ない
    let item = s.mem.raw("ccc2", "mcp:work").unwrap();
    assert!(item.contains("AT-") && item.contains("RT-"));
    let saved = std::fs::read_to_string(s.dir.join("status.json")).unwrap();
    assert!(!saved.contains("AT-") && !saved.contains("RT-"));
    for e in std::fs::read_dir(&s.dir).unwrap().flatten() {
        if e.path().is_file() {
            let t = std::fs::read_to_string(e.path()).unwrap_or_default();
            assert!(
                !t.contains("AT-") && !t.contains("RT-"),
                "{}",
                e.path().display()
            );
        }
    }

    // access token が切れた（先が 401）: refresh で取り直して 1 回だけやり直す
    up.st.lock().unwrap().valid.clear();
    let r = a
        .rpc(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "refreshed"}}),
        )
        .await;
    assert_eq!(r.json()["result"]["content"][0]["text"], "echo:refreshed");
    let used: Vec<String> = up
        .st
        .lock()
        .unwrap()
        .seen
        .iter()
        .filter_map(|(.., a, m)| (m == "tools/call").then(|| a.clone()).flatten())
        .collect();
    assert_ne!(
        used.first(),
        used.last(),
        "取り直した新しいトークンで呼んだ"
    );

    // 認可サーバーが一時的に落ちた: トークンは捨てず、同意も頼まない（つながったら取り直す）
    {
        let mut st = up.st.lock().unwrap();
        st.valid.clear();
        st.token_down = true;
    }
    let r = a
        .rpc("tools/call", json!({"name": "echo", "arguments": {}}))
        .await
        .json();
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("トークンを取り直せません"),
        "{r}"
    );
    assert!(s.mem.raw("ccc2", "mcp:work").unwrap().contains("RT-"));
    assert!(matches!(
        s.gw.status().server(&wiki()).unwrap().auth,
        Auth::RefreshFailed { .. }
    ));
    up.st.lock().unwrap().token_down = false;
    let r = a
        .rpc(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "up"}}),
        )
        .await;
    assert_eq!(r.json()["result"]["content"][0]["text"], "echo:up");

    // refresh も断られた: 同意待ちに戻り、呼び出しは理由つきのエラー
    {
        let mut st = up.st.lock().unwrap();
        st.valid.clear();
        st.reject_refresh = true;
    }
    let r = a
        .rpc("tools/call", json!({"name": "echo", "arguments": {}}))
        .await
        .json();
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("同意")
    );
    assert!(matches!(
        s.gw.status().server(&wiki()).unwrap().auth,
        Auth::NeedsConsent { .. }
    ));

    // 認証のやり直し（トークンを捨てて同意）。登録した client は使い回す
    up.st.lock().unwrap().reject_refresh = false;
    let url = s.gw.start_consent(&wiki(), true).await.unwrap();
    assert!(consent_in_browser(&url).await.contains("同意が済みました"));
    assert_eq!(up.st.lock().unwrap().clients.len(), 1);
    let r = a
        .rpc(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "again"}}),
        )
        .await;
    assert_eq!(r.json()["result"]["content"][0]["text"], "echo:again");
}

#[tokio::test]
async fn expiring_tokens_are_refreshed_before_use() {
    let up = FakeServer::start(true).await;
    // 寿命の短いトークン: 寿命の半分を過ぎたら使う前に取り直す（取った直後は取り直さない）
    up.st.lock().unwrap().expires_in = 1;
    let s = gateway("work", vec![def(&wiki(), &up.url())]).await;
    let url = s.gw.start_consent(&wiki(), false).await.unwrap();
    consent_in_browser(&url).await;
    let before = up.st.lock().unwrap().valid.clone();
    let mut fresh = Agent::new(s.gw.port(), "work", &wiki(), "KEY-work");
    fresh.init().await;
    assert_eq!(
        before,
        up.st.lock().unwrap().valid.clone(),
        "取った直後は取り直さない"
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    let mut a = Agent::new(s.gw.port(), "work", &wiki(), "KEY-work");
    a.init().await;
    let after = up.st.lock().unwrap().valid.clone();
    assert_ne!(before, after, "期限の近いトークンは初期化の前に取り直す");
}

#[tokio::test]
async fn control_socket_reports_and_operates_without_values() {
    let up = FakeServer::start(true).await;
    let s = gateway("work", vec![def(&wiki(), &up.url())]).await;
    // unix socket のパスは短く（104 文字まで）
    let sock = std::env::temp_dir().join(format!("ccc2-gw-{}.sock", std::process::id()));
    let up2 = up.clone();
    let reload: control::Reload = Arc::new(move || Some(vec![def(&wiki(), &up2.url())]));
    let stopped = Arc::new(Mutex::new(false));
    let st2 = stopped.clone();
    let gw = s.gw.clone();
    let p = sock.clone();
    tokio::spawn(async move {
        control::serve(
            &p,
            gw,
            reload,
            Arc::new(move || *st2.lock().unwrap() = true),
        )
        .await
    });
    assert!(eventually(|| sock.exists()).await);
    let sock2 = sock.clone();
    let call = move |v: Value| {
        let p = sock2.clone();
        async move {
            tokio::task::spawn_blocking(move || control::call(&p, &v, Duration::from_secs(10)))
                .await
                .unwrap()
        }
    };
    let st = call(json!({"op": "status"})).await.unwrap();
    assert_eq!(st["account"], "work");
    let r = call(json!({"op": "consent", "server": "acme-bridge/acme-bridge-wiki"}))
        .await
        .unwrap();
    let url = r["url"].as_str().unwrap().to_string();
    // ブラウザが開けないときの貼り戻し: 認可の後の戻り先の URL を渡す
    let c: Client<HttpConnector, Full<Bytes>> = Client::builder(TokioExecutor::new()).build_http();
    let back = c
        .request(Request::get(&url).body(Full::new(Bytes::new())).unwrap())
        .await
        .unwrap()
        .headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_string();
    let r = call(json!({"op": "finish", "url": back})).await.unwrap();
    assert_eq!(r["server"], "acme-bridge/acme-bridge-wiki");
    let st = call(json!({"op": "status"})).await.unwrap();
    let text = st.to_string();
    assert!(!text.contains("AT-") && !text.contains("KEY-work"));
    assert_eq!(st["servers"][0]["auth"]["state"], "ok");
    assert!(
        call(json!({"op": "reconnect", "server": "acme-bridge/acme-bridge-wiki"}))
            .await
            .is_ok()
    );
    assert!(call(json!({"op": "reload"})).await.is_ok());
    assert!(
        call(json!({"op": "reconnect", "server": "x/y"}))
            .await
            .is_err()
    );
    call(json!({"op": "stop"})).await.unwrap();
    assert!(eventually(|| *stopped.lock().unwrap()).await);
    let _ = std::fs::remove_file(&sock);
}

#[allow(dead_code)]
fn _types(_: GwBody) {}

// ---------------- 段階 ③: stdio と sse ----------------

/// 試し用の stdio の MCP（架空の `acme-local`）。1 行に 1 つの JSON-RPC を読み、決まった答えを返す。
/// 道具: echo（文を返す）・env（作業ディレクトリと環境変数）・count（プロセスの中の数を 1 つ増やす）・crash（答えずに終わる）・
/// notify（一覧の変化を知らせてから答える）・ask（先から roots/list を問い合わせ、答えが来てから答える）。
/// `stubborn` を渡すと SIGTERM を無視し、標準入力が閉じても終わらない（止まらない子のプロセス）。
const FAKE_STDIO: &str = r#"
if [ "$1" = stubborn ]; then trap '' TERM; fi
echo $$ >> pids
n=0
reply() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -nE 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
  m=$(printf '%s' "$line" | sed -nE 's/.*"method":"([^"]*)".*/\1/p')
  [ -z "$id" ] && continue
  case "$m" in
    initialize) reply "$id" '{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"acme-local","version":"1"}}' ;;
    tools/list) reply "$id" '{"tools":[{"name":"echo","inputSchema":{"type":"object"}},{"name":"env","inputSchema":{"type":"object"}},{"name":"count","inputSchema":{"type":"object"}},{"name":"crash","inputSchema":{"type":"object"}}]}' ;;
    tools/call)
      t=$(printf '%s' "$line" | sed -nE 's/.*"name":"([^"]*)".*/\1/p')
      case "$t" in
        echo) x=$(printf '%s' "$line" | sed -nE 's/.*"text":"([^"]*)".*/\1/p'); reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"local:$x\"}]}" ;;
        env) reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"pwd=$(pwd) token=${ACME_TOKEN:-none} home=${HOME:-none} root=${CLAUDE_PLUGIN_ROOT:-none}\"}]}" ;;
        count) n=$((n+1)); reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"n=$n\"}]}" ;;
        crash) exit 3 ;;
        notify) printf '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}\n'; reply "$id" '{"content":[{"type":"text","text":"notified"}]}' ;;
        ask) printf '{"jsonrpc":"2.0","id":"srv-1","method":"roots/list"}\n'
             IFS= read -r back
             case "$back" in *srv-1*roots*|*roots*srv-1*) a=answered ;; *) a=wrong ;; esac
             reply "$id" "{\"content\":[{\"type\":\"text\",\"text\":\"$a\"}]}" ;;
      esac ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"nope"}}\n' "$id" ;;
  esac
done
if [ "$1" = stubborn ]; then while :; do sleep 1; done; fi
"#;

fn local_key() -> ServerKey {
    ServerKey::new("acme-tools", "acme-local")
}

/// stdio の定義（作業ディレクトリに試しのスクリプトを置く）。
fn stdio_def(key: &ServerKey, dir: &std::path::Path, mode: &str, shared: bool) -> ServerDef {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("server.sh"), FAKE_STDIO).unwrap();
    let mut env = BTreeMap::new();
    env.insert("PATH".to_string(), "/usr/bin:/bin".to_string());
    env.insert("ACME_TOKEN".to_string(), "SECRET-CANARY".to_string());
    env.insert(
        "CLAUDE_PLUGIN_ROOT".to_string(),
        "/plugins/acme-tools".to_string(),
    );
    let args = vec![
        dir.join("server.sh").display().to_string(),
        mode.to_string(),
    ];
    ServerDef {
        key: key.clone(),
        transport: Transport::Stdio(StdioSpec {
            command: "sh".into(),
            args: args.clone(),
            env,
            cwd: dir.to_path_buf(),
            cwd_fixed: false,
            shared,
        }),
        url: String::new(),
        headers: BTreeMap::new(),
        fingerprint: fingerprint("stdio", &format!("sh {}", args.join(" ")), &[]),
        unusable: None,
        quiet: false,
    }
}

fn pids(dir: &std::path::Path) -> Vec<u32> {
    std::fs::read_to_string(dir.join("pids"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

fn text_of(v: &Value) -> String {
    v["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

async fn call_tool(a: &mut Agent, name: &str, args: Value) -> Value {
    a.rpc("tools/call", json!({"name": name, "arguments": args}))
        .await
        .json()
}

#[tokio::test]
async fn stdio_servers_are_started_as_children_and_relayed() {
    let t = tempfile::tempdir().unwrap();
    let work = t.path().join("acme-local");
    let s = gateway("work", vec![stdio_def(&local_key(), &work, "", false)]).await;
    // 起動の試しで道具の一覧を控え、試しのプロセスは止める
    assert!(eventually(|| s.gw.status().server(&local_key()).unwrap().tools == Some(4)).await);
    assert!(eventually(|| s.gw.status().server(&local_key()).unwrap().processes == Some(0)).await);

    let mut a = Agent::new(s.gw.port(), "work", &local_key(), "KEY-work");
    let init = a.init().await;
    assert_eq!(init["result"]["serverInfo"]["name"], "acme-local");
    assert_eq!(init["result"]["capabilities"]["tools"]["listChanged"], true);
    let list = a.rpc("tools/list", json!({})).await.json();
    assert_eq!(list["id"], 7, "答えの id は claude の id に戻す");
    assert_eq!(list["result"]["tools"][0]["name"], "echo");
    let r = call_tool(&mut a, "echo", json!({"text": "hi"})).await;
    assert_eq!(text_of(&r), "local:hi");

    // 作業ディレクトリと環境変数は定義のものだけ（gateway の環境変数を丸ごとは渡さない）
    let env = text_of(&call_tool(&mut a, "env", json!({})).await);
    let cwd = std::fs::canonicalize(&work).unwrap();
    assert!(env.contains(&format!("pwd={}", cwd.display())), "{env}");
    assert!(
        env.contains("token=SECRET-CANARY") && env.contains("home=none"),
        "{env}"
    );
    assert!(env.contains("root=/plugins/acme-tools"), "{env}");

    // 状態: 種類・コマンドの名前・子のプロセスの数（引数・環境変数の値は出さない）
    let st = s.gw.status();
    let ss = st.server(&local_key()).unwrap();
    assert_eq!(ss.kind, "stdio");
    assert_eq!(ss.host, "sh");
    assert_eq!(ss.processes, Some(1));
    assert!(matches!(ss.conn, Conn::Connected { .. }));
    assert_eq!(ss.auth, Auth::NotRequired);
    assert_eq!(ss.calls, 2);
    let saved = std::fs::read_to_string(s.dir.join("status.json")).unwrap();
    assert!(!saved.contains("SECRET-CANARY") && !saved.contains("server.sh"));
    assert!(!format!("{:?}", stdio_def(&local_key(), &work, "", false)).contains("SECRET-CANARY"));

    // claude がセッションを閉じると子のプロセスも止まる
    let pid = *pids(&work).last().unwrap();
    assert!(crate::alive(pid));
    a.send(Method::DELETE, &a.base.clone(), None).await;
    assert!(
        eventually(|| !crate::alive(pid)).await,
        "子のプロセスが止まらない"
    );
}

#[tokio::test]
async fn stdio_processes_are_per_session_unless_shared() {
    let t = tempfile::tempdir().unwrap();
    let solo = ServerKey::new("acme-tools", "solo");
    let shared = ServerKey::new("acme-tools", "shared");
    let s = gateway(
        "work",
        vec![
            stdio_def(&solo, &t.path().join("solo"), "", false),
            stdio_def(&shared, &t.path().join("shared"), "", true),
        ],
    )
    .await;
    let mut a1 = Agent::new(s.gw.port(), "work", &solo, "KEY-work");
    let mut a2 = Agent::new(s.gw.port(), "work", &solo, "KEY-work");
    a1.init().await;
    a2.init().await;
    assert_eq!(
        text_of(&call_tool(&mut a1, "count", json!({})).await),
        "n=1"
    );
    assert_eq!(
        text_of(&call_tool(&mut a2, "count", json!({})).await),
        "n=1",
        "セッションごとに別のプロセス（状態が混ざらない）"
    );
    assert_eq!(s.gw.status().server(&solo).unwrap().processes, Some(2));

    let mut b1 = Agent::new(s.gw.port(), "work", &shared, "KEY-work");
    let mut b2 = Agent::new(s.gw.port(), "work", &shared, "KEY-work");
    b1.init().await;
    b2.init().await;
    let first = text_of(&call_tool(&mut b1, "count", json!({})).await);
    let second = text_of(&call_tool(&mut b2, "count", json!({})).await);
    assert_eq!(
        (first.as_str(), second.as_str()),
        ("n=1", "n=2"),
        "共有は 1 つのプロセス"
    );
    let st = s.gw.status();
    assert_eq!(st.server(&shared).unwrap().processes, Some(1));
    assert!(st.server(&shared).unwrap().shared);
    // 共有の線はセッションが閉じても残る
    b1.send(Method::DELETE, &b1.base.clone(), None).await;
    assert_eq!(
        text_of(&call_tool(&mut b2, "count", json!({})).await),
        "n=3"
    );
    // gateway が終わるときは子のプロセスをすべて止める
    let all: Vec<u32> = pids(&t.path().join("solo"))
        .into_iter()
        .chain(pids(&t.path().join("shared")))
        .collect();
    let gw = s.gw.clone();
    tokio::task::spawn_blocking(move || gw.stop_children())
        .await
        .unwrap();
    assert!(eventually(|| all.iter().all(|p| !crate::alive(*p))).await);
}

#[tokio::test]
async fn crashed_children_are_reported_and_restarted() {
    let t = tempfile::tempdir().unwrap();
    let work = t.path().join("acme-local");
    let s = gateway("work", vec![stdio_def(&local_key(), &work, "", false)]).await;
    let mut a = Agent::new(s.gw.port(), "work", &local_key(), "KEY-work");
    a.init().await;
    let mut rx = a.open_stream().await;
    assert_eq!(text_of(&call_tool(&mut a, "count", json!({})).await), "n=1");
    // 呼び出しの途中で落ちた: その呼び出しは理由つきのエラー（やり直さない）。状態は「つながりません」
    let r = call_tool(&mut a, "crash", json!({})).await;
    assert_eq!(r["result"]["isError"], true);
    let text = text_of(&r);
    assert!(
        text.contains("子のプロセスが終わりました") && text.contains("終了コード 3"),
        "{text}"
    );
    assert!(
        eventually(|| matches!(
            s.gw.status().server(&local_key()).unwrap().conn,
            Conn::Unreachable { .. }
        ))
        .await
    );
    // ここまでに届いた知らせ（起動のときの試しの list_changed など）は捨てる。
    // 残すと、起動し直しで知らせが出なくても試しの知らせで通ってしまう（試しが流れを開く前に済むと落ちる不安定な試験だった）
    while rx.try_recv().is_ok() {}
    // 次の呼び出しで起動し直す（新しいプロセスなので数は 1 から）。つながったら一覧の変化を知らせる
    assert_eq!(text_of(&call_tool(&mut a, "count", json!({})).await), "n=1");
    assert!(matches!(
        s.gw.status().server(&local_key()).unwrap().conn,
        Conn::Connected { .. }
    ));
    assert!(wait_for(&mut rx, "list_changed").await);
    // 起動できないコマンドは「つながりません」と理由
    let mut bad = stdio_def(&local_key(), &work, "", false);
    if let Transport::Stdio(x) = &mut bad.transport {
        x.command = "acme-missing-tool".into();
    }
    bad.fingerprint = "other".into();
    s.gw.set_servers(vec![bad]).await;
    let r = call_tool(&mut a, "echo", json!({"text": "x"})).await;
    assert!(text_of(&r).contains("見つかりません"), "{r}");
}

#[tokio::test]
async fn stdio_notifications_and_server_requests_reach_the_agent() {
    let t = tempfile::tempdir().unwrap();
    let work = t.path().join("acme-local");
    let s = gateway("work", vec![stdio_def(&local_key(), &work, "", false)]).await;
    let mut a = Agent::new(s.gw.port(), "work", &local_key(), "KEY-work");
    a.init().await;
    let mut rx = a.open_stream().await;
    let r = call_tool(&mut a, "notify", json!({})).await;
    assert_eq!(text_of(&r), "notified");
    assert!(wait_for(&mut rx, "notifications/tools/list_changed").await);
    // 先からの問い合わせ（roots/list）は claude の流れへ。claude の答えは先へ
    let base = a.base.clone();
    let session = a.session.clone();
    let key = a.key.clone();
    let port = s.gw.port();
    let ask = tokio::spawn(async move {
        let mut b = Agent::new(port, "work", &local_key(), &key);
        b.base = base;
        b.session = session;
        call_tool(&mut b, "ask", json!({})).await
    });
    assert!(wait_for(&mut rx, "roots/list").await);
    let g = a
        .send(
            Method::POST,
            &a.base.clone(),
            Some(json!({"jsonrpc": "2.0", "id": "srv-1", "result": {"roots": []}})),
        )
        .await;
    assert_eq!(g.status, StatusCode::ACCEPTED);
    assert_eq!(text_of(&ask.await.unwrap()), "answered");
}

#[tokio::test]
async fn stubborn_children_are_killed() {
    let t = tempfile::tempdir().unwrap();
    let work = t.path().join("acme-local");
    let s = gateway(
        "work",
        vec![stdio_def(&local_key(), &work, "stubborn", false)],
    )
    .await;
    let mut a = Agent::new(s.gw.port(), "work", &local_key(), "KEY-work");
    a.init().await;
    assert_eq!(
        text_of(&call_tool(&mut a, "echo", json!({"text": "x"})).await),
        "local:x"
    );
    let pid = *pids(&work).last().unwrap();
    // 外すと止める: 標準入力を閉じても SIGTERM でも止まらないので、SIGKILL で止める（2 秒 + 3 秒の後）
    s.gw.set_servers(vec![]).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        crate::alive(pid),
        "すぐには殺さない（標準入力を閉じて待つ）"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while crate::alive(pid) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!crate::alive(pid), "止まらない子のプロセスが残った");
}

fn sse_def(key: &ServerKey, url: &str) -> ServerDef {
    ServerDef {
        transport: Transport::Sse,
        fingerprint: fingerprint("sse", url, &["x-acme-key"]),
        ..def(key, url)
    }
}

fn events() -> ServerKey {
    ServerKey::new("acme-bridge", "acme-events")
}

#[tokio::test]
async fn sse_servers_are_relayed_with_notifications() {
    let up = FakeServer::start(false).await;
    let s = gateway("work", vec![sse_def(&events(), &up.sse_url())]).await;
    let mut a = Agent::new(s.gw.port(), "work", &events(), "KEY-work");
    let init = a.init().await;
    assert_eq!(init["result"]["serverInfo"]["name"], "fake-sse");
    let list = a.rpc("tools/list", json!({})).await.json();
    assert_eq!(list["result"]["tools"][0]["name"], "echo");
    let r = call_tool(&mut a, "echo", json!({"text": "hi"})).await;
    assert_eq!(text_of(&r), "sse:hi");
    // 先からの知らせ（流れ）は claude の流れへ
    let mut rx = a.open_stream().await;
    up.push(json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}));
    assert!(wait_for(&mut rx, "list_changed").await);
    // 固定の見出しは先へ、claude の鍵は渡さない
    {
        let st = up.st.lock().unwrap();
        assert_eq!(st.static_header.as_deref(), Some("STATIC-CANARY"));
        assert!(st.seen.iter().all(|(.., auth, _)| auth.is_none()));
    }
    let st = s.gw.status();
    let ss = st.server(&events()).unwrap();
    assert_eq!(ss.kind, "sse");
    assert_eq!(ss.host, up.origin());
    assert!(matches!(ss.conn, Conn::Connected { .. }));
    // 先のセッションが消えた（先が起動し直した）: 張り直して 1 回やり直す
    up.st.lock().unwrap().sse.clear();
    let r = call_tool(&mut a, "echo", json!({"text": "again"})).await;
    assert_eq!(text_of(&r), "sse:again");
    // 先が落ちた: 理由つきのエラーと状態。人間の「つなぎ直す」で戻る
    up.st.lock().unwrap().sse.clear();
    up.st.lock().unwrap().down = true;
    let r = call_tool(&mut a, "echo", json!({"text": "x"})).await;
    assert_eq!(r["result"]["isError"], true);
    assert!(matches!(
        s.gw.status().server(&events()).unwrap().conn,
        Conn::Unreachable { .. }
    ));
    up.st.lock().unwrap().down = false;
    let text = s.gw.reconnect(&events()).await.unwrap();
    assert!(text.contains("つながっています"), "{text}");
    assert!(wait_for(&mut rx, "list_changed").await);
    let r = call_tool(&mut a, "echo", json!({"text": "back"})).await;
    assert_eq!(text_of(&r), "sse:back");
}

#[tokio::test]
async fn sse_consent_and_refresh_follow_the_http_rules() {
    let up = FakeServer::start(true).await;
    let s = gateway("work", vec![sse_def(&events(), &up.sse_url())]).await;
    assert!(
        eventually(|| matches!(
            s.gw.status().server(&events()).unwrap().auth,
            Auth::NeedsConsent { .. }
        ))
        .await
    );
    let mut a = Agent::new(s.gw.port(), "work", &events(), "KEY-work");
    a.init().await;
    let r = call_tool(&mut a, "echo", json!({})).await;
    assert!(text_of(&r).contains("人間の同意を待っています"), "{r}");
    let mut rx = a.open_stream().await;
    let url = s.gw.start_consent(&events(), false).await.unwrap();
    assert!(consent_in_browser(&url).await.contains("同意が済みました"));
    assert!(
        wait_for(&mut rx, "list_changed").await,
        "同意が済んだら一覧の変化を知らせる"
    );
    let r = call_tool(&mut a, "echo", json!({"text": "ok"})).await;
    assert_eq!(text_of(&r), "sse:ok");
    // トークンが切れた（POST が 401）: refresh で取り直し、張り直して 1 回だけやり直す
    up.st.lock().unwrap().valid.clear();
    let r = call_tool(&mut a, "echo", json!({"text": "refreshed"})).await;
    assert_eq!(text_of(&r), "sse:refreshed");
    // refresh も断られた: 同意待ち
    {
        let mut st = up.st.lock().unwrap();
        st.valid.clear();
        st.reject_refresh = true;
    }
    let r = call_tool(&mut a, "echo", json!({})).await;
    assert!(text_of(&r).contains("同意"), "{r}");
    assert!(matches!(
        s.gw.status().server(&events()).unwrap().auth,
        Auth::NeedsConsent { .. }
    ));
    // トークンは Keychain の項目にだけ
    let saved = std::fs::read_to_string(s.dir.join("status.json")).unwrap();
    assert!(!saved.contains("AT-") && !saved.contains("RT-"));
}

/// 作業ディレクトリの見出しの形（`ccc2 exec` と同じ: パーセント符号化）。
fn enc_cwd(p: &std::path::Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut o = String::new();
    for &b in p.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

#[test]
fn agent_cwd_must_be_an_existing_directory_inside_the_account() {
    use crate::gateway::check_cwd;
    let t = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(t.path())
        .unwrap()
        .join("acme-project");
    let inner = root.join("作業");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(root.join("file.txt"), "x").unwrap();
    let out = tempfile::tempdir().unwrap();
    let outside = std::fs::canonicalize(out.path()).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
    let roots = vec![root.clone()];

    assert_eq!(check_cwd(&enc_cwd(&root), &roots).unwrap(), root);
    assert_eq!(
        check_cwd(&enc_cwd(&inner), &roots).unwrap(),
        inner,
        "日本語の名前も符号化して渡せる"
    );
    let why = |raw: &str| check_cwd(raw, &roots).unwrap_err();
    assert_eq!(why(&enc_cwd(&outside)), "アカウントの範囲の外です");
    assert_eq!(
        why(&enc_cwd(&root.join("escape"))),
        "アカウントの範囲の外です",
        "リンクで外へ出られない"
    );
    assert_eq!(
        why(&format!(
            "{}{}{}",
            enc_cwd(&root),
            "/..".repeat(root.components().count()),
            enc_cwd(&outside)
        )),
        "アカウントの範囲の外です",
        ".. で外へ出られない"
    );
    assert_eq!(why("acme-project"), "絶対パスではありません");
    assert_eq!(why(&enc_cwd(&root.join("no-such"))), "ありません");
    assert_eq!(
        why(&enc_cwd(&root.join("file.txt"))),
        "ディレクトリではありません"
    );
    assert_eq!(why("/a%zz"), "符号化が正しくありません");
    assert_eq!(why("/a%00b"), "符号化が正しくありません");
    assert_eq!(
        check_cwd(&enc_cwd(&root), &[]).unwrap_err(),
        "アカウントの範囲の外です",
        "範囲が無ければ受け付けない"
    );
}

#[tokio::test]
async fn per_session_stdio_children_start_in_the_agents_working_directory() {
    let t = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(t.path()).unwrap();
    let work = base.join("acme-local");
    let project = base.join("projects/acme-app");
    std::fs::create_dir_all(&project).unwrap();
    let out = tempfile::tempdir().unwrap();
    let outside = std::fs::canonicalize(out.path()).unwrap();
    let shared_key = ServerKey::new("acme-tools", "acme-shared");
    let fixed_key = ServerKey::new("acme-tools", "acme-fixed");
    let mut fixed = stdio_def(&fixed_key, &base.join("acme-fixed"), "", false);
    if let Transport::Stdio(sp) = &mut fixed.transport {
        sp.cwd_fixed = true;
    }
    let s = gateway(
        "work",
        vec![
            stdio_def(&local_key(), &work, "", false),
            stdio_def(&shared_key, &base.join("acme-shared"), "", true),
            fixed,
        ],
    )
    .await;
    s.gw.set_cwd_roots(vec![base.join("projects"), base.join("no-such-root")]);
    let pwd = |key: &ServerKey, cwd: Option<String>| {
        let mut a = Agent::new(s.gw.port(), "work", key, "KEY-work");
        a.cwd = cwd;
        async move {
            a.init().await;
            let env = text_of(&call_tool(&mut a, "env", json!({})).await);
            env.split(' ')
                .next()
                .unwrap()
                .trim_start_matches("pwd=")
                .to_string()
        }
    };
    let show = |p: &std::path::Path| p.display().to_string();
    // セッションごと: エージェントの作業ディレクトリ
    assert_eq!(
        pwd(&local_key(), Some(enc_cwd(&project))).await,
        show(&project)
    );
    // 見出しが無い・展開されていない・範囲の外・無い: 既定の場所（定義の cwd か plugin のデータ）
    assert_eq!(pwd(&local_key(), None).await, show(&work));
    assert_eq!(
        pwd(&local_key(), Some("${CCC2_AGENT_CWD}".into())).await,
        show(&work)
    );
    assert_eq!(
        pwd(&local_key(), Some(enc_cwd(&outside))).await,
        show(&work),
        "範囲の外は使わない"
    );
    assert_eq!(
        pwd(&local_key(), Some(enc_cwd(&project.join("gone")))).await,
        show(&work)
    );
    // 共有の子・定義に cwd があるもの: 既定の場所のまま
    assert_eq!(
        pwd(&shared_key, Some(enc_cwd(&project))).await,
        show(&base.join("acme-shared"))
    );
    assert_eq!(
        pwd(&fixed_key, Some(enc_cwd(&project))).await,
        show(&base.join("acme-fixed"))
    );
    // 範囲の外を指しても、外のディレクトリには何も書かれない（子を起動していない）
    assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
}

/// 同意の知らせを止めたサーバー（quiet）: 同意待ちでも状態はそのまま出し（quiet の印つき）、initialize に instructions を出さず、
/// 道具の呼び出しには「Main session に知らせる必要はない」と返す。入り切りだけの読み直しでは、つなぎ直さない
#[tokio::test]
async fn quiet_servers_wait_for_consent_without_asking_agents_to_tell() {
    let up = FakeServer::start(true).await;
    let quiet = ServerDef {
        quiet: true,
        ..def(&wiki(), &up.url())
    };
    let s = gateway("work", vec![quiet.clone()]).await;
    assert!(
        eventually(|| matches!(
            s.gw.status().server(&wiki()).unwrap().auth,
            Auth::NeedsConsent { .. }
        ))
        .await
    );
    let st = s.gw.status();
    let me = st.server(&wiki()).unwrap();
    assert!(me.quiet);
    assert!(me.summary().contains("同意待ち") && me.summary().contains("知らせは止めています"));
    let saved = std::fs::read_to_string(s.dir.join("status.json")).unwrap();
    assert!(
        saved.contains("\"quiet\": true") || saved.contains("\"quiet\":true"),
        "{saved}"
    );

    let mut a = Agent::new(s.gw.port(), "work", &wiki(), "KEY-work");
    let init = a.init().await;
    assert!(init["result"].get("instructions").is_none(), "{init}");
    let r = a
        .rpc("tools/call", json!({"name": "echo", "arguments": {}}))
        .await
        .json();
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("知らせる必要はありません"), "{text}");
    assert!(
        !text.contains("急ぐときは Main session に知らせて"),
        "{text}"
    );

    // 止めていても、人間は同意を始められる
    let url = s.gw.start_consent(&wiki(), false).await.unwrap();
    assert!(url.contains("code_challenge="));

    // 知らせを入れ直す（読み直し）: 同じサーバーのまま（同意の途中を保つ）、文は元に戻る
    let mut rx = a.open_stream().await;
    s.gw.set_servers(vec![ServerDef {
        quiet: false,
        ..quiet
    }])
    .await;
    let st = s.gw.status();
    let me = st.server(&wiki()).unwrap();
    assert!(!me.quiet);
    assert!(matches!(me.auth, Auth::Pending { .. }), "{:?}", me.auth);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), async {
            wait_for(&mut rx, "notifications/tools/list_changed").await
        })
        .await
        .map(|b| !b)
        .unwrap_or(true),
        "入り切りだけではつなぎ直さない"
    );
    let r = a
        .rpc("tools/call", json!({"name": "echo", "arguments": {}}))
        .await
        .json();
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("人間の同意を待っています")
    );
}

/// 実行ファイルの印（Epic #245）: set_build で status.json に書き、状態にも出る（GUI が古いビルドの gateway を見分ける）
#[tokio::test]
async fn build_is_written_to_status_json() {
    let s = gateway("work", vec![]).await;
    assert!(
        crate::read_status(s.dir.parent().unwrap())
            .unwrap()
            .build
            .is_none()
    );
    let b = crate::Build {
        exe: "/Applications/ccc2.app/Contents/MacOS/ccc2".into(),
        size: 10,
        mtime: 20,
        version: "0.1.0".into(),
    };
    s.gw.set_build(Some(b.clone()));
    assert_eq!(s.gw.status().build, Some(b.clone()));
    assert_eq!(
        crate::read_status(s.dir.parent().unwrap()).unwrap().build,
        Some(b)
    );
}
