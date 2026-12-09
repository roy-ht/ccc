//! gateway の本体: claude からの Streamable HTTP を受け、先の http の MCP へ中継する（設計 7 章）。
//!
//! - パスは `/a/<アカウント ID>/p/<plugin>/s/<サーバー>`。鍵（`Authorization: Bearer`）とアカウント ID が合わなければ 403
//!   （401 にしない。claude が gateway に OAuth を始めないように）。`${` が残った要求は拒む（変数が展開されていない）
//! - セッション: claude のセッション 1 つに先のセッション 1 つ。gateway が自分の ID を出し（`Mcp-Session-Id` を付け替える）、
//!   先のセッションは後から張り直せる（先が落ちた・トークンが切れた・同意が済んだ）
//! - 先につながらない・同意待ち・外したサーバーには gateway が自分で答える（道具の一覧は最後に知ったもの、呼び出しは理由つきのエラー）。
//!   つながるようになったら `notifications/tools/list_changed` を claude の GET の流れに送る
//! - 応答は溜めずに流す（SSE のまま）。上限（`MAX_RESPONSE`）を超えたら切る
//! - 記録（標準エラー）には道具の名前・エージェント・成否だけ。引数・結果・トークンは出さない

use crate::link::{self, Down, Link, LinkError, SseError};
use crate::model::{
    Auth, Conn, ServerDef, ServerKey, ServerStatus, Status, StdioSpec, Transport, now_ms,
};
use crate::oauth::{self, Discovered, OAuthError};
use crate::rpc;
use crate::tokens::{Client, Tokens, token_key};
use crate::upstream::{UpError, Upstream, origin_of};
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use http_body::{Body, Frame};
use http_body_util::{BodyExt, Full, Limited, combinators::BoxBody};
use hyper::body::Incoming;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::mpsc;

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub type GwBody = BoxBody<Bytes, BoxError>;

/// 1 つの応答の上限（バイト）。超えたら切ってエラーにする。
pub const MAX_RESPONSE: usize = 50 * 1024 * 1024;
/// claude から受ける要求の本文の上限。
const MAX_REQUEST: usize = 16 * 1024 * 1024;
/// 期限の何ミリ秒前に取り直すか。
const REFRESH_BEFORE_MS: i64 = 10 * 60 * 1000;
/// 中継する要求の応答の見出しを待つ上限（長い道具の呼び出しのため長め。claude の側の上限が先に効く）。
const CALL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// つながらないときの待ち（回数ごと。最後の値を繰り返す）。
const BACKOFF_SECS: &[i64] = &[5, 15, 30, 60, 120, 300];
/// 使われていないセッションを片付けるまで。
const IDLE_SESSION_MS: i64 = 24 * 3600 * 1000;
/// 試しに使う MCP のバージョン（claude が初期化に使うバージョンが分からないとき）。
const PROBE_PROTOCOL: &str = "2025-06-18";
/// stdio・sse の初期化の答えを待つ上限（npx などの起動に時間のかかるものがあるため長め）。
const INIT_TIMEOUT: Duration = Duration::from_secs(120);

/// gateway の設定。
pub struct Config {
    pub account: String,
    /// claude → gateway の鍵（先のトークンではない）
    pub key: String,
    /// 待ち受けるポート（0 なら空いているもの）
    pub port: u16,
    /// `accounts/<ID>/gw`（status.json・道具の一覧の控え）
    pub dir: PathBuf,
    pub upstream: Upstream,
    pub tokens: Tokens,
    pub servers: Vec<ServerDef>,
}

#[derive(Default)]
struct Runtime {
    conn: Conn,
    auth: Auth,
    tools: Option<usize>,
    /// 最後に知った道具の一覧（同意待ち・つながらないときに出す）
    tools_cache: Option<Value>,
    calls: u64,
    errors: u64,
    fails: usize,
    /// 先の 401 の `WWW-Authenticate`（認可サーバーを探すのに使う）
    www_auth: Option<String>,
    refresh_fails: usize,
}

struct Server {
    def: ServerDef,
    rt: Mutex<Runtime>,
    refresh_lock: tokio::sync::Mutex<()>,
    /// 見回りの試しが動いている
    probing: AtomicBool,
    /// 共有の stdio の線と、その初期化の答え
    shared: tokio::sync::Mutex<Option<(Arc<Link>, Value)>>,
    /// 開いた線（stdio の子のプロセスの数と、止めるときに使う）
    links: Mutex<Vec<std::sync::Weak<Link>>>,
    /// 同意の知らせを出さない（定義の `quiet`。読み直しで、つなぎ直さずに変える）
    quiet: AtomicBool,
}

impl Server {
    fn token_key(&self) -> String {
        token_key(&self.def.key, &self.def.fingerprint)
    }
    fn is_http(&self) -> bool {
        matches!(self.def.transport, Transport::Http)
    }
    fn is_shared(&self) -> bool {
        matches!(&self.def.transport, Transport::Stdio(s) if s.shared)
    }
    fn is_quiet(&self) -> bool {
        self.quiet.load(Ordering::Relaxed)
    }
    fn track(&self, l: &Arc<Link>) {
        let mut v = self.links.lock().unwrap();
        v.retain(|w| w.strong_count() > 0);
        v.push(Arc::downgrade(l));
    }
    fn live_links(&self) -> Vec<Arc<Link>> {
        self.links
            .lock()
            .unwrap()
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .collect()
    }
    /// 動いている子のプロセスの数（stdio だけ）。
    fn processes(&self) -> Option<usize> {
        matches!(self.def.transport, Transport::Stdio(_))
            .then(|| self.live_links().iter().filter(|l| l.running()).count())
    }
    /// 開いた線をすべて閉じる（外した・先が変わった）。
    fn close_links(&self) {
        for l in self.live_links() {
            l.close();
        }
    }
}

#[derive(Clone)]
struct Attached {
    /// 先のセッションの ID（先が使わなければ None）
    sid: Option<String>,
    fingerprint: String,
    /// stdio・sse の線
    link: Option<Arc<Link>>,
    /// 共有の線（セッションが終わっても閉じない）
    shared: bool,
}

struct Session {
    id: String,
    key: ServerKey,
    init_params: Value,
    agent: String,
    /// エージェントの作業ディレクトリ（確かめた後。分からない・範囲の外なら None）。セッションごとの stdio の子をここで起動する
    cwd: Option<PathBuf>,
    attached: tokio::sync::Mutex<Option<Attached>>,
    streams: Mutex<Vec<mpsc::Sender<Bytes>>>,
    /// 先の GET の流れを claude へつなぐ処理（動いていれば Some）
    pump: Mutex<Option<tokio::task::JoinHandle<()>>>,
    last_used: Mutex<i64>,
}

impl Session {
    fn touch(&self) {
        *self.last_used.lock().unwrap() = now_ms();
    }
    fn push(&self, ev: Bytes) {
        self.streams.lock().unwrap().retain(|tx| {
            !matches!(
                tx.try_send(ev.clone()),
                Err(mpsc::error::TrySendError::Closed(_))
            )
        });
    }
    fn has_stream(&self) -> bool {
        let mut s = self.streams.lock().unwrap();
        s.retain(|tx| !tx.is_closed());
        !s.is_empty()
    }
}

struct PendingAuth {
    key: ServerKey,
    fingerprint: String,
    verifier: String,
    client: Client,
    discovered: Discovered,
    created: i64,
}

pub(crate) struct Inner {
    account: String,
    key: String,
    port: u16,
    dir: PathBuf,
    up: Upstream,
    tokens: Tokens,
    servers: RwLock<BTreeMap<ServerKey, Arc<Server>>>,
    removed: Mutex<BTreeMap<ServerKey, ()>>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    pending: Mutex<HashMap<String, PendingAuth>>,
    /// エージェントの作業ディレクトリとして受け付ける範囲（実体のパス。`set_cwd_roots`）
    cwd_roots: RwLock<Vec<PathBuf>>,
    started_at: i64,
    /// 動かしている実行ファイルの印（`set_build`）
    build: RwLock<Option<crate::model::Build>>,
}

/// 動いている gateway。
#[derive(Clone)]
pub struct Gateway {
    inner: Arc<Inner>,
}

/// refresh の結果。
enum Refreshed {
    Done,
    /// 認可サーバーが断った（トークンは捨てた。人間の同意が要る）
    Rejected,
    /// refresh token・client が無い
    NoToken,
    /// つながらない・保管に書けない（トークンは残す。間を空けて試し直す）
    Unavailable(String),
}

/// 期限が近いか（10 分前か、寿命の短いトークンは寿命の半分を過ぎたら）。
fn refresh_due(e: &crate::tokens::Entry, now: i64) -> bool {
    let before = e
        .lifetime_ms
        .map(|l| (l / 2).min(REFRESH_BEFORE_MS))
        .unwrap_or(REFRESH_BEFORE_MS);
    e.refresh_token.is_some() && e.expires_at.is_some_and(|x| x - now < before)
}

/// 先へつなげない理由。
#[derive(Debug, Clone)]
enum Why {
    Consent,
    Unreachable(String),
    Unusable(String),
    Removed,
}

