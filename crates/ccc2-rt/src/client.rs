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
        loop {
            let mut buf = String::new();
            let n = r.read_line(&mut buf).map_err(RpcError::io)?;
            if n == 0 {
                return Err(RpcError::io("connection closed"));
            }
            let v: Value = serde_json::from_str(&buf).map_err(RpcError::io)?;
            if v.get("id").and_then(Value::as_u64) != Some(id) {
                continue; // 通知など、この要求への応答でないもの
            }
            if let Some(err) = v.get("error") {
                return Err(RpcError {
                    kind: err["data"]["kind"].as_str().unwrap_or("error").to_string(),
                    message: err["message"].as_str().unwrap_or("").to_string(),
                });
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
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
        self.call("terminal.send", json!({"terminal": terminal, "text": text}))
    }

    /// 止まっていても（確認の画面でも）貼り付けて Enter。確認の自由入力の欄に答えるときだけ使う。
    pub fn send_force(&self, terminal: &str, text: &str) -> Result<Value, RpcError> {
        self.call(
            "terminal.send",
            json!({"terminal": terminal, "text": text, "force": true}),
        )
    }

    /// 貼り付けて Enter。ただし人間が画面で打っている最中・送っていない下書きがあるときは、待たずに
    /// `person_typing` で断られる（何も入らない。後でやり直す）。送信待ちの配達に使う。
    pub fn send_unless_typing(&self, terminal: &str, text: &str) -> Result<Value, RpcError> {
        self.call(
            "terminal.send",
            json!({"terminal": terminal, "text": text, "unless_typing": true}),
        )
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
}

/// `terminal.read` の結果から本文を取り出す（版による形の違いを吸収する）。
fn read_text(v: &Value) -> String {
    for key in ["text", "screen", "output"] {
        if let Some(s) = v.get(key).and_then(Value::as_str) {
            return s.to_string();
        }
    }
    if let Some(lines) = v.get("lines").and_then(Value::as_array) {
        return lines
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
    }
    String::new()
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
        loop {
            let mut buf = String::new();
            if reader.read_line(&mut buf).map_err(RpcError::io)? == 0 {
                return Err(RpcError::io("connection closed"));
            }
            let v: Value = serde_json::from_str(&buf).map_err(RpcError::io)?;
            if v.get("id").and_then(Value::as_u64) == Some(1) {
                if let Some(err) = v.get("error") {
                    return Err(RpcError {
                        kind: "error".into(),
                        message: err.to_string(),
                    });
                }
                // 結果は購読開始時点のスナップショット
                return Ok((
                    EventStream { reader },
                    v.get("result").cloned().unwrap_or(Value::Null),
                ));
            }
        }
    }

    /// 次のイベント。切断やタイムアウトはエラー。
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
            if v.get("method").and_then(Value::as_str) == Some("event") {
                return Ok(Event::from_params(&v["params"]));
            }
        }
    }
}
