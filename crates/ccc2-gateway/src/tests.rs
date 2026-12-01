//! 偽の MCP（127.0.0.1 の http）と偽の OAuth のサーバーで gateway を確かめる。本物の外の MCP にはつながない。

use crate::control;
use crate::gateway::{Config, Gateway, GwBody, route};
use crate::model::{Auth, Conn, ServerDef, ServerKey, fingerprint};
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
                assert_eq!(q["resource"], self.url());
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

// ---------------- claude の代わり ----------------

struct Agent {
    client: Client<HttpConnector, Full<Bytes>>,
    base: String,
    key: String,
    session: Option<String>,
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
        url: url.into(),
        fingerprint: fingerprint("http", url, &["x-acme-key"]),
        headers,
        unusable: None,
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
