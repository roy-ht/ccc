use crate::types::*;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct RpcError {
    /// 実行基盤の分類（`not_found` / `unavailable` / `blocked` / `finished` …）。通信の失敗は `io`。
    pub kind: String,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.kind)
    }
}

impl RpcError {
    fn io(e: impl std::fmt::Display) -> Self {
        RpcError {
            kind: "io".into(),
            message: e.to_string(),
        }
    }
}

/// 要求と応答を 1 本の接続で順に行うクライアント（スレッド間で共有できる）。
pub struct Client {
    inner: Mutex<(BufReader<UnixStream>, UnixStream)>,
    next: AtomicU64,
}

impl Client {
    pub fn connect(socket: &Path) -> std::io::Result<Self> {
        let s = UnixStream::connect(socket)?;
        // 実行基盤の待ちは最大 30 秒（固まった接続の検知）。少し余裕を持たせる。
        s.set_read_timeout(Some(Duration::from_secs(40)))?;
        let w = s.try_clone()?;
        Ok(Client {
            inner: Mutex::new((BufReader::new(s), w)),
            next: AtomicU64::new(1),
        })
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut g = self.inner.lock().unwrap();
        let (r, w) = &mut *g;
        let mut line = serde_json::to_string(&req).unwrap();
        line.push('\n');
        w.write_all(line.as_bytes()).map_err(RpcError::io)?;
        let v = read_response(r, id)?;
        if let Some(err) = v.get("error") {
            return Err(RpcError {
                kind: err["data"]["kind"].as_str().unwrap_or("error").to_string(),
                message: err["message"].as_str().unwrap_or("").to_string(),
            });
        }
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    }

    /// `terminal.send` に、`flag`（`force` など）があれば true にして足して送る。
    fn send_with(&self, terminal: &str, text: &str, flag: Option<&str>) -> Result<Value, RpcError> {
        let mut params = json!({"terminal": terminal, "text": text});
        if let Some(f) = flag {
            params[f] = Value::Bool(true);
        }
        self.call("terminal.send", params)
    }

    // ---- よく使う操作 ----------------------------------------------------

    pub fn run(&self, req: &RunRequest) -> Result<TerminalInfo, RpcError> {
        let v = self.call("terminal.run", serde_json::to_value(req).unwrap())?;
        serde_json::from_value(v).map_err(RpcError::io)
    }

    pub fn list(&self) -> Result<Vec<TerminalInfo>, RpcError> {
        let v = self.call("terminal.list", json!({"all": true}))?;
        serde_json::from_value(v["terminals"].clone()).map_err(RpcError::io)
    }

    pub fn get(&self, terminal: &str) -> Result<TerminalInfo, RpcError> {
        let v = self.call("terminal.get", json!({"terminal": terminal}))?;
        serde_json::from_value(v).map_err(RpcError::io)
    }

    /// 入力欄に貼り付けて Enter。権限確認などで止まっているときは `blocked` で断られる。
    pub fn send(&self, terminal: &str, text: &str) -> Result<Value, RpcError> {
        self.send_with(terminal, text, None)
    }

    /// 止まっていても（確認の画面でも）貼り付けて Enter。確認の自由入力の欄に答えるときだけ使う。
    pub fn send_force(&self, terminal: &str, text: &str) -> Result<Value, RpcError> {
        self.send_with(terminal, text, Some("force"))
    }

    /// 貼り付けて Enter。ただし人間が画面で打っている最中・送っていない下書きがあるときは、待たずに
    /// `person_typing` で断られる（何も入らない。後でやり直す）。送信待ちの配達に使う。
    pub fn send_unless_typing(&self, terminal: &str, text: &str) -> Result<Value, RpcError> {
        self.send_with(terminal, text, Some("unless_typing"))
    }

    /// 人間の打鍵を送る（TUI の画面の直接操作）。キーの名前・確定した文字・貼り付けを順に。
    /// 実行基盤は人間の入力として扱う（すぐ届き、エージェントの送信の最中だけ待たされる）。
    pub fn type_input(&self, terminal: &str, input: &[Typed]) -> Result<Value, RpcError> {
        self.call(
            "terminal.type",
            json!({"terminal": terminal, "input": input}),
        )
    }

