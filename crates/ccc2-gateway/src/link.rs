//! 先との「メッセージの線」（段階 ③。stdio の子のプロセスと、古い形の HTTP + SSE）。
//!
//! どちらも JSON-RPC のメッセージを 1 つずつ送り、答えと先からの知らせ・問い合わせが別々に届く。
//! gateway は claude からの要求を線に送り、同じ id の答えを待って claude に返す（Streamable HTTP の 1 つの応答にする）。
//!
//! - 要求の id は線ごとに付け替える（`ccc2-<n>`）。共有の stdio で、別のセッションの id がぶつからないように。答えは元の id に戻す
//! - 先からの知らせ・問い合わせは `Sink` に渡す（セッションの GET の流れへ）。渡す先が無い問い合わせには「知りません」と答える
//!   （先が答えを待ち続けないように）
//! - 線が切れたら、待っている要求に理由を返す。「届いていない」（書けない・先のセッションが無い・401）ときは、
//!   張り直して 1 回やり直してよい。「届いた後に切れた」ときはやり直さない（道具の呼び出しを 2 回しないため）
//! - stdio の子のプロセスは自分のプロセスグループで起動し（孫も一緒に止める）、閉じるときは
//!   標準入力を閉じる → 2 秒待つ → SIGTERM → 3 秒待つ → SIGKILL の順に止める
//! - 記録（標準エラー）には、サーバーの名前・pid・終わり方だけを出す（引数・環境変数・中身・子の標準エラーは出さない）

use crate::model::StdioSpec;
use crate::rpc;
use crate::upstream::{UpError, Upstream};
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};

/// 1 行（1 つのメッセージ）の上限。
const MAX_LINE: usize = crate::gateway::MAX_RESPONSE;

/// 先からの知らせ・問い合わせを受け取る口。受け取れなければ false（問い合わせなら線が「知りません」と答える）。
pub type Sink = Arc<dyn Fn(Value) -> bool + Send + Sync>;

/// 子のプロセスが思いがけず終わったときに呼ぶ口（理由の文を受け取る）。
pub type LostHook = Arc<dyn Fn(String) + Send + Sync>;

/// 先へ送るときの見出しを作る口（sse。トークンが取り直されても新しいものを使う）。
pub type HeadersFn = Arc<dyn Fn() -> HeaderMap + Send + Sync>;

/// 線が使えなくなった理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Down {
    /// 先が 401 を返した（届いていない。`WWW-Authenticate` があれば）
    Unauthorized(Option<String>),
    /// 届いていない（書けない・先のセッションが無い）。張り直して 1 回やり直してよい
    NotDelivered(String),
    /// 届いた後に切れた（子のプロセスが終わった・流れが切れた）。やり直さない
    Lost(String),
}

impl Down {
    pub fn reason(&self) -> String {
        match self {
            Down::Unauthorized(_) => "先が認証を求めています".into(),
            Down::NotDelivered(r) | Down::Lost(r) => r.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    Down(Down),
    /// 答えが来ない（時間切れ）
    Timeout,
}

struct Waiter {
    /// 送ったセッション（取り消しの id を付け替えるため）
    tag: String,
    orig: Value,
    tx: oneshot::Sender<Result<Value, Down>>,
}

/// 先との線 1 本。
pub struct Link {
    label: String,
    out: Mutex<Option<mpsc::UnboundedSender<Value>>>,
    pending: Mutex<HashMap<String, Waiter>>,
    seq: AtomicU64,
    sink: Mutex<Option<Sink>>,
    down: Mutex<Option<Down>>,
    closing: AtomicBool,
    on_close: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// 子のプロセスが思いがけず終わったときに呼ぶ（状態を「つながりません」にする）
    on_lost: Mutex<Option<LostHook>>,
    /// stdio の子のプロセス（プロセスグループの頭）
    pid: Option<u32>,
    exited: Option<watch::Receiver<bool>>,
}

/// 要求が終わる前に捨てられたら、待ちを片付ける。
struct PendingGuard<'a> {
    link: &'a Link,
    id: String,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.link.pending.lock().unwrap().remove(&self.id);
    }
}