impl Why {
    /// エージェントに返す文。`quiet`（同意の知らせを止めたサーバー）の同意待ちは、
    /// 人間が意図して同意していないので、Main session に知らせに行かないように書く。
    fn text(&self, key: &ServerKey, quiet: bool) -> String {
        match self {
            Why::Consent if quiet => format!(
                "ccc2 gateway: {key} は今は使えません（人間がまだ同意していません。人間の判断で止めているので、Main session に知らせる必要はありません）"
            ),
            Why::Consent => format!(
                "ccc2 gateway: {key} は人間の同意を待っています（ccc2 が頼みました）。同意が済むと使えるようになります。急ぐときは Main session に知らせてください"
            ),
            Why::Unreachable(r) => format!(
                "ccc2 gateway: 先につながりません（{key}: {r}）。ccc2 が間を空けてつなぎ直します"
            ),
            Why::Unusable(r) => format!("ccc2 gateway: {key} は使えません（{r}）"),
            Why::Removed => format!("ccc2 gateway: {key} は外されました"),
        }
    }
}

fn full(b: impl Into<Bytes>) -> GwBody {
    Full::new(b.into()).map_err(|n| match n {}).boxed()
}

fn plain(status: StatusCode, text: &str) -> Response<GwBody> {
    let mut r = Response::new(full(text.to_string()));
    *r.status_mut() = status;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    r
}

fn json_response(v: &Value, session: Option<&str>) -> Response<GwBody> {
    let mut r = Response::new(full(v.to_string()));
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if let Some(s) = session.and_then(|s| HeaderValue::from_str(s).ok()) {
        r.headers_mut().insert("mcp-session-id", s);
    }
    r
}

fn accepted() -> Response<GwBody> {
    let mut r = Response::new(full(Bytes::new()));
    *r.status_mut() = StatusCode::ACCEPTED;
    r
}

/// 比べる時間が中身によらない比較。
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn backoff_ms(fails: usize) -> i64 {
    BACKOFF_SECS[fails.saturating_sub(1).min(BACKOFF_SECS.len() - 1)] * 1000
}