    pub fn keys(&self, terminal: &str, keys: &[&str]) -> Result<Value, RpcError> {
        self.call("terminal.keys", json!({"terminal": terminal, "keys": keys}))
    }

    pub fn interrupt(&self, terminal: &str) -> Result<Value, RpcError> {
        self.call("terminal.interrupt", json!({"terminal": terminal}))
    }

    /// 画面（と、`lines` 行ぶんの履歴）を文字で読む。
    pub fn read(&self, terminal: &str, lines: u32) -> Result<String, RpcError> {
        let v = self.call(
            "terminal.read",
            json!({"terminal": terminal, "lines": lines}),
        )?;
        Ok(read_text(&v))
    }

    /// 画面（と履歴）を、カーソルの位置と飾り（SGR の付いた同じ行）と一緒に読む。
    /// 返さない古い実行基盤なら、カーソル・飾りは `None`。
    /// 画面いっぱいを使う claude（代替画面）は、画面を上へ送って履歴を読むことをせず（`stitch: false`）、
    /// 今の画面だけを読む。送ると画面が上下に動いてちらつき、その間は人間の打鍵も止められるため。
    pub fn read_screen(&self, terminal: &str, lines: u32) -> Result<ScreenRead, RpcError> {
        let v = self.call(
            "terminal.read",
            json!({"terminal": terminal, "lines": lines, "cursor": true, "styled": true, "stitch": false}),
        )?;
        let cursor = v
            .get("cursor")
            .and_then(|c| serde_json::from_value(c.clone()).ok());
        let styled = v.get("styled").and_then(Value::as_str).map(str::to_string);
        Ok(ScreenRead {
            text: read_text(&v),
            cursor,
            styled,
            stitched: v.get("how").and_then(Value::as_str) == Some("stitched"),
        })
    }

    pub fn kill(&self, terminal: &str) -> Result<(), RpcError> {
        self.call("terminal.kill", json!({"terminal": terminal}))
            .map(|_| ())
    }

    pub fn rm(&self, terminal: &str) -> Result<(), RpcError> {
        self.call("terminal.rm", json!({"terminal": terminal}))
            .map(|_| ())
    }

    /// core の状態（ビルドの印・holder など。`server.status`）。
    pub fn server_status(&self) -> Result<crate::ServerStatus, RpcError> {
        let v = self.call("server.status", json!({}))?;
        serde_json::from_value(v).map_err(RpcError::io)
    }

    /// やり取りの形を確かめる（`hello`）。合わなければ、人間に見せる理由を Err で返す。
    /// 前のバージョンの ccc2 が起動した実行基盤に、新しい ccc2 がつなぐとき（アプリだけを入れ替えたとき）に使う。
    pub fn check_compat(&self) -> Result<(), String> {
        match self.call("hello", json!({"generation": GENERATION})) {
            Ok(v) => compat_problem(&v).map_or(Ok(()), Err),
            Err(e) if e.kind == "unsupported_generation" => Err(format!(
                "実行基盤のやり取りの形（generation）が、この ccc2 と合いません: {}",
                e.message
            )),
            Err(e) => Err(format!("実行基盤に hello を送れません: {e}")),
        }
    }
}

/// ccc2 が話す実行基盤のやり取りの形の世代（herdr-core の `GENERATION`）。
pub const GENERATION: u32 = 1;

/// ccc2 が使う実行基盤の操作。実行基盤がこれを全部持っていなければ、つないでも動かない。
pub const USED_METHODS: &[&str] = &[
    "server.status",
    "server.restart",
    "events.subscribe",
    "terminal.run",
    "terminal.list",
    "terminal.get",
    "terminal.send",
    "terminal.type",
    "terminal.keys",
    "terminal.interrupt",
    "terminal.read",
    "terminal.kill",
    "terminal.rm",
];