impl Link {
    fn new(
        label: &str,
        pid: Option<u32>,
        exited: Option<watch::Receiver<bool>>,
    ) -> (Arc<Link>, mpsc::UnboundedReceiver<Value>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Arc::new(Link {
                label: label.to_string(),
                out: Mutex::new(Some(tx)),
                pending: Mutex::new(HashMap::new()),
                seq: AtomicU64::new(0),
                sink: Mutex::new(None),
                down: Mutex::new(None),
                closing: AtomicBool::new(false),
                on_close: Mutex::new(None),
                on_lost: Mutex::new(None),
                pid,
                exited,
            }),
            rx,
        )
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// 使えるか（切れていない・閉じていない）。
    pub fn alive(&self) -> bool {
        !self.closing.load(Ordering::SeqCst) && self.down.lock().unwrap().is_none()
    }

    /// 子のプロセスがまだ動いているか（stdio）。
    pub fn running(&self) -> bool {
        self.exited.as_ref().is_some_and(|e| !*e.borrow())
    }

    pub fn set_on_lost(&self, f: LostHook) {
        *self.on_lost.lock().unwrap() = Some(f);
    }

    pub fn set_sink(&self, sink: Option<Sink>) {
        *self.sink.lock().unwrap() = sink;
    }

    fn down_reason(&self) -> Down {
        self.down
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| Down::Lost("線が閉じられました".into()))
    }

    /// 線を使えなくする（最初の理由を残す）。待っている要求には理由を返す。
    fn fail(&self, why: Down) {
        {
            let mut d = self.down.lock().unwrap();
            if d.is_some() {
                return;
            }
            *d = Some(why.clone());
        }
        // 待っている要求は、送った後に切れた（stdio の書けないは送る前に個別に返している）
        let waiters: Vec<Waiter> = self
            .pending
            .lock()
            .unwrap()
            .drain()
            .map(|(_, w)| w)
            .collect();
        for w in waiters {
            let _ = w.tx.send(Err(why.clone()));
        }
        self.out.lock().unwrap().take();
    }

    /// 1 つの要求が届かなかった（その要求だけに返す）。
    fn not_delivered(&self, id: &Value, why: Down) {
        if let Some(id) = id.as_str()
            && let Some(w) = self.pending.lock().unwrap().remove(id)
        {
            let _ = w.tx.send(Err(why));
        }
    }

    fn push(&self, msg: Value) -> bool {
        self.out
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|tx| tx.send(msg).is_ok())
    }

    /// 先から届いたもの。
    fn deliver(&self, mut msg: Value) {
        let is_response = msg.get("method").is_none()
            && (msg.get("result").is_some() || msg.get("error").is_some());
        if is_response {
            let id = msg["id"].as_str().unwrap_or("").to_string();
            if let Some(w) = self.pending.lock().unwrap().remove(&id) {
                msg["id"] = w.orig;
                let _ = w.tx.send(Ok(msg));
            }
            return;
        }
        let sink = self.sink.lock().unwrap().clone();
        let taken = sink.is_some_and(|s| s(msg.clone()));
        // 受け取る先の無い問い合わせには「知りません」と答える（先が待ち続けないように）
        if !taken && msg.get("method").is_some() && msg.get("id").is_some_and(|i| !i.is_null()) {
            self.push(rpc::error(&msg["id"], -32601, "Method not found"));
        }
    }

    /// 要求を送り、答えを待つ（id は付け替えて送り、答えは元の id に戻す）。
    pub async fn request(
        &self,
        tag: &str,
        mut msg: Value,
        timeout: Duration,
    ) -> Result<Value, LinkError> {
        if !self.alive() {
            return Err(LinkError::Down(self.down_reason()));
        }
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let nid = format!("ccc2-{n}");
        let orig = msg.get("id").cloned().unwrap_or(Value::Null);
        msg["id"] = Value::String(nid.clone());
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(
            nid.clone(),
            Waiter {
                tag: tag.to_string(),
                orig,
                tx,
            },
        );
        let _guard = PendingGuard {
            link: self,
            id: nid,
        };
        if !self.push(msg) {
            return Err(LinkError::Down(Down::NotDelivered(
                "先へ送れません（線が切れています）".into(),
            )));
        }
        match tokio::time::timeout(timeout, rx).await {
            Err(_) => Err(LinkError::Timeout),
            Ok(Err(_)) => Err(LinkError::Down(self.down_reason())),
            Ok(Ok(r)) => r.map_err(LinkError::Down),
        }
    }

    /// 知らせ・先の問い合わせへの答えを送る（待たない）。取り消しの知らせは、付け替えた id に直す。
    pub fn send(&self, tag: &str, mut msg: Value) -> Result<(), Down> {
        if !self.alive() {
            return Err(self.down_reason());
        }
        if msg["method"] == "notifications/cancelled" {
            let want = msg["params"]["requestId"].clone();
            let found = self
                .pending
                .lock()
                .unwrap()
                .iter()
                .find(|(_, w)| w.tag == tag && w.orig == want)
                .map(|(k, _)| k.clone());
            match found {
                Some(k) => msg["params"]["requestId"] = Value::String(k),
                // 待っていない要求の取り消しは送らない（先には別のセッションの要求かもしれない）
                None => return Ok(()),
            }
        }
        if self.push(msg) {
            Ok(())
        } else {
            Err(Down::NotDelivered("先へ送れません".into()))
        }
    }

    /// 閉じる（stdio は子のプロセスを止める。sse は流れを切る）。何度呼んでもよい。
    pub fn close(&self) {
        if self.closing.swap(true, Ordering::SeqCst) {
            return;
        }
        self.fail(Down::Lost("線を閉じました".into()));
        self.sink.lock().unwrap().take();
        if let Some(f) = self.on_close.lock().unwrap().take() {
            f();
        }
    }

    /// すぐに止める（gateway が終わるとき。同期）。`hard` なら SIGKILL。
    pub fn terminate_now(&self, hard: bool) {
        self.closing.store(true, Ordering::SeqCst);
        if let Some(pid) = self.pid
            && (self.running() || !hard)
        {
            kill_group(pid, if hard { libc::SIGKILL } else { libc::SIGTERM });
        }
    }

    pub fn label(&self) -> &str {
        &self.label
    }
}

