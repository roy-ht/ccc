//! JSON-RPC と SSE の小さな道具（中継の中身は見ないが、初期化・道具の一覧・自前の応答だけは読む・作る）。

use bytes::Bytes;
use serde_json::{Value, json};

/// 応答の本文から JSON-RPC の応答（result か error を持つもの）を取り出す（JSON か SSE）。
pub fn response_from_body(content_type: &str, body: &[u8], id: &Value) -> Option<Value> {
    if content_type.starts_with("text/event-stream") {
        let text = String::from_utf8_lossy(body).replace("\r\n", "\n");
        for ev in text.split("\n\n") {
            let data: String = ev
                .lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .map(|d| d.strip_prefix(' ').unwrap_or(d))
                .collect::<Vec<_>>()
                .join("\n");
            if data.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(&data)
                && (v.get("result").is_some() || v.get("error").is_some())
                && (id.is_null() || v["id"] == *id)
            {
                return Some(v);
            }
        }
        None
    } else {
        serde_json::from_slice(body).ok()
    }
}

/// SSE の 1 つの出来事（`data:` に JSON を 1 行）。
pub fn sse_event(v: &Value) -> Bytes {
    Bytes::from(format!("event: message\ndata: {v}\n\n"))
}

/// 道具の一覧が変わった知らせ。
pub fn list_changed() -> Value {
    json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"})
}

pub fn result(id: &Value, r: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": r})
}

pub fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// 道具の呼び出しの失敗（エージェントが読める文で返す）。
pub fn tool_error(id: &Value, text: &str) -> Value {
    result(
        id,
        json!({"content": [{"type": "text", "text": text}], "isError": true}),
    )
}

/// 初期化の応答の `capabilities.tools.listChanged` を true にする（gateway が自分で一覧の変化を知らせるため）。
pub fn force_list_changed(init_result: &mut Value) {
    if !init_result.is_object() {
        return;
    }
    let caps = &mut init_result["capabilities"];
    if !caps.is_object() {
        *caps = json!({});
    }
    let tools = &mut caps["tools"];
    if !tools.is_object() {
        *tools = json!({});
    }
    tools["listChanged"] = Value::Bool(true);
}

/// SSE の流れを出来事ごとに区切る（途中で切れた出来事は残す）。
#[derive(Default)]
pub struct SseSplitter {
    buf: Vec<u8>,
}

impl SseSplitter {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Bytes> {
        self.buf.extend_from_slice(chunk);
        let mut out = vec![];
        loop {
            let pos = find(&self.buf, b"\n\n")
                .map(|p| (p, 2))
                .into_iter()
                .chain(find(&self.buf, b"\r\n\r\n").map(|p| (p, 4)))
                .min_by_key(|(p, _)| *p);
            let Some((p, n)) = pos else { break };
            let ev: Vec<u8> = self.buf.drain(..p + n).collect();
            out.push(Bytes::from(ev));
        }
        out
    }
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_json_and_sse_responses() {
        let id = json!(1);
        let v = response_from_body(
            "application/json",
            br#"{"jsonrpc":"2.0","id":1,"result":{"a":1}}"#,
            &id,
        )
        .unwrap();
        assert_eq!(v["result"]["a"], 1);
        let sse = b"event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"b\":2}}\n\n";
        let v = response_from_body("text/event-stream", sse, &id).unwrap();
        assert_eq!(v["result"]["b"], 2);
    }

    #[test]
    fn splitter_keeps_partial_events() {
        let mut s = SseSplitter::default();
        assert!(s.push(b"data: a\n").is_empty());
        let out = s.push(b"\ndata: b\r\n\r\ndata: c");
        assert_eq!(
            out,
            vec![Bytes::from("data: a\n\n"), Bytes::from("data: b\r\n\r\n")]
        );
        assert_eq!(s.push(b"\n\n"), vec![Bytes::from("data: c\n\n")]);
    }

    #[test]
    fn list_changed_is_forced_on() {
        let mut r = json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}});
        force_list_changed(&mut r);
        assert_eq!(r["capabilities"]["tools"]["listChanged"], true);
        let mut r = json!({"capabilities": {}});
        force_list_changed(&mut r);
        assert_eq!(r["capabilities"]["tools"]["listChanged"], true);
    }
}