/// `hello` の結果から、この ccc2 と合わないところを探す（合えば None）。
pub fn compat_problem(hello: &Value) -> Option<String> {
    let generation = hello.get("generation").and_then(Value::as_u64);
    if generation != Some(GENERATION as u64) {
        return Some(format!(
            "実行基盤のやり取りの形（generation）が、この ccc2 と合いません（実行基盤: {}、ccc2: {GENERATION}）",
            generation.map_or("不明".to_string(), |g| g.to_string())
        ));
    }
    let have: Vec<&str> = hello
        .get("methods")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let missing: Vec<&str> = USED_METHODS
        .iter()
        .copied()
        .filter(|m| !have.contains(m))
        .collect();
    (!missing.is_empty()).then(|| {
        format!(
            "実行基盤に、この ccc2 が使う操作がありません（{}）",
            missing.join(", ")
        )
    })
}

/// 要求 `id` への応答の行を読む（通知など、この要求への応答でない行は飛ばす）。
/// 応答の前に切れた・JSON として読めない行は `io` の失敗。
fn read_response(r: &mut BufReader<UnixStream>, id: u64) -> Result<Value, RpcError> {
    loop {
        let mut buf = String::new();
        if r.read_line(&mut buf).map_err(RpcError::io)? == 0 {
            return Err(RpcError::io("connection closed"));
        }
        let v: Value = serde_json::from_str(&buf).map_err(RpcError::io)?;
        if v.get("id").and_then(Value::as_u64) == Some(id) {
            return Ok(v);
        }
    }
}