fn kill_group(pid: u32, sig: i32) {
    if pid > 1 {
        // SAFETY: 自分が起動した子のプロセスグループ（pid と同じ番号）にシグナルを送るだけ
        unsafe {
            libc::kill(-(pid as i32), sig);
        }
    }
}

// ---------------- stdio ----------------

/// コマンドを探す（`/` を含まなければ子の PATH から。含めば作業ディレクトリから見た場所）。
pub fn resolve_program(spec: &StdioSpec) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let is_exec = |p: &Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if spec.command.contains('/') {
        let p = Path::new(&spec.command);
        let p = if p.is_absolute() {
            p.to_path_buf()
        } else {
            spec.cwd.join(p)
        };
        return is_exec(&p).then_some(p);
    }
    let path = spec.env.get("PATH")?;
    std::env::split_paths(path)
        .map(|d| d.join(&spec.command))
        .find(|p| is_exec(p))
}

/// stdio のサーバーを子のプロセスとして起動する。
pub fn spawn_stdio(label: &str, spec: &StdioSpec) -> Result<Arc<Link>, String> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let program = resolve_program(spec)
        .ok_or_else(|| format!("コマンド {} が見つかりません", spec.program_name()))?;
    std::fs::create_dir_all(&spec.cwd)
        .map_err(|e| format!("作業ディレクトリを作れません（{e}）"))?;
    let mut cmd = tokio::process::Command::new(&program);
    cmd.args(&spec.args)
        .env_clear()
        .envs(&spec.env)
        .current_dir(&spec.cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        // 子の標準エラーは読まない（中身に何が出るか分からないので記録にも残さない）
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .process_group(0);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("子のプロセスを起動できません（{}）", e.kind()))?;
    let pid = child.id().unwrap_or(0);
    let mut stdin = child.stdin.take().ok_or("標準入力を開けません")?;
    let stdout = child.stdout.take().ok_or("標準出力を開けません")?;
    let (exited_tx, exited_rx) = watch::channel(false);
    let (link, mut rx) = Link::new(label, Some(pid), Some(exited_rx.clone()));
    eprintln!("ccc2 gateway: {label} の子のプロセスを起動しました（pid {pid}）");
    let end_text: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    // 書く: 1 行に 1 つ。書けなければ、その要求は届いていない
    let l = link.clone();
    tokio::spawn(async move {
        while let Some(v) = rx.recv().await {
            let mut line = v.to_string();
            line.push('\n');
            let ok = stdin.write_all(line.as_bytes()).await.is_ok() && stdin.flush().await.is_ok();
            if !ok {
                let why = Down::NotDelivered("子のプロセスに書けません".into());
                l.not_delivered(&v["id"], why);
                l.fail(Down::Lost("子のプロセスに書けません".into()));
                break;
            }
        }
        // 送るものが無くなった（閉じた）: 標準入力を閉じる（行儀のよいサーバーはここで終わる）
        drop(stdin);
    });

    // 読む: 1 行に 1 つの JSON。JSON でない行は捨てる
    let l = link.clone();
    let mut exited = exited_rx.clone();
    let end = end_text.clone();
    tokio::spawn(async move {
        let mut r = BufReader::new(stdout);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = (&mut r)
                .take(MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut buf)
                .await;
            match n {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if buf.len() > MAX_LINE {
                l.fail(Down::Lost("子のプロセスの応答が大きすぎます".into()));
                l.close();
                return;
            }
            if let Ok(v) = serde_json::from_slice::<Value>(&buf) {
                l.deliver(v);
            }
        }
        // 出力が閉じた: 終わり方を少し待ってから理由にする
        let _ = tokio::time::timeout(Duration::from_secs(1), exited.wait_for(|x| *x)).await;
        let text = end
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "子のプロセスが出力を閉じました".into());
        l.fail(Down::Lost(text));
    });

    // 終わりを見張る
    let l = link.clone();
    let end = end_text;
    let label2 = label.to_string();
    tokio::spawn(async move {
        let st = child.wait().await;
        let how = match st {
            Ok(s) => match (s.code(), std::os::unix::process::ExitStatusExt::signal(&s)) {
                (Some(c), _) => format!("終了コード {c}"),
                (None, Some(sig)) => format!("シグナル {sig}"),
                _ => "不明".into(),
            },
            Err(_) => "不明".into(),
        };
        let expected = l.closing.load(Ordering::SeqCst);
        *end.lock().unwrap() = Some(format!("子のプロセスが終わりました（{how}）"));
        let _ = exited_tx.send(true);
        if expected {
            eprintln!("ccc2 gateway: {label2} の子のプロセスを止めました（pid {pid}・{how}）");
        } else {
            eprintln!("ccc2 gateway: {label2} の子のプロセスが終わりました（pid {pid}・{how}）");
            let hook = l.on_lost.lock().unwrap().clone();
            if let Some(f) = hook {
                f(format!("子のプロセスが終わりました（{how}）"));
            }
        }
        l.fail(Down::Lost(format!("子のプロセスが終わりました（{how}）")));
    });

    // 閉じ方: 標準入力を閉じる → 2 秒 → SIGTERM → 3 秒 → SIGKILL（止まらないとき）。最後に孫を片付ける
    let label3 = label.to_string();
    let mut ex = exited_rx;
    *link.on_close.lock().unwrap() = Some(Box::new(move || {
        let Ok(h) = tokio::runtime::Handle::try_current() else {
            kill_group(pid, libc::SIGKILL);
            return;
        };
        h.spawn(async move {
            if tokio::time::timeout(Duration::from_secs(2), ex.wait_for(|x| *x))
                .await
                .is_err()
            {
                kill_group(pid, libc::SIGTERM);
                if tokio::time::timeout(Duration::from_secs(3), ex.wait_for(|x| *x))
                    .await
                    .is_err()
                {
                    kill_group(pid, libc::SIGKILL);
                    eprintln!(
                        "ccc2 gateway: {label3} の子のプロセスが止まらないので強く止めました（pid {pid}）"
                    );
                }
            }
            // 頭が終わった後に残った孫（同じプロセスグループ）を止める
            kill_group(pid, libc::SIGTERM);
        });
    }));
    Ok(link)
}