/// パスの 1 つの部分を符号にする（英数字と `-_.~` 以外は `%XX`）。
fn enc_segment(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

fn dec_segment(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `/a/<ID>/p/<plugin>/s/<server>` を読む（各部分は URL の符号を解く）。
fn parse_path(path: &str) -> Option<(String, ServerKey)> {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    if parts.len() != 6 || parts[0] != "a" || parts[2] != "p" || parts[4] != "s" {
        return None;
    }
    Some((
        dec_segment(parts[1])?,
        ServerKey::new(&dec_segment(parts[3])?, &dec_segment(parts[5])?),
    ))
}

/// claude に渡す URL のパス（`.mcp.json` に書く形）。
pub fn route(account: &str, key: &ServerKey) -> String {
    format!(
        "/a/{}/p/{}/s/{}",
        enc_segment(account),
        enc_segment(&key.plugin),
        enc_segment(&key.server)
    )
}

/// claude の GET の流れ（gateway の知らせと先の知らせを流す）。
struct ChannelBody(mpsc::Receiver<Bytes>);

impl Body for ChannelBody {
    type Data = Bytes;
    type Error = BoxError;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        match self.0.poll_recv(cx) {
            Poll::Ready(Some(b)) => Poll::Ready(Some(Ok(Frame::data(b)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Gateway {
    /// 待ち受けを始める。
    pub async fn start(cfg: Config) -> std::io::Result<(Gateway, tokio::task::JoinHandle<()>)> {
        let listener = match tokio::net::TcpListener::bind(("127.0.0.1", cfg.port)).await {
            Ok(l) => l,
            // 前のポートが使えなければ空いているもの（動いているエージェントは起動し直しが要る）
            Err(_) if cfg.port != 0 => tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?,
            Err(e) => return Err(e),
        };
        let port = listener.local_addr()?.port();
        let mut servers = BTreeMap::new();
        for d in cfg.servers {
            servers.insert(d.key.clone(), Arc::new(Server::new(d, &cfg.dir)));
        }
        let inner = Arc::new(Inner {
            account: cfg.account,
            key: cfg.key,
            port,
            dir: cfg.dir,
            up: cfg.upstream,
            tokens: cfg.tokens,
            servers: RwLock::new(servers),
            removed: Mutex::new(BTreeMap::new()),
            sessions: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            cwd_roots: RwLock::new(vec![]),
            started_at: now_ms(),
            build: RwLock::new(None),
        });
        let gw = Gateway { inner };
        gw.save_status();
        let g = gw.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let g = g.clone();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |req| {
                        let g = g.clone();
                        async move { Ok::<_, std::convert::Infallible>(g.handle(req).await) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                        .await;
                });
            }
        });
        // 見回り（期限の近いトークンの取り直し・つながらない先の試し直し・GET の流れの生存確認）
        let g = gw.clone();
        tokio::spawn(async move {
            g.probe_all().await;
            loop {
                tokio::time::sleep(Duration::from_secs(20)).await;
                g.tick().await;
            }
        });
        Ok((gw, task))
    }

    pub fn port(&self) -> u16 {
        self.inner.port
    }

    /// OAuth の戻り先。
    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/oauth/callback", self.inner.port)
    }

    fn server(&self, key: &ServerKey) -> Option<Arc<Server>> {
        self.inner.servers.read().unwrap().get(key).cloned()
    }

    fn servers(&self) -> Vec<Arc<Server>> {
        self.inner
            .servers
            .read()
            .unwrap()
            .values()
            .cloned()
            .collect()
    }

    /// 今の状態（値・鍵は含めない）。
    pub fn status(&self) -> Status {
        let sessions = self.inner.sessions.lock().unwrap();
        let mut servers: Vec<ServerStatus> = self
            .servers()
            .iter()
            .map(|s| {
                let rt = s.rt.lock().unwrap();
                ServerStatus {
                    plugin: s.def.key.plugin.clone(),
                    server: s.def.key.server.clone(),
                    kind: s.def.transport.kind().into(),
                    host: match &s.def.transport {
                        Transport::Stdio(x) => x.program_name(),
                        _ => origin_of(&s.def.url),
                    },
                    processes: s.processes(),
                    shared: s.is_shared(),
                    quiet: s.is_quiet(),
                    conn: rt.conn.clone(),
                    auth: rt.auth.clone(),
                    tools: rt.tools,
                    sessions: sessions.values().filter(|x| x.key == s.def.key).count(),
                    calls: rt.calls,
                    errors: rt.errors,
                }
            })
            .collect();
        for k in self.inner.removed.lock().unwrap().keys() {
            servers.push(ServerStatus {
                plugin: k.plugin.clone(),
                server: k.server.clone(),
                conn: Conn::Removed,
                sessions: sessions.values().filter(|x| x.key == *k).count(),
                ..Default::default()
            });
        }
        Status {
            account: self.inner.account.clone(),
            pid: std::process::id(),
            port: self.inner.port,
            started_at: self.inner.started_at,
            updated_at: now_ms(),
            servers,
            build: self.inner.build.read().unwrap().clone(),
        }
    }

    /// 動かしている実行ファイルの印を覚えて status.json に書く（GUI が古いビルドの gateway を見分けるため）。
    pub fn set_build(&self, b: Option<crate::model::Build>) {
        *self.inner.build.write().unwrap() = b;
        self.save_status();
    }

    /// `gw/status.json` に書く（所有者だけが読める）。
    pub fn save_status(&self) {
        let s = self.status();
        let Ok(text) = serde_json::to_string_pretty(&s) else {
            return;
        };
        let _ = crate::write_private(&self.inner.dir.join("status.json"), &text);
    }

    // ---- 台帳の変化 ----

    /// サーバーの定義を入れ替える（台帳・選びが変わったとき）。外れたもの・先が変わったものには一覧の変化を知らせる。
    /// エージェントの作業ディレクトリとして受け付ける範囲（アカウントの worktree・Main session の作業ディレクトリ・Project のディレクトリ）。
    /// 実体のパスにして持つ（無いもの・`/` は捨てる）。何も無ければ、どの作業ディレクトリも受け付けない
    pub fn set_cwd_roots(&self, roots: Vec<PathBuf>) {
        let mut v: Vec<PathBuf> = roots
            .iter()
            .filter_map(|r| std::fs::canonicalize(r).ok())
            .filter(|r| r.parent().is_some())
            .collect();
        v.sort();
        v.dedup();
        *self.inner.cwd_roots.write().unwrap() = v;
    }

    /// claude → gateway の見出し `X-Ccc2-Cwd` から、エージェントの作業ディレクトリを読む。
    /// Ok(None): 見出しが無い・展開されていない（既定の場所を使う）。Err: 受け付けない理由（既定の場所を使い、記録に残す）
    fn agent_cwd(&self, h: &HeaderMap) -> Result<Option<PathBuf>, &'static str> {
        let Some(raw) = h.get("x-ccc2-cwd") else {
            return Ok(None);
        };
        let raw = raw.to_str().map_err(|_| "見出しを読めません")?;
        if raw.is_empty() || raw.contains("${") {
            return Ok(None);
        }
        check_cwd(raw, &self.inner.cwd_roots.read().unwrap()).map(Some)
    }

    pub async fn set_servers(&self, defs: Vec<ServerDef>) {
        let mut changed = vec![];
        let mut added = vec![];
        let mut old_servers: Vec<Arc<Server>> = vec![];
        {
            let mut map = self.inner.servers.write().unwrap();
            let mut removed = self.inner.removed.lock().unwrap();
            let new_keys: Vec<ServerKey> = defs.iter().map(|d| d.key.clone()).collect();
            let gone: Vec<ServerKey> = map
                .keys()
                .filter(|k| !new_keys.contains(k))
                .cloned()
                .collect();
            for k in gone {
                if let Some(o) = map.remove(&k) {
                    old_servers.push(o);
                }
                removed.insert(k.clone(), ());
                changed.push(k);
            }
            for d in defs {
                removed.remove(&d.key);
                match map.get(&d.key) {
                    Some(old) if old.def.same_upstream(&d) => {
                        // 知らせの入り切りだけなら、つなぎ直さない
                        old.quiet.store(d.quiet, Ordering::Relaxed);
                    }
                    Some(_) => {
                        // 先（URL・見出し・コマンド）が変わった: 新しいサーバーとして扱う（古いトークンを送らない）
                        changed.push(d.key.clone());
                        added.push(d.key.clone());
                        if let Some(o) =
                            map.insert(d.key.clone(), Arc::new(Server::new(d, &self.inner.dir)))
                        {
                            old_servers.push(o);
                        }
                    }
                    None => {
                        added.push(d.key.clone());
                        map.insert(d.key.clone(), Arc::new(Server::new(d, &self.inner.dir)));
                    }
                }
            }
        }
        for k in &changed {
            self.detach_all(k).await;
            self.notify_list_changed(k);
        }
        // 外した・入れ替えたサーバーの子のプロセス・流れを止める
        for o in old_servers {
            o.shared.lock().await.take();
            o.close_links();
        }
        self.save_status();
        for k in added {
            let g = self.clone();
            tokio::spawn(async move { g.probe(&k).await });
        }
    }

    async fn detach_all(&self, key: &ServerKey) {
        let list: Vec<Arc<Session>> = self
            .inner
            .sessions
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.key == *key)
            .cloned()
            .collect();
        for s in list {
            self.detach(&s).await;
        }
    }

    /// 先のセッションを外す: 先からの知らせの流れを止め、先へ DELETE を送る（待たない）。
    async fn detach(&self, s: &Arc<Session>) {
        let old = s.attached.lock().await.take();
        if let Some(h) = s.pump.lock().unwrap().take() {
            h.abort();
        }
        // stdio・sse: セッションの線は閉じる（共有の線は、切れていなければ残す）
        if let Some(l) = old.as_ref().and_then(|a| a.link.clone()) {
            if !old.as_ref().is_some_and(|a| a.shared) || !l.alive() {
                l.close();
            }
            return;
        }
        if let (Some(att), Some(srv)) = (old, self.server(&s.key))
            && att.sid.is_some()
            && att.fingerprint == srv.def.fingerprint
        {
            let g = self.clone();
            tokio::spawn(async move {
                let h = g.up_headers(&srv, None, att.sid.as_deref());
                let _ = g
                    .inner
                    .up
                    .fetch(Method::DELETE, &srv.def.url, h, Bytes::new(), 64 * 1024)
                    .await;
            });
        }
    }

    fn notify_list_changed(&self, key: &ServerKey) {
        let ev = rpc::sse_event(&rpc::list_changed());
        for s in self
            .inner
            .sessions
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.key == *key)
        {
            s.push(ev.clone());
        }
    }

    // ---- 人間の操作（制御の socket から） ----

    /// つなぎ直す（待ちを捨て、先のセッションを張り直す）。
    pub async fn reconnect(&self, key: &ServerKey) -> Result<String, String> {
        let srv = self
            .server(key)
            .ok_or("そのサーバーは gateway にありません")?;
        {
            let mut rt = srv.rt.lock().unwrap();
            rt.fails = 0;
            rt.refresh_fails = 0;
            if matches!(rt.conn, Conn::Unreachable { .. }) {
                rt.conn = Conn::Unknown;
            }
            if matches!(rt.auth, Auth::RefreshFailed { .. }) {
                rt.auth = Auth::Unknown;
            }
        }
        self.detach_all(key).await;
        if let Some((l, _)) = srv.shared.lock().await.take() {
            l.close();
        }
        self.probe(key).await;
        let st = self.status();
        Ok(st.server(key).map(|s| s.summary()).unwrap_or_default())
    }

    /// 同意を始める。人間がブラウザで開く認可の URL を返す（値の秘密は含まない）。
    /// `forget` なら今のトークンを捨ててから（認証のやり直し）。
    pub async fn start_consent(&self, key: &ServerKey, forget: bool) -> Result<String, String> {
        let srv = self
            .server(key)
            .ok_or("そのサーバーは gateway にありません")?;
        if let Some(r) = &srv.def.unusable {
            return Err(format!("このサーバーは使えません（{r}）"));
        }
        if matches!(srv.def.transport, Transport::Stdio(_)) {
            return Err("stdio のサーバーには同意が要りません".into());
        }
        if forget {
            self.inner
                .tokens
                .forget(&srv.token_key())
                .map_err(|e| e.to_string())?;
        }
        let www = srv.rt.lock().unwrap().www_auth.clone();
        let d = oauth::discover(&self.inner.up, &srv.def.url, www.as_deref())
            .await
            .map_err(|e| e.to_string())?;
        let redirect = self.redirect_uri();
        let tk = srv.token_key();
        // 同じ認可サーバー・同じ戻り先で登録した client があれば使う
        let client = match self.inner.tokens.get(&tk) {
            Some(e) if e.issuer == d.issuer => e.client.filter(|c| c.redirect_uri == redirect),
            _ => None,
        };
        let client = match client {
            Some(c) => c,
            None => {
                // 保管には同意が済んだときに書く（今の refresh token は前の client のものなので、途中で書き換えない）
                oauth::register(&self.inner.up, &d, &redirect)
                    .await
                    .map_err(|e| e.to_string())?
            }
        };
        let (verifier, challenge) = oauth::pkce();
        let state = oauth::random_token(24);
        let url = oauth::authorize_url(&d, &client, &challenge, &state, &srv.def.url);
        {
            let mut p = self.inner.pending.lock().unwrap();
            // 古い待ち（30 分）と、同じサーバーの前の待ちは捨てる
            let now = now_ms();
            p.retain(|_, a| now - a.created < 30 * 60 * 1000 && a.key != *key);
            p.insert(
                state,
                PendingAuth {
                    key: key.clone(),
                    fingerprint: srv.def.fingerprint.clone(),
                    verifier,
                    client,
                    discovered: d,
                    created: now,
                },
            );
        }
        srv.rt.lock().unwrap().auth = Auth::Pending { since: now_ms() };
        self.save_status();
        eprintln!("ccc2 gateway: {key} の同意を始めました");
        Ok(url)
    }

    /// 認可の戻り（ブラウザから `/oauth/callback?code=…&state=…`）。貼り戻しの URL もここで受ける。
    pub async fn finish_consent(&self, query: &str) -> Result<ServerKey, String> {
        let q: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let state = q.get("state").ok_or("state がありません")?;
        let pending = self
            .inner
            .pending
            .lock()
            .unwrap()
            .remove(state)
            .ok_or("この同意は見つかりません（古いか、既に済んでいます）")?;
        let key = pending.key.clone();
        let srv = self
            .server(&key)
            .ok_or("そのサーバーは gateway から外れました")?;
        if srv.def.fingerprint != pending.fingerprint {
            return Err("同意の間にサーバーの先が変わりました。もう一度同意してください".into());
        }
        if let Some(err) = q.get("error") {
            let e: String = err.chars().take(40).collect();
            srv.rt.lock().unwrap().auth = Auth::NeedsConsent {
                reason: format!("同意が断られました（{e}）"),
            };
            self.save_status();
            return Err(format!("同意が断られました（{e}）"));
        }
        let code = q.get("code").ok_or("code がありません")?;
        let t = oauth::exchange(
            &self.inner.up,
            &pending.discovered.token_endpoint,
            &pending.client,
            code,
            &pending.verifier,
            &srv.def.url,
        )
        .await;
        let t = match t {
            Ok(t) => t,
            Err(e) => {
                srv.rt.lock().unwrap().auth = Auth::NeedsConsent {
                    reason: e.to_string(),
                };
                self.save_status();
                return Err(e.to_string());
            }
        };
        self.store_tokens(&srv, &t, Some(&pending))?;
        eprintln!("ccc2 gateway: {key} の同意が済みました");
        {
            let mut rt = srv.rt.lock().unwrap();
            rt.fails = 0;
            rt.refresh_fails = 0;
            if matches!(rt.conn, Conn::Unreachable { .. }) {
                rt.conn = Conn::Unknown;
            }
        }
        self.detach_all(&key).await;
        self.probe(&key).await;
        Ok(key)
    }

    fn store_tokens(
        &self,
        srv: &Server,
        t: &oauth::TokenSet,
        pending: Option<&PendingAuth>,
    ) -> Result<(), String> {
        let expires_at = t.expires_in.map(|s| now_ms() + s * 1000);
        let lifetime = t.expires_in.map(|s| s * 1000);
        let t = t.clone();
        let p = pending.map(|p| {
            (
                p.client.clone(),
                p.discovered.issuer.clone(),
                p.discovered.token_endpoint.clone(),
            )
        });
        self.inner
            .tokens
            .update(&srv.token_key(), move |e| {
                e.access_token = Some(t.access_token);
                if t.refresh_token.is_some() {
                    e.refresh_token = t.refresh_token;
                }
                e.expires_at = expires_at;
                e.lifetime_ms = lifetime;
                if t.scope.is_some() {
                    e.scope = t.scope;
                }
                if let Some((c, iss, tep)) = p {
                    e.client = Some(c);
                    e.issuer = iss;
                    e.token_endpoint = tep;
                }
            })
            .map_err(|e| e.to_string())?;
        srv.rt.lock().unwrap().auth = Auth::Ok { expires_at };
        self.save_status();
        Ok(())
    }

    // ---- トークン ----

    fn access_token(&self, srv: &Server) -> Option<String> {
        self.inner.tokens.get(&srv.token_key())?.access_token
    }

    /// refresh token で取り直す。
    async fn refresh(&self, srv: &Arc<Server>) -> Refreshed {
        let _g = srv.refresh_lock.lock().await;
        let Some(e) = self.inner.tokens.get(&srv.token_key()) else {
            return Refreshed::NoToken;
        };
        let (Some(rt), Some(client)) = (e.refresh_token.clone(), e.client.clone()) else {
            return Refreshed::NoToken;
        };
        if e.token_endpoint.is_empty() {
            return Refreshed::NoToken;
        }
        match oauth::refresh(
            &self.inner.up,
            &e.token_endpoint,
            &client,
            &rt,
            &srv.def.url,
        )
        .await
        {
            Ok(t) => {
                srv.rt.lock().unwrap().refresh_fails = 0;
                match self.store_tokens(srv, &t, None) {
                    Ok(()) => {
                        eprintln!("ccc2 gateway: {} のトークンを取り直しました", srv.def.key);
                        Refreshed::Done
                    }
                    Err(e) => Refreshed::Unavailable(e),
                }
            }
            Err(OAuthError::Rejected(r)) => {
                let _ = self.inner.tokens.forget(&srv.token_key());
                srv.rt.lock().unwrap().auth = Auth::NeedsConsent { reason: r };
                self.save_status();
                Refreshed::Rejected
            }
            Err(OAuthError::Unavailable(r)) => {
                let mut rt = srv.rt.lock().unwrap();
                rt.refresh_fails += 1;
                rt.auth = Auth::RefreshFailed {
                    reason: r.clone(),
                    retry_at: now_ms() + backoff_ms(rt.refresh_fails),
                };
                drop(rt);
                self.save_status();
                Refreshed::Unavailable(r)
            }
        }
    }

    // ---- 先とのやり取り ----

    fn up_headers(&self, srv: &Server, from: Option<&HeaderMap>, sid: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        h.insert(
            header::ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        if let Some(f) = from {
            for n in ["accept", "mcp-protocol-version", "last-event-id"] {
                if let Some(v) = f.get(n) {
                    h.insert(n, v.clone());
                }
            }
        }
        for (k, v) in &srv.def.headers {
            if let (Ok(k), Ok(v)) = (
                http::HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                h.insert(k, v);
            }
        }
        if let Some(t) = self.access_token(srv)
            && let Ok(v) = HeaderValue::from_str(&format!("Bearer {t}"))
        {
            h.insert(header::AUTHORIZATION, v);
        }
        if let Some(s) = sid.and_then(|s| HeaderValue::from_str(s).ok()) {
            h.insert("mcp-session-id", s);
        }
        h
    }

    fn mark_unreachable(&self, srv: &Server, reason: String) -> Why {
        let mut rt = srv.rt.lock().unwrap();
        rt.fails += 1;
        rt.conn = Conn::Unreachable {
            reason: reason.clone(),
            retry_at: now_ms() + backoff_ms(rt.fails),
        };
        drop(rt);
        self.save_status();
        Why::Unreachable(reason)
    }

    fn mark_consent(&self, srv: &Server, www: Option<String>) -> Why {
        let mut rt = srv.rt.lock().unwrap();
        if www.is_some() {
            rt.www_auth = www;
        }
        if !matches!(rt.auth, Auth::Pending { .. }) {
            rt.auth = Auth::NeedsConsent {
                reason: "先が認証を求めています".into(),
            };
        }
        drop(rt);
        self.save_status();
        Why::Consent
    }

    fn mark_connected(&self, srv: &Server) -> bool {
        let mut rt = srv.rt.lock().unwrap();
        let was = matches!(rt.conn, Conn::Connected { .. });
        rt.conn = Conn::Connected { at: now_ms() };
        rt.fails = 0;
        if matches!(rt.auth, Auth::Unknown | Auth::RefreshFailed { .. })
            || (!was && matches!(rt.auth, Auth::NeedsConsent { .. } | Auth::Pending { .. }))
        {
            rt.auth = match self
                .inner
                .tokens
                .get(&srv.token_key())
                .and_then(|e| e.access_token.map(|_| e.expires_at))
            {
                Some(exp) => Auth::Ok { expires_at: exp },
                None => Auth::NotRequired,
            };
        }
        drop(rt);
        if !was {
            self.save_status();
        }
        !was
    }

    /// 先へつなげるか（待ちの間・同意待ちは試さない）。
    fn blocked(&self, srv: &Server) -> Option<Why> {
        if let Some(r) = &srv.def.unusable {
            return Some(Why::Unusable(r.clone()));
        }
        let rt = srv.rt.lock().unwrap();
        if rt.auth.needs_human() && self.access_token(srv).is_none() {
            return Some(Why::Consent);
        }
        if let Conn::Unreachable { reason, retry_at } = &rt.conn
            && now_ms() < *retry_at
        {
            return Some(Why::Unreachable(reason.clone()));
        }
        None
    }

    /// 先のセッションを張る（initialize と initialized）。`s` は stdio・sse の線から先の知らせを受けるセッション。
    async fn attach(
        &self,
        srv: &Arc<Server>,
        init_params: &Value,
        s: Option<&Arc<Session>>,
    ) -> Result<(Attached, Value), Why> {
        if let Some(w) = self.blocked(srv) {
            return Err(w);
        }
        // 期限が近ければ先に取り直す
        if let Some(e) = self.inner.tokens.get(&srv.token_key())
            && refresh_due(&e, now_ms())
        {
            self.refresh(srv).await;
        }
        let was = matches!(srv.rt.lock().unwrap().conn, Conn::Connected { .. });
        let r = if srv.is_http() {
            self.attach_http(srv, init_params).await
        } else {
            self.attach_link(srv, init_params, s).await
        };
        // エージェントの呼び出しで張り直して、つながらない状態からつながった（落ちた子の起動し直しなど）: 一覧の変化を知らせる。
        // 張る中で「つながった」にするので、この後の呼び出しの成功では知らせが出ない。試し（probe・s が無い）は一覧を控えてから自分で知らせる
        if r.is_ok() && !was && s.is_some() {
            self.notify_list_changed(&srv.def.key);
        }
        r
    }

    /// http の先のセッションを張る。
    async fn attach_http(
        &self,
        srv: &Arc<Server>,
        init_params: &Value,
    ) -> Result<(Attached, Value), Why> {
        let id = json!("ccc2-gw-init");
        let body =
            json!({"jsonrpc": "2.0", "id": id, "method": "initialize", "params": init_params});
        for attempt in 0..2 {
            let h = self.up_headers(srv, None, None);
            let r = self
                .inner
                .up
                .fetch(
                    Method::POST,
                    &srv.def.url,
                    h,
                    Bytes::from(body.to_string()),
                    MAX_RESPONSE,
                )
                .await;
            let r = match r {
                Ok(r) => r,
                Err(e) => return Err(self.mark_unreachable(srv, e.to_string())),
            };
            if r.status == StatusCode::UNAUTHORIZED {
                let www = r
                    .headers
                    .get(header::WWW_AUTHENTICATE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                if attempt == 0 {
                    match self.refresh(srv).await {
                        Refreshed::Done => continue,
                        // つながらないだけならトークンは残し、同意は頼まない
                        Refreshed::Unavailable(r) => {
                            return Err(Why::Unreachable(format!(
                                "トークンを取り直せません（{r}）"
                            )));
                        }
                        Refreshed::Rejected | Refreshed::NoToken => {}
                    }
                }
                return Err(self.mark_consent(srv, www));
            }
            if !r.status.is_success() {
                return Err(
                    self.mark_unreachable(srv, format!("先が {} を返しました", r.status.as_u16()))
                );
            }
            let ct = r
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let Some(v) = rpc::response_from_body(ct, &r.body, &id) else {
                return Err(self.mark_unreachable(srv, "初期化の応答を読めません".into()));
            };
            if v.get("error").is_some() {
                return Err(self.mark_unreachable(srv, "先が初期化を断りました".into()));
            }
            let sid = r
                .headers
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let result = v["result"].clone();
            // initialized を送る（応答は待たない形でよいが、順を保つため送り終えるまで待つ）
            let mut h = self.up_headers(srv, None, sid.as_deref());
            if let Some(p) = result["protocolVersion"]
                .as_str()
                .and_then(|p| HeaderValue::from_str(p).ok())
            {
                h.insert("mcp-protocol-version", p);
            }
            let _ = self
                .inner
                .up
                .fetch(
                    Method::POST,
                    &srv.def.url,
                    h,
                    Bytes::from(
                        json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
                            .to_string(),
                    ),
                    64 * 1024,
                )
                .await;
            self.mark_connected(srv);
            return Ok((
                Attached {
                    sid,
                    fingerprint: srv.def.fingerprint.clone(),
                    link: None,
                    shared: false,
                },
                result,
            ));
        }
        Err(self.mark_consent(srv, None))
    }

    /// stdio・sse の線を張る（共有の stdio は、動いている線があれば使い回す）。
    async fn attach_link(
        &self,
        srv: &Arc<Server>,
        init_params: &Value,
        s: Option<&Arc<Session>>,
    ) -> Result<(Attached, Value), Why> {
        let attached = |l: Arc<Link>, shared: bool| Attached {
            sid: None,
            fingerprint: srv.def.fingerprint.clone(),
            link: Some(l),
            shared,
        };
        if srv.is_shared() {
            let mut slot = srv.shared.lock().await;
            if let Some((l, init)) = slot.as_ref()
                && l.alive()
            {
                return Ok((attached(l.clone(), true), init.clone()));
            }
            let sink = self.shared_sink(&srv.def.key);
            let (l, init) = self.open_link(srv, init_params, Some(sink)).await?;
            *slot = Some((l.clone(), init.clone()));
            return Ok((attached(l, true), init));
        }
        let sink = s.map(|s| {
            let w = Arc::downgrade(s);
            let f: link::Sink = Arc::new(move |v: Value| match w.upgrade() {
                Some(s) if s.has_stream() => {
                    s.push(rpc::sse_event(&v));
                    true
                }
                _ => false,
            });
            f
        });
        // セッションごとの子はエージェントの作業ディレクトリで起動する（定義に cwd があればそちら）
        let cwd = s.and_then(|s| s.cwd.as_deref());
        let (l, init) = self.open_link_in(srv, init_params, sink, cwd).await?;
        Ok((attached(l, false), init))
    }

    /// 共有の線の知らせの渡し先: 知らせはそのサーバーのセッションすべてへ、問い合わせは最後に使ったセッションへ。
    fn shared_sink(&self, key: &ServerKey) -> link::Sink {
        let w = Arc::downgrade(&self.inner);
        let key = key.clone();
        Arc::new(move |v: Value| {
            let Some(inner) = w.upgrade() else {
                return false;
            };
            let list: Vec<Arc<Session>> = inner
                .sessions
                .lock()
                .unwrap()
                .values()
                .filter(|s| s.key == key && s.has_stream())
                .cloned()
                .collect();
            let ev = rpc::sse_event(&v);
            if v.get("id").is_some_and(|i| !i.is_null()) {
                match list.iter().max_by_key(|s| *s.last_used.lock().unwrap()) {
                    Some(s) => {
                        s.push(ev);
                        true
                    }
                    None => false,
                }
            } else {
                for s in &list {
                    s.push(ev.clone());
                }
                true
            }
        })
    }

    /// 線を開き、初期化する（sse の 401 は 1 回だけ取り直してやり直す）。
    async fn open_link(
        &self,
        srv: &Arc<Server>,
        init_params: &Value,
        sink: Option<link::Sink>,
    ) -> Result<(Arc<Link>, Value), Why> {
        self.open_link_in(srv, init_params, sink, None).await
    }

    /// `open_link` の本体。`cwd` はエージェントの作業ディレクトリ（stdio で、定義に cwd が無いときだけ使う）。
    async fn open_link_in(
        &self,
        srv: &Arc<Server>,
        init_params: &Value,
        sink: Option<link::Sink>,
        cwd: Option<&Path>,
    ) -> Result<(Arc<Link>, Value), Why> {
        let label = srv.def.key.label();
        for attempt in 0..2 {
            let l = match &srv.def.transport {
                Transport::Stdio(spec) => {
                    let here;
                    let spec = match cwd {
                        Some(c) if !spec.cwd_fixed => {
                            here = StdioSpec {
                                cwd: c.to_path_buf(),
                                ..spec.clone()
                            };
                            &here
                        }
                        _ => spec,
                    };
                    link::spawn_stdio(&label, spec).map_err(|e| self.mark_unreachable(srv, e))?
                }
                Transport::Sse => {
                    let w = Arc::downgrade(&self.inner);
                    let srv2 = srv.clone();
                    let headers: link::HeadersFn = Arc::new(move || match w.upgrade() {
                        Some(inner) => Gateway { inner }.up_headers(&srv2, None, None),
                        None => HeaderMap::new(),
                    });
                    match link::connect_sse(&self.inner.up, &label, &srv.def.url, headers).await {
                        Ok(l) => l,
                        Err(SseError::Unauthorized(www)) => {
                            if attempt == 0 {
                                match self.refresh(srv).await {
                                    Refreshed::Done => continue,
                                    Refreshed::Unavailable(r) => {
                                        return Err(Why::Unreachable(format!(
                                            "トークンを取り直せません（{r}）"
                                        )));
                                    }
                                    Refreshed::Rejected | Refreshed::NoToken => {}
                                }
                            }
                            return Err(self.mark_consent(srv, www));
                        }
                        Err(e) => return Err(self.mark_unreachable(srv, e.to_string())),
                    }
                }
                Transport::Http => return Err(Why::Unusable("http の先は線にしません".into())),
            };
            srv.track(&l);
            l.set_sink(sink.clone());
            {
                // 子のプロセスが思いがけず終わった: 状態に出す（次の呼び出し・見回りで起動し直す。待ちは置かない）
                let w = Arc::downgrade(&self.inner);
                let (key, fp) = (srv.def.key.clone(), srv.def.fingerprint.clone());
                l.set_on_lost(Arc::new(move |reason: String| {
                    let Some(inner) = w.upgrade() else { return };
                    let g = Gateway { inner };
                    if let Some(srv) = g.server(&key).filter(|s| s.def.fingerprint == fp) {
                        srv.rt.lock().unwrap().conn = Conn::Unreachable {
                            reason,
                            retry_at: now_ms(),
                        };
                        g.save_status();
                    }
                }));
            }
            let init = json!({"jsonrpc": "2.0", "id": "init", "method": "initialize", "params": init_params});
            let r = l.request("gw", init, INIT_TIMEOUT).await;
            let v = match r {
                Ok(v) => v,
                Err(e) => {
                    l.close();
                    match e {
                        LinkError::Timeout => {
                            return Err(
                                self.mark_unreachable(srv, "初期化の答えがありません".into())
                            );
                        }
                        LinkError::Down(Down::Unauthorized(www)) => {
                            if attempt == 0 {
                                match self.refresh(srv).await {
                                    Refreshed::Done => continue,
                                    Refreshed::Unavailable(r) => {
                                        return Err(Why::Unreachable(format!(
                                            "トークンを取り直せません（{r}）"
                                        )));
                                    }
                                    Refreshed::Rejected | Refreshed::NoToken => {}
                                }
                            }
                            return Err(self.mark_consent(srv, www));
                        }
                        LinkError::Down(d) => return Err(self.mark_unreachable(srv, d.reason())),
                    }
                }
            };
            if v.get("result").is_none() {
                l.close();
                return Err(self.mark_unreachable(srv, "先が初期化を断りました".into()));
            }
            let _ = l.send(
                "gw",
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            );
            self.mark_connected(srv);
            self.save_status();
            return Ok((l, v["result"].clone()));
        }
        Err(self.mark_consent(srv, None))
    }

    /// 試しにつなぎ、道具の一覧を控える（起動のとき・つなぎ直し・同意の後）。つながったら知らせる。
    async fn probe(&self, key: &ServerKey) {
        let Some(srv) = self.server(key) else { return };
        let params = json!({
            "protocolVersion": PROBE_PROTOCOL,
            "capabilities": {},
            "clientInfo": {"name": "ccc2-gateway", "version": env!("CARGO_PKG_VERSION")},
        });
        let Ok((att, init)) = self.attach(&srv, &params, None).await else {
            self.notify_list_changed(key);
            return;
        };
        if let Some(l) = att.link.clone() {
            let msg = json!({"jsonrpc": "2.0", "id": "tools", "method": "tools/list"});
            if let Ok(v) = l.request("gw", msg, INIT_TIMEOUT).await {
                self.remember_tools(&srv, &v["result"]);
            }
            // 試しのために起動した子のプロセスは止める（共有の線は残す）
            if !att.shared {
                l.close();
            }
            self.save_status();
            self.notify_list_changed(key);
            return;
        }
        let mut h = self.up_headers(&srv, None, att.sid.as_deref());
        if let Some(p) = init["protocolVersion"]
            .as_str()
            .and_then(|p| HeaderValue::from_str(p).ok())
        {
            h.insert("mcp-protocol-version", p);
        }
        let id = json!("ccc2-gw-tools");
        if let Ok(r) = self
            .inner
            .up
            .fetch(
                Method::POST,
                &srv.def.url,
                h.clone(),
                Bytes::from(
                    json!({"jsonrpc": "2.0", "id": id, "method": "tools/list"}).to_string(),
                ),
                MAX_RESPONSE,
            )
            .await
            && r.status.is_success()
        {
            let ct = r
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if let Some(v) = rpc::response_from_body(ct, &r.body, &id) {
                self.remember_tools(&srv, &v["result"]);
            }
        }
        if att.sid.is_some() {
            let _ = self
                .inner
                .up
                .fetch(Method::DELETE, &srv.def.url, h, Bytes::new(), 64 * 1024)
                .await;
        }
        self.save_status();
        self.notify_list_changed(key);
    }

    fn remember_tools(&self, srv: &Server, result: &Value) {
        let Some(tools) = result["tools"].as_array() else {
            return;
        };
        {
            let mut rt = srv.rt.lock().unwrap();
            rt.tools = Some(tools.len());
            rt.tools_cache = Some(result.clone());
        }
        let _ = crate::write_private(&srv.cache_path(&self.inner.dir), &result.to_string());
    }

    async fn probe_all(&self) {
        let keys: Vec<ServerKey> = self.servers().iter().map(|s| s.def.key.clone()).collect();
        for k in keys {
            let g = self.clone();
            tokio::spawn(async move { g.probe(&k).await });
        }
    }

    /// 見回り。
    pub(crate) async fn tick(&self) {
        let now = now_ms();
        for srv in self.servers() {
            // 期限の近いトークンを取り直す
            if let Some(e) = self.inner.tokens.get(&srv.token_key())
                && refresh_due(&e, now)
            {
                let wait = matches!(&srv.rt.lock().unwrap().auth, Auth::RefreshFailed { retry_at, .. } if now < *retry_at);
                if !wait {
                    self.refresh(&srv).await;
                }
            }
            // つながらない先を試し直す（待ちが過ぎたら）
            let retry = {
                // 1 つの文で 2 回 lock すると、前の一時の guard が残ったまま待ち続ける（同じ Mutex）。1 回だけ取る
                let rt = srv.rt.lock().unwrap();
                matches!(&rt.conn, Conn::Unreachable { retry_at, .. } if now >= *retry_at)
                    || matches!(&rt.auth, Auth::RefreshFailed { retry_at, .. } if now >= *retry_at)
            };
            // 試しは別に走らせる（応答の無い先が他のサーバーの取り直しを止めないように。同じサーバーは二重に試さない）
            if retry && !srv.probing.swap(true, Ordering::SeqCst) {
                let (g, srv) = (self.clone(), srv.clone());
                tokio::spawn(async move {
                    g.probe(&srv.def.key).await;
                    srv.probing.store(false, Ordering::SeqCst);
                });
            }
        }
        // GET の流れの生存確認と、使われていないセッションの片付け
        let ping = Bytes::from_static(b": ping\n\n");
        let mut idle = vec![];
        {
            let mut sessions = self.inner.sessions.lock().unwrap();
            for s in sessions.values() {
                s.push(ping.clone());
            }
            sessions.retain(|_, s| {
                let keep = s.has_stream() || now - *s.last_used.lock().unwrap() < IDLE_SESSION_MS;
                if !keep {
                    idle.push(s.clone());
                }
                keep
            });
        }
        // 片付けたセッションの子のプロセス・流れを止める
        for s in idle {
            self.detach(&s).await;
        }
        self.save_status();
    }

    // ---- claude からの要求 ----

    pub(crate) async fn handle(&self, req: Request<Incoming>) -> Response<GwBody> {
        let path = req.uri().path().to_string();
        if path == "/oauth/callback" && req.method() == Method::GET {
            let q = req.uri().query().unwrap_or("").to_string();
            return match self.finish_consent(&q).await {
                Ok(k) => html(&format!(
                    "ccc2: {k} の同意が済みました。この窓を閉じてかまいません。"
                )),
                Err(e) => html(&format!(
                    "ccc2: 同意を終えられませんでした（{e}）。ccc2 の画面からやり直してください。"
                )),
            };
        }
        if path.contains("${") || req.uri().query().is_some_and(|q| q.contains("${")) {
            return plain(
                StatusCode::BAD_REQUEST,
                "ccc2 gateway: 環境変数が展開されていません（ccc2 から起動し直してください）",
            );
        }
        let Some((account, key)) = parse_path(&path) else {
            return plain(StatusCode::NOT_FOUND, "ccc2 gateway: not found");
        };
        let given = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("");
        if given.contains("${") {
            return plain(
                StatusCode::BAD_REQUEST,
                "ccc2 gateway: 環境変数が展開されていません（ccc2 から起動し直してください）",
            );
        }
        // 鍵とアカウントが合わなければ断る（401 にすると claude が gateway に OAuth を始めるので 403）
        if !same(given, &self.inner.key) || account != self.inner.account {
            return plain(StatusCode::FORBIDDEN, "ccc2 gateway: forbidden");
        }
        let agent = req
            .headers()
            .get("x-ccc2-agent")
            .and_then(|v| v.to_str().ok())
            .filter(|a| !a.contains("${"))
            .unwrap_or("?")
            .chars()
            .take(40)
            .collect::<String>();
        match *req.method() {
            Method::POST => self.post(key, agent, req).await,
            Method::GET => self.get(key, req).await,
            Method::DELETE => self.delete(req).await,
            _ => plain(
                StatusCode::METHOD_NOT_ALLOWED,
                "ccc2 gateway: method not allowed",
            ),
        }
    }

    fn session_of(&self, h: &HeaderMap, key: &ServerKey) -> Option<Arc<Session>> {
        let id = h.get("mcp-session-id")?.to_str().ok()?;
        let s = self.inner.sessions.lock().unwrap().get(id).cloned()?;
        (s.key == *key).then_some(s)
    }

    async fn get(&self, key: ServerKey, req: Request<Incoming>) -> Response<GwBody> {
        let Some(s) = self.session_of(req.headers(), &key) else {
            return plain(StatusCode::NOT_FOUND, "ccc2 gateway: session not found");
        };
        s.touch();
        let (tx, rx) = mpsc::channel(64);
        s.streams.lock().unwrap().push(tx);
        // http は先の GET の流れをつなぐ（stdio・sse は線が知らせを直接流す）
        if self.server(&key).is_some_and(|x| x.is_http()) {
            self.start_pump(&s, req.headers().clone());
        }
        let mut r = Response::new(ChannelBody(rx).boxed());
        r.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        );
        r.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        if let Ok(v) = HeaderValue::from_str(&s.id) {
            r.headers_mut().insert("mcp-session-id", v);
        }
        r
    }

    /// 先の GET の流れ（先からの知らせ）を claude の流れへつなぐ。
    fn start_pump(&self, s: &Arc<Session>, from: HeaderMap) {
        let mut slot = s.pump.lock().unwrap();
        if slot.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let g = self.clone();
        let s2 = s.clone();
        *slot = Some(tokio::spawn(async move {
            let s = s2;
            let att = s.attached.lock().await.clone();
            let srv = g.server(&s.key);
            if let (Some(att), Some(srv)) = (att, srv)
                && att.fingerprint == srv.def.fingerprint
            {
                let mut h = g.up_headers(&srv, Some(&from), att.sid.as_deref());
                h.insert(
                    header::ACCEPT,
                    HeaderValue::from_static("text/event-stream"),
                );
                h.remove(header::CONTENT_TYPE);
                if let Ok(r) = g
                    .inner
                    .up
                    .send(Method::GET, &srv.def.url, h, Bytes::new())
                    .await
                    && r.status().is_success()
                {
                    let mut body = r.into_body();
                    let mut split = rpc::SseSplitter::default();
                    while let Some(Ok(f)) = body.frame().await {
                        if !s.has_stream() {
                            break;
                        }
                        if let Ok(d) = f.into_data() {
                            for ev in split.push(&d) {
                                s.push(ev);
                            }
                        }
                    }
                }
            }
        }));
    }

    async fn delete(&self, req: Request<Incoming>) -> Response<GwBody> {
        let id = req
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let s = self.inner.sessions.lock().unwrap().remove(&id);
        if let Some(s) = s {
            let att = s.attached.lock().await.take();
            if let Some(l) = att.as_ref().and_then(|a| a.link.clone()) {
                // セッションの子のプロセス・流れを止める（共有の線は残す）
                if !att.as_ref().is_some_and(|a| a.shared) {
                    l.close();
                }
            } else if let (Some(att), Some(srv)) = (att, self.server(&s.key))
                && att.sid.is_some()
            {
                let h = self.up_headers(&srv, Some(req.headers()), att.sid.as_deref());
                let _ = self
                    .inner
                    .up
                    .fetch(Method::DELETE, &srv.def.url, h, Bytes::new(), 64 * 1024)
                    .await;
            }
        }
        self.save_status();
        plain(StatusCode::OK, "")
    }

    async fn post(
        &self,
        key: ServerKey,
        agent: String,
        req: Request<Incoming>,
    ) -> Response<GwBody> {
        let (parts, body) = req.into_parts();
        let Ok(body) = Limited::new(body, MAX_REQUEST)
            .collect()
            .await
            .map(|b| b.to_bytes())
        else {
            return plain(
                StatusCode::PAYLOAD_TOO_LARGE,
                "ccc2 gateway: request too large",
            );
        };
        let msg: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let method = msg["method"].as_str().unwrap_or("").to_string();
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        if method == "initialize" {
            return self.initialize(key, agent, &parts.headers, &msg, &id).await;
        }
        let Some(s) = self.session_of(&parts.headers, &key) else {
            if method == "server/discover" {
                return json_response(&rpc::error(&id, -32601, "Method not found"), None);
            }
            // 知らないセッション: claude は初期化からやり直す
            return plain(StatusCode::NOT_FOUND, "ccc2 gateway: session not found");
        };
        s.touch();
        let Some(srv) = self.server(&key) else {
            return self.local(&s, None, &method, &id, &Why::Removed);
        };
        let is_call = method == "tools/call";
        let tool = msg["params"]["name"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(80)
            .collect::<String>();
        let r = if srv.is_http() {
            self.forward(&srv, &s, &parts.headers, body, &method, &id)
                .await
        } else {
            self.forward_link(&srv, &s, &msg, &method, &id).await
        };
        if is_call {
            let ok = r.status().is_success() && r.headers().get("x-ccc2-local").is_none();
            {
                let mut rt = srv.rt.lock().unwrap();
                rt.calls += 1;
                if !ok {
                    rt.errors += 1;
                }
            }
            eprintln!(
                "ccc2 gateway: call {key} {tool} agent={agent} ok={ok} at={}",
                now_ms()
            );
        }
        r
    }

    async fn initialize(
        &self,
        key: ServerKey,
        agent: String,
        from: &HeaderMap,
        msg: &Value,
        id: &Value,
    ) -> Response<GwBody> {
        let cwd = match self.agent_cwd(from) {
            Ok(c) => c,
            Err(why) => {
                // パスは出さない（理由だけ）
                eprintln!(
                    "ccc2 gateway: session {key} agent={agent}: エージェントの作業ディレクトリを使いません（{why}）。既定の場所で起動します"
                );
                None
            }
        };
        let s = Arc::new(Session {
            id: oauth::random_token(18),
            key: key.clone(),
            init_params: msg["params"].clone(),
            agent,
            cwd,
            attached: tokio::sync::Mutex::new(None),
            streams: Mutex::new(vec![]),
            pump: Mutex::new(None),
            last_used: Mutex::new(now_ms()),
        });
        let Some(srv) = self.server(&key) else {
            // 知らないサーバー（外した・まだ台帳に無い）
            if !self.inner.removed.lock().unwrap().contains_key(&key) {
                return plain(StatusCode::NOT_FOUND, "ccc2 gateway: no such server");
            }
            self.inner
                .sessions
                .lock()
                .unwrap()
                .insert(s.id.clone(), s.clone());
            return json_response(
                &rpc::result(id, self.local_init(&s, &Why::Removed)),
                Some(&s.id),
            );
        };
        self.inner
            .sessions
            .lock()
            .unwrap()
            .insert(s.id.clone(), s.clone());
        eprintln!(
            "ccc2 gateway: session {key} agent={} cwd={}",
            s.agent,
            if s.cwd.is_some() { "agent" } else { "default" }
        );
        let mut att = s.attached.lock().await;
        let r = match self.attach(&srv, &s.init_params, Some(&s)).await {
            Ok((a, mut result)) => {
                *att = Some(a);
                rpc::force_list_changed(&mut result);
                result
            }
            Err(w) => self.local_init(&s, &w),
        };
        drop(att);
        self.save_status();
        json_response(&rpc::result(id, r), Some(&s.id))
    }

    /// 知らせを止めたサーバーか（知らないサーバーは止めていない）。
    fn quiet_of(&self, key: &ServerKey) -> bool {
        self.server(key).is_some_and(|x| x.is_quiet())
    }

    fn local_init(&self, s: &Session, why: &Why) -> Value {
        let quiet = self.quiet_of(&s.key);
        let mut v = json!({
            "protocolVersion": s.init_params["protocolVersion"].as_str().unwrap_or(PROBE_PROTOCOL),
            "capabilities": {"tools": {"listChanged": true}},
            "serverInfo": {"name": s.key.server, "version": "ccc2-gateway"},
        });
        // 知らせを止めたサーバーの同意待ちは instructions を出さない（エージェントが Main session に知らせに来ないように。
        // 道具を呼べば、知らせなくてよいと書いたエラーが返る）
        if !(quiet && matches!(why, Why::Consent)) {
            v["instructions"] = json!(why.text(&s.key, quiet));
        }
        v
    }

    /// gateway が自分で答える（先につなげないとき）。
    fn local(
        &self,
        s: &Session,
        srv: Option<&Server>,
        method: &str,
        id: &Value,
        why: &Why,
    ) -> Response<GwBody> {
        if id.is_null() {
            return accepted();
        }
        let v = match method {
            "tools/list" => {
                let cached = srv.and_then(|x| x.rt.lock().unwrap().tools_cache.clone());
                match (why, cached) {
                    (Why::Removed | Why::Unusable(_), _) | (_, None) => {
                        rpc::result(id, json!({"tools": []}))
                    }
                    (_, Some(c)) => rpc::result(id, json!({"tools": c["tools"].clone()})),
                }
            }
            "tools/call" => rpc::tool_error(id, &why.text(&s.key, self.quiet_of(&s.key))),
            "ping" => rpc::result(id, json!({})),
            "resources/list" => rpc::result(id, json!({"resources": []})),
            "resources/templates/list" => rpc::result(id, json!({"resourceTemplates": []})),
            "prompts/list" => rpc::result(id, json!({"prompts": []})),
            _ => rpc::error(id, -32603, &why.text(&s.key, self.quiet_of(&s.key))),
        };
        let mut r = json_response(&v, Some(&s.id));
        r.headers_mut()
            .insert("x-ccc2-local", HeaderValue::from_static("1"));
        r
    }

    /// 中継する（必要なら先のセッションを張り、401 は 1 回だけ取り直してやり直す）。
    async fn forward(
        &self,
        srv: &Arc<Server>,
        s: &Arc<Session>,
        from: &HeaderMap,
        body: Bytes,
        method: &str,
        id: &Value,
    ) -> Response<GwBody> {
        for attempt in 0..2 {
            // 先のセッション（無い・先が変わった・張れない）
            let att = {
                let mut a = s.attached.lock().await;
                if a.as_ref()
                    .is_some_and(|x| x.fingerprint != srv.def.fingerprint)
                {
                    *a = None;
                }
                // 初期化の済んだ知らせは gateway が先のセッションを張るときに自分で送る（二重に送らない）
                if method == "notifications/initialized" {
                    return accepted();
                }
                if a.is_none() {
                    match self.attach(srv, &s.init_params, Some(s)).await {
                        Ok((x, _)) => {
                            *a = Some(x);
                            if s.has_stream() {
                                self.start_pump(s, from.clone());
                            }
                        }
                        Err(w) => return self.local(s, Some(srv), method, id, &w),
                    }
                }
                a.clone().unwrap()
            };
            let h = self.up_headers(srv, Some(from), att.sid.as_deref());
            let r = match self
                .inner
                .up
                .send_within(Method::POST, &srv.def.url, h, body.clone(), CALL_TIMEOUT)
                .await
            {
                Ok(r) => r,
                // 1 つの呼び出しの時間切れは、その呼び出しのエラーだけにする（サーバー全体を「つながらない」にしない）
                Err(UpError::Timeout) => {
                    let w = Why::Unreachable("応答がありません（時間切れ）".into());
                    return self.local(s, Some(srv), method, id, &w);
                }
                Err(e) => {
                    let w = self.mark_unreachable(srv, e.to_string());
                    if e == UpError::Connect {
                        // 先が起動し直したかもしれない: 次は張り直す
                        self.detach(s).await;
                    }
                    return self.local(s, Some(srv), method, id, &w);
                }
            };
            let status = r.status();
            if status == StatusCode::UNAUTHORIZED {
                let www = r
                    .headers()
                    .get(header::WWW_AUTHENTICATE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                if attempt == 0 {
                    match self.refresh(srv).await {
                        Refreshed::Done => continue,
                        // つながらないだけならトークンは残し、同意は頼まない
                        Refreshed::Unavailable(r) => {
                            let w = Why::Unreachable(format!("トークンを取り直せません（{r}）"));
                            return self.local(s, Some(srv), method, id, &w);
                        }
                        Refreshed::Rejected | Refreshed::NoToken => {}
                    }
                }
                let _ = self.inner.tokens.forget(&srv.token_key());
                let w = self.mark_consent(srv, www);
                self.detach(s).await;
                return self.local(s, Some(srv), method, id, &w);
            }
            if status == StatusCode::NOT_FOUND && att.sid.is_some() && attempt == 0 {
                // 先のセッションが切れた: 張り直してやり直す
                self.detach(s).await;
                continue;
            }
            if status.is_server_error() {
                let w =
                    self.mark_unreachable(srv, format!("先が {} を返しました", status.as_u16()));
                return self.local(s, Some(srv), method, id, &w);
            }
            if self.mark_connected(srv) {
                self.notify_list_changed(&srv.def.key);
            }
            let (parts, body) = r.into_parts();
            let ct = parts
                .headers
                .get(header::CONTENT_TYPE)
                .cloned()
                .unwrap_or(HeaderValue::from_static("application/json"));
            let mut out = if method == "tools/list" && status.is_success() {
                // 道具の一覧は控える（同意待ち・つながらないときに出すため）。中身はそのまま返す
                let Ok(b) = Limited::new(body, MAX_RESPONSE)
                    .collect()
                    .await
                    .map(|b| b.to_bytes())
                else {
                    return self.local(
                        s,
                        Some(srv),
                        method,
                        id,
                        &Why::Unreachable("応答が大きすぎます".into()),
                    );
                };
                if let Some(v) = rpc::response_from_body(ct.to_str().unwrap_or(""), &b, id) {
                    self.remember_tools(srv, &v["result"]);
                }
                Response::new(full(b))
            } else {
                Response::new(Limited::new(body, MAX_RESPONSE).boxed())
            };
            *out.status_mut() = status;
            out.headers_mut().insert(header::CONTENT_TYPE, ct);
            if let Some(v) = parts.headers.get(header::CACHE_CONTROL) {
                out.headers_mut().insert(header::CACHE_CONTROL, v.clone());
            }
            if let Ok(v) = HeaderValue::from_str(&s.id) {
                out.headers_mut().insert("mcp-session-id", v);
            }
            return out;
        }
        self.local(s, Some(srv), method, id, &Why::Consent)
    }
}

impl Gateway {
    /// stdio・sse の線へ中継する。要求は答えを待って 1 つの JSON の応答にし、知らせ・先の問い合わせへの答えは送るだけ。
    async fn forward_link(
        &self,
        srv: &Arc<Server>,
        s: &Arc<Session>,
        msg: &Value,
        method: &str,
        id: &Value,
    ) -> Response<GwBody> {
        for attempt in 0..2 {
            let att = {
                let mut a = s.attached.lock().await;
                if a.as_ref()
                    .is_some_and(|x| x.fingerprint != srv.def.fingerprint)
                {
                    *a = None;
                }
                // 初期化の済んだ知らせは gateway が線を張るときに自分で送る（二重に送らない）
                if method == "notifications/initialized" {
                    return accepted();
                }
                // 切れた線（子のプロセスが終わった）は張り直す
                if a.as_ref()
                    .and_then(|x| x.link.as_ref())
                    .is_some_and(|l| !l.alive())
                    && let Some(l) = a.take().and_then(|x| x.link)
                {
                    l.close();
                }
                if a.is_none() {
                    match self.attach(srv, &s.init_params, Some(s)).await {
                        Ok((x, _)) => *a = Some(x),
                        Err(w) => return self.local(s, Some(srv), method, id, &w),
                    }
                }
                a.clone().unwrap()
            };
            let Some(l) = att.link.clone() else {
                return self.local(s, Some(srv), method, id, &Why::Consent);
            };
            // 知らせ（id が無い）と、先の問い合わせへの答え（method が無い）は送るだけ
            if id.is_null() || method.is_empty() {
                return match l.send(&s.id, msg.clone()) {
                    Ok(()) => accepted(),
                    Err(_) if attempt == 0 => {
                        self.detach(s).await;
                        continue;
                    }
                    Err(d) => {
                        let w = self.mark_unreachable(srv, d.reason());
                        self.local(s, Some(srv), method, id, &w)
                    }
                };
            }
            match l.request(&s.id, msg.clone(), CALL_TIMEOUT).await {
                Ok(v) => {
                    if self.mark_connected(srv) {
                        self.notify_list_changed(&srv.def.key);
                    }
                    if method == "tools/list" && v.get("result").is_some() {
                        self.remember_tools(srv, &v["result"]);
                    }
                    return json_response(&v, Some(&s.id));
                }
                // 1 つの呼び出しの時間切れは、その呼び出しのエラーだけにする
                Err(LinkError::Timeout) => {
                    let w = Why::Unreachable("応答がありません（時間切れ）".into());
                    return self.local(s, Some(srv), method, id, &w);
                }
                Err(LinkError::Down(Down::Unauthorized(www))) => {
                    self.detach(s).await;
                    if attempt == 0 {
                        match self.refresh(srv).await {
                            Refreshed::Done => continue,
                            Refreshed::Unavailable(r) => {
                                let w =
                                    Why::Unreachable(format!("トークンを取り直せません（{r}）"));
                                return self.local(s, Some(srv), method, id, &w);
                            }
                            Refreshed::Rejected | Refreshed::NoToken => {}
                        }
                    }
                    let _ = self.inner.tokens.forget(&srv.token_key());
                    let w = self.mark_consent(srv, www);
                    return self.local(s, Some(srv), method, id, &w);
                }
                // 届いていない（先のセッションが切れた・書けない）: 張り直して 1 回やり直す
                Err(LinkError::Down(Down::NotDelivered(r))) => {
                    self.detach(s).await;
                    if attempt == 0 {
                        continue;
                    }
                    let w = self.mark_unreachable(srv, r);
                    return self.local(s, Some(srv), method, id, &w);
                }
                // 届いた後に切れた（子のプロセスが終わった）: やり直さない（道具を 2 回呼ばない）。次の呼び出しで張り直す
                Err(LinkError::Down(Down::Lost(r))) => {
                    self.detach(s).await;
                    let w = Why::Unreachable(format!("{r}。次の呼び出しで起動し直します"));
                    return self.local(s, Some(srv), method, id, &w);
                }
            }
        }
        self.local(s, Some(srv), method, id, &Why::Consent)
    }

    /// 子のプロセスをすべて止める（gateway が終わるとき。同期で、SIGTERM → 0.5 秒 → SIGKILL）。
    pub fn stop_children(&self) {
        let links: Vec<Arc<Link>> = self.servers().iter().flat_map(|s| s.live_links()).collect();
        if links.iter().all(|l| l.pid().is_none()) {
            return;
        }
        for l in &links {
            l.terminate_now(false);
        }
        std::thread::sleep(Duration::from_millis(500));
        for l in &links {
            l.terminate_now(true);
        }
    }
}

impl Server {
    fn new(def: ServerDef, dir: &std::path::Path) -> Server {
        let s = Server {
            rt: Mutex::new(Runtime::default()),
            refresh_lock: tokio::sync::Mutex::new(()),
            probing: AtomicBool::new(false),
            shared: tokio::sync::Mutex::new(None),
            links: Mutex::new(vec![]),
            quiet: AtomicBool::new(def.quiet),
            def,
        };
        if let Some(r) = &s.def.unusable {
            s.rt.lock().unwrap().conn = Conn::Unusable { reason: r.clone() };
        }
        // 前に控えた道具の一覧（同意待ちでも名前を出すため）
        if let Ok(t) = std::fs::read_to_string(s.cache_path(dir))
            && let Ok(v) = serde_json::from_str::<Value>(&t)
        {
            let mut rt = s.rt.lock().unwrap();
            rt.tools = v["tools"].as_array().map(Vec::len);
            rt.tools_cache = Some(v);
        }
        s
    }

    fn cache_path(&self, dir: &std::path::Path) -> PathBuf {
        let k = token_key(&self.def.key, &self.def.fingerprint);
        let mut h: u64 = 0xcbf29ce484222325;
        for b in k.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        dir.join("tools").join(format!("{h:016x}.json"))
    }
}

fn html(text: &str) -> Response<GwBody> {
    let esc = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let mut r = Response::new(full(format!(
        "<!doctype html><meta charset=\"utf-8\"><title>ccc2</title><p>{esc}</p>"
    )));
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    r
}

/// `X-Ccc2-Cwd` の値（パーセント符号化した絶対パス）を確かめる: 読める・絶対パス・ある・ディレクトリ・
/// 実体（シンボリックリンクと `..` を解いた後）が `roots` のどれかの中。返すのは実体のパス。
pub(crate) fn check_cwd(raw: &str, roots: &[PathBuf]) -> Result<PathBuf, &'static str> {
    use std::os::unix::ffi::OsStringExt;
    let bytes = percent_decode(raw).ok_or("符号化が正しくありません")?;
    if bytes.contains(&0) {
        return Err("符号化が正しくありません");
    }
    let p = PathBuf::from(std::ffi::OsString::from_vec(bytes));
    if !p.is_absolute() {
        return Err("絶対パスではありません");
    }
    let real = std::fs::canonicalize(&p).map_err(|_| "ありません")?;
    if !real.is_dir() {
        return Err("ディレクトリではありません");
    }
    if !roots.iter().any(|r| real.starts_with(r)) {
        return Err("アカウントの範囲の外です");
    }
    Ok(real)
}

/// `%XX` を戻す（ほかの文字はそのまま。壊れた `%` は None）。
fn percent_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_round_trip() {
        let k = ServerKey::new("acme-bridge", "acme wiki");
        let p = route("work", &k);
        assert_eq!(p, "/a/work/p/acme-bridge/s/acme%20wiki");
        assert_eq!(parse_path(&p), Some(("work".into(), k)));
        assert_eq!(parse_path("/a/work/p/x"), None);
        assert_eq!(parse_path("/b/work/p/x/s/y"), None);
    }
}