/// `terminal.read` の結果から本文（`text`）を取り出す。
fn read_text(v: &Value) -> String {
    v.get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// 状態変化の購読（専用の接続を使う）。
pub struct EventStream {
    reader: BufReader<UnixStream>,
}

impl EventStream {
    pub fn subscribe(socket: &Path) -> Result<(EventStream, Value), RpcError> {
        let s = UnixStream::connect(socket).map_err(RpcError::io)?;
        // 実行基盤は 15 秒ごとに heartbeat を送る。それより長く黙っていたら切れたとみなす。
        s.set_read_timeout(Some(Duration::from_secs(45)))
            .map_err(RpcError::io)?;
        let mut w = s.try_clone().map_err(RpcError::io)?;
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": "events.subscribe", "params": {}});
        w.write_all(format!("{}\n", req).as_bytes())
            .map_err(RpcError::io)?;
        let mut reader = BufReader::new(s);
        let v = read_response(&mut reader, 1)?;
        if let Some(err) = v.get("error") {
            return Err(RpcError {
                kind: "error".into(),
                message: err.to_string(),
            });
        }
        // 結果は購読開始時点のスナップショット
        Ok((
            EventStream { reader },
            v.get("result").cloned().unwrap_or(Value::Null),
        ))
    }

    /// 次のイベント。切断やタイムアウトはエラー。
    /// 実行基盤は出来事を method `event` の通知で送るが、受け取りが遅れて溜まった分を捨てたときは
    /// method `missed`（中身は新しいスナップショット）を、15 秒ごとの心拍は method `heartbeat` を送る
    /// （herdr-core の events.rs）。`missed` は `Event::Missed` にして返し、受け手に状態を取り直させる。
    pub fn next_event(&mut self) -> Result<Event, RpcError> {
        loop {
            let mut buf = String::new();
            if self.reader.read_line(&mut buf).map_err(RpcError::io)? == 0 {
                return Err(RpcError::io("connection closed"));
            }
            let v: Value = match serde_json::from_str(&buf) {
                Ok(v) => v,
                Err(_) => continue,
            };
            match v.get("method").and_then(Value::as_str) {
                Some("event") => return Ok(Event::from_params(&v["params"])),
                Some("missed") => return Ok(Event::Missed),
                Some("heartbeat") => return Ok(Event::Heartbeat),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_text_takes_only_the_text_key() {
        assert_eq!(read_text(&json!({"text": "a\nb"})), "a\nb");
        // 古い版の形（screen / output / lines）は読まない
        assert_eq!(read_text(&json!({"screen": "x", "lines": ["y"]})), "");
    }
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;

    /// 1 回だけ接続を受け、届いた 1 行を返し、`replies` を順に書いて閉じる偽の実行基盤。
    fn serve(replies: &[&str]) -> (PathBuf, std::thread::JoinHandle<String>) {
        static N: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ccc2-rt-{}-{}.sock",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        let l = UnixListener::bind(&path).unwrap();
        let replies: Vec<String> = replies.iter().map(|s| format!("{s}\n")).collect();
        let h = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let mut w = s.try_clone().unwrap();
            let mut line = String::new();
            BufReader::new(s).read_line(&mut line).unwrap();
            for r in replies {
                w.write_all(r.as_bytes()).unwrap();
            }
            line
        });
        (path, h)
    }

    /// 偽の実行基盤に届いた 1 行（改行で終わる 1 つの JSON）。
    /// 項目の順は serde_json の機能の選び方（workspace でそろう）で変わるので、値で比べる
    fn sent(h: std::thread::JoinHandle<String>) -> Value {
        let line = h.join().unwrap();
        let body = line.strip_suffix('\n').expect("改行で終わる");
        assert!(!body.contains('\n'));
        serde_json::from_str(body).unwrap()
    }

    #[test]
    fn call_skips_other_lines_and_returns_the_result() {
        let (p, h) = serve(&[
            r#"{"jsonrpc":"2.0","method":"event","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":7,"result":{"x":0}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"x":1}}"#,
        ]);
        let c = Client::connect(&p).unwrap();
        let v = c.call("terminal.get", json!({"terminal": "t1"})).unwrap();
        assert_eq!(v, json!({"x": 1}));
        assert_eq!(
            sent(h),
            json!({"jsonrpc": "2.0", "id": 1, "method": "terminal.get", "params": {"terminal": "t1"}})
        );
        let _ = std::fs::remove_file(p);
        // result が無ければ null
        let (p, _h) = serve(&[r#"{"id":1}"#]);
        let c = Client::connect(&p).unwrap();
        assert_eq!(c.call("x", json!({})).unwrap(), Value::Null);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn call_maps_errors() {
        let send = |replies: &[&str]| {
            let (p, _h) = serve(replies);
            let e = Client::connect(&p).unwrap().send("t", "x").unwrap_err();
            let _ = std::fs::remove_file(p);
            (e.kind, e.message)
        };
        let r = send(&[
            r#"{"id":1,"error":{"code":1,"message":"止まっています","data":{"kind":"blocked"}}}"#,
        ]);
        assert_eq!(r, ("blocked".into(), "止まっています".into()));
        // 分類が無ければ error
        let r = send(&[r#"{"id":1,"error":{"code":1}}"#]);
        assert_eq!(r, ("error".into(), "".into()));
        // 応答の前に切れた・読めない行は io
        let r = send(&[]);
        assert_eq!(r, ("io".into(), "connection closed".into()));
        let r = send(&["not json"]);
        assert_eq!(r.0, "io");
    }

    /// 3 つの送り方の要求の形
    #[test]
    fn send_requests() {
        type Send = fn(&Client) -> Result<Value, RpcError>;
        let cases: [(Send, Value); 3] = [
            (
                |c| c.send("t1", "hi"),
                json!({"terminal": "t1", "text": "hi"}),
            ),
            (
                |c| c.send_force("t1", "hi"),
                json!({"terminal": "t1", "text": "hi", "force": true}),
            ),
            (
                |c| c.send_unless_typing("t1", "hi"),
                json!({"terminal": "t1", "text": "hi", "unless_typing": true}),
            ),
        ];
        for (f, params) in cases {
            let (p, h) = serve(&[r#"{"id":1,"result":{}}"#]);
            f(&Client::connect(&p).unwrap()).unwrap();
            assert_eq!(
                sent(h),
                json!({"jsonrpc": "2.0", "id": 1, "method": "terminal.send", "params": params})
            );
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn subscribe_returns_the_snapshot_or_the_raw_error() {
        let (p, h) = serve(&[
            r#"{"method":"event","params":{}}"#,
            r#"{"id":1,"result":{"terminals":[]}}"#,
        ]);
        let (_ev, snap) = EventStream::subscribe(&p).unwrap();
        assert_eq!(snap, json!({"terminals": []}));
        assert_eq!(
            sent(h),
            json!({"jsonrpc": "2.0", "id": 1, "method": "events.subscribe", "params": {}})
        );
        let _ = std::fs::remove_file(p);
        let fail = |replies: &[&str]| {
            let (p, _h) = serve(replies);
            let r = EventStream::subscribe(&p).map(|_| ()).unwrap_err();
            let _ = std::fs::remove_file(p);
            (r.kind, r.message)
        };
        // 失敗は分類 error、文は error の JSON そのまま
        let r = fail(&[r#"{"id":1,"error":{"message":"m","data":{"kind":"k"}}}"#]);
        assert_eq!(r.0, "error");
        let msg: Value = serde_json::from_str(&r.1).unwrap();
        assert_eq!(msg, json!({"message": "m", "data": {"kind": "k"}}));
        let r = fail(&[]);
        assert_eq!(r, ("io".into(), "connection closed".into()));
    }

    /// 取りこぼしの知らせ（method が missed）と心拍は、method が event の出来事と同じく受け取る。
    /// 前は event しか返さず、取りこぼしても取り直しが動かなかった（docs/ccc2-runtime-missed.md）
    #[test]
    fn next_event_returns_missed_and_heartbeat() {
        let (p, _h) = serve(&[
            r#"{"jsonrpc":"2.0","id":1,"result":{"seq":3,"terminals":[]}}"#,
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":4,"terminal":"t1","type":"status","data":{"status":{"state":"working"}}}}"#,
            r#"{"jsonrpc":"2.0","method":"missed","params":{"seq":2000,"terminals":[]}}"#,
            r#"{"jsonrpc":"2.0","method":"heartbeat","params":{"seq":2000}}"#,
            r#"{"jsonrpc":"2.0","method":"other","params":{}}"#,
            "not json",
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":2001,"terminal":"t1","type":"finished","data":{"reason":"holder_lost"}}}"#,
        ]);
        let (mut ev, _) = EventStream::subscribe(&p).unwrap();
        assert!(matches!(ev.next_event().unwrap(), Event::Status { .. }));
        assert!(matches!(ev.next_event().unwrap(), Event::Missed));
        assert!(matches!(ev.next_event().unwrap(), Event::Heartbeat));
        // 知らない method・読めない行は飛ばす
        match ev.next_event().unwrap() {
            Event::Finished { reason, .. } => assert_eq!(reason.as_deref(), Some("holder_lost")),
            e => panic!("{e:?}"),
        }
        assert_eq!(ev.next_event().unwrap_err().kind, "io");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn compat_problem_checks_generation_and_methods() {
        let all: Vec<&str> = USED_METHODS.to_vec();
        let ok = json!({"generation": 1, "methods": all});
        assert_eq!(compat_problem(&ok), None);
        // 世代が違う・分からない
        let r = compat_problem(&json!({"generation": 2, "methods": all})).unwrap();
        assert!(r.contains("実行基盤: 2"), "{r}");
        let r = compat_problem(&json!({"methods": all})).unwrap();
        assert!(r.contains("不明"), "{r}");
        // 使う操作が足りない
        let some: Vec<&str> = USED_METHODS
            .iter()
            .copied()
            .filter(|m| *m != "terminal.type")
            .collect();
        let r = compat_problem(&json!({"generation": 1, "methods": some})).unwrap();
        assert!(r.contains("terminal.type"), "{r}");
    }

    #[test]
    fn check_compat_sends_hello_with_generation() {
        let all: Vec<&str> = USED_METHODS.to_vec();
        let reply = json!({"jsonrpc": "2.0", "id": 1, "result": {"generation": 1, "methods": all}})
            .to_string();
        let (p, h) = serve(&[&reply]);
        let c = Client::connect(&p).unwrap();
        assert_eq!(c.check_compat(), Ok(()));
        assert_eq!(
            sent(h),
            json!({"jsonrpc": "2.0", "id": 1, "method": "hello", "params": {"generation": 1}})
        );
        let _ = std::fs::remove_file(p);
        // 古い世代しか話さない実行基盤
        let (p, _h) = serve(&[
            r#"{"jsonrpc":"2.0","id":1,"error":{"message":"protocol generation 1 not supported","data":{"kind":"unsupported_generation"}}}"#,
        ]);
        let c = Client::connect(&p).unwrap();
        let r = c.check_compat().unwrap_err();
        assert!(r.contains("generation"), "{r}");
        let _ = std::fs::remove_file(p);
    }
}