// ---------------- sse（古い形の HTTP + SSE） ----------------

/// sse の先につなげなかった理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseError {
    Unauthorized(Option<String>),
    Up(UpError),
    Status(u16),
    /// `endpoint` の知らせが来ない・先と別の場所を指す
    Endpoint(&'static str),
}

impl std::fmt::Display for SseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SseError::Unauthorized(_) => f.write_str("先が認証を求めています"),
            SseError::Up(e) => write!(f, "{e}"),
            SseError::Status(c) => write!(f, "先が {c} を返しました"),
            SseError::Endpoint(r) => f.write_str(r),
        }
    }
}

/// SSE の出来事 1 つ（`event:` と `data:`）。
fn parse_event(raw: &[u8]) -> (String, String) {
    let text = String::from_utf8_lossy(raw).replace("\r\n", "\n");
    let mut event = String::new();
    let mut data = vec![];
    for l in text.lines() {
        if let Some(e) = l.strip_prefix("event:") {
            event = e.trim().to_string();
        } else if let Some(d) = l.strip_prefix("data:") {
            data.push(d.strip_prefix(' ').unwrap_or(d).to_string());
        }
    }
    (event, data.join("\n"))
}

/// sse の先につなぐ: GET の流れを開き、`endpoint` の知らせ（POST の先）を受けてから線にする。
pub async fn connect_sse(
    up: &Upstream,
    label: &str,
    url: &str,
    headers: HeadersFn,
) -> Result<Arc<Link>, SseError> {
    let mut h = headers();
    h.insert(
        header::ACCEPT,
        HeaderValue::from_static("text/event-stream"),
    );
    h.remove(header::CONTENT_TYPE);
    let r = up
        .send(Method::GET, url, h, Bytes::new())
        .await
        .map_err(SseError::Up)?;
    if r.status() == StatusCode::UNAUTHORIZED {
        let www = r
            .headers()
            .get(header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        return Err(SseError::Unauthorized(www));
    }
    if !r.status().is_success() {
        return Err(SseError::Status(r.status().as_u16()));
    }
    let mut body = r.into_body();
    let mut split = rpc::SseSplitter::default();
    let mut early: Vec<Bytes> = vec![];
    // endpoint を待つ（来るまでの他の出来事は後で読む）
    let endpoint = tokio::time::timeout(up.timeout, async {
        loop {
            match body.frame().await {
                Some(Ok(f)) => {
                    let Ok(d) = f.into_data() else { continue };
                    let mut found = None;
                    for ev in split.push(&d) {
                        if found.is_none() {
                            let (name, data) = parse_event(&ev);
                            if name == "endpoint" {
                                found = Some(data);
                                continue;
                            }
                        }
                        early.push(ev);
                    }
                    if let Some(e) = found {
                        return Some(e);
                    }
                }
                _ => return None,
            }
        }
    })
    .await
    .ok()
    .flatten()
    .ok_or(SseError::Endpoint(
        "先が POST の先（endpoint）を知らせません",
    ))?;
    // POST の先は同じ先（スキーム・ホスト・ポート）だけ（トークンを別の場所へ送らない）
    let base = url::Url::parse(url).map_err(|_| SseError::Up(UpError::BadUrl))?;
    let post = base
        .join(endpoint.trim())
        .map_err(|_| SseError::Endpoint("POST の先を読めません"))?;
    if post.origin() != base.origin() {
        return Err(SseError::Endpoint("POST の先が別の場所を指しています"));
    }
    let post = post.to_string();
    let (link, mut rx) = Link::new(label, None, None);

    // 読む: 流れの出来事（message）を線に渡す
    let l = link.clone();
    let reader = tokio::spawn(async move {
        for ev in early {
            let (_, data) = parse_event(&ev);
            if let Ok(v) = serde_json::from_str::<Value>(&data) {
                l.deliver(v);
            }
        }
        while let Some(Ok(f)) = body.frame().await {
            let Ok(d) = f.into_data() else { continue };
            for ev in split.push(&d) {
                let (name, data) = parse_event(&ev);
                if (name.is_empty() || name == "message")
                    && let Ok(v) = serde_json::from_str::<Value>(&data)
                {
                    l.deliver(v);
                }
            }
        }
        l.fail(Down::Lost("先の流れが切れました".into()));
    });

    // 書く: 1 つずつ POST する（応答は流れで届く）
    let l = link.clone();
    let up2 = up.clone();
    let writer = tokio::spawn(async move {
        while let Some(v) = rx.recv().await {
            let mut h = headers();
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            let r = up2
                .fetch(
                    Method::POST,
                    &post,
                    h,
                    Bytes::from(v.to_string()),
                    64 * 1024,
                )
                .await;
            let why = match r {
                Ok(r) if r.status.is_success() => continue,
                Ok(r) if r.status == StatusCode::UNAUTHORIZED => Down::Unauthorized(
                    r.headers
                        .get(header::WWW_AUTHENTICATE)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string),
                ),
                Ok(r) if r.status == StatusCode::NOT_FOUND => {
                    Down::NotDelivered("先のセッションが切れました".into())
                }
                Ok(r) => Down::NotDelivered(format!("先が {} を返しました", r.status.as_u16())),
                Err(e) => Down::NotDelivered(e.to_string()),
            };
            l.not_delivered(&v["id"], why.clone());
            l.fail(why);
            break;
        }
    });
    *link.on_close.lock().unwrap() = Some(Box::new(move || {
        reader.abort();
        writer.abort();
    }));
    Ok(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_parsed() {
        assert_eq!(
            parse_event(b"event: endpoint\r\ndata: /messages?s=1\r\n\r\n"),
            ("endpoint".into(), "/messages?s=1".into())
        );
        assert_eq!(
            parse_event(b"data: {\"a\":1}\n\n"),
            (String::new(), "{\"a\":1}".into())
        );
    }

    #[test]
    fn programs_are_found_on_the_childs_path() {
        let mut spec = StdioSpec {
            command: "sh".into(),
            ..Default::default()
        };
        assert_eq!(resolve_program(&spec), None, "PATH が無ければ探さない");
        spec.env.insert("PATH".into(), "/nonexistent:/bin".into());
        assert_eq!(resolve_program(&spec), Some(PathBuf::from("/bin/sh")));
        spec.command = "/bin/sh".into();
        spec.env.clear();
        assert_eq!(resolve_program(&spec), Some(PathBuf::from("/bin/sh")));
        spec.command = "no-such-acme-tool".into();
        spec.env.insert("PATH".into(), "/bin".into());
        assert_eq!(resolve_program(&spec), None);
    }

    #[tokio::test]
    async fn ids_are_rewritten_and_restored_and_unknown_requests_answered() {
        let (l, mut rx) = Link::new("t", None, None);
        let l2 = l.clone();
        let task = tokio::spawn(async move {
            l2.request(
                "s1",
                json!({"jsonrpc": "2.0", "id": 7, "method": "tools/list"}),
                Duration::from_secs(5),
            )
            .await
        });
        let sent = rx.recv().await.unwrap();
        assert_eq!(sent["id"], "ccc2-1");
        // 取り消しは付け替えた id に直す（別のセッションの同じ id は送らない）
        l.send(
            "s1",
            json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 7}}),
        )
        .unwrap();
        assert_eq!(rx.recv().await.unwrap()["params"]["requestId"], "ccc2-1");
        l.send(
            "s2",
            json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 7}}),
        )
        .unwrap();
        // 受け取る先の無い問い合わせには「知りません」と答える
        l.deliver(json!({"jsonrpc": "2.0", "id": 99, "method": "roots/list"}));
        let ans = rx.recv().await.unwrap();
        assert_eq!(ans["id"], 99);
        assert_eq!(ans["error"]["code"], -32601);
        l.deliver(json!({"jsonrpc": "2.0", "id": "ccc2-1", "result": {"tools": []}}));
        let r = task.await.unwrap().unwrap();
        assert_eq!(r["id"], 7);
        // 切れたら待っている要求に理由が返る
        let l3 = l.clone();
        let t = tokio::spawn(async move {
            l3.request(
                "s1",
                json!({"jsonrpc": "2.0", "id": 8, "method": "x"}),
                Duration::from_secs(5),
            )
            .await
        });
        let _ = rx.recv().await.unwrap();
        l.fail(Down::Lost(
            "子のプロセスが終わりました（終了コード 1）".into(),
        ));
        assert_eq!(
            t.await.unwrap().unwrap_err(),
            LinkError::Down(Down::Lost(
                "子のプロセスが終わりました（終了コード 1）".into()
            ))
        );
        assert!(!l.alive());
    }
}
