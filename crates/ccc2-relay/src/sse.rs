//! API の応答（SSE）から、画面に流す文章とトークン数だけを読み取る。
//!
//! 読むのは応答だけ（リクエストは見ない）。読み取れない行は捨てる（中継そのものは止めない）。

use serde_json::Value;

/// 応答から読み取ったこと。
#[derive(Debug, Clone, PartialEq)]
pub enum Delta {
    /// 応答の始まり（モデル名と、入力側のトークン数）
    Start {
        model: String,
        input: i64,
        cache_read: i64,
        cache_write: i64,
    },
    /// 文章の続き
    Text(String),
    /// 考えている途中の文章の続き
    Thinking(String),
    /// 道具の呼び出しが始まった（道具の名前だけ。引数は読まない）
    Tool(String),
    /// 出力のトークン数（応答の終わり近くに来る。累計）
    Output(i64),
    /// 応答の終わり
    Stop,
}

/// SSE を少しずつ受け取って、イベントごとに `Delta` にする。
#[derive(Default)]
pub struct Parser {
    buf: Vec<u8>,
    data: String,
}

impl Parser {
    /// 受け取った分を足し、読み取れた分を返す。
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<Delta> {
        self.buf.extend_from_slice(chunk);
        let mut out = vec![];
        while let Some(i) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=i).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                // イベントの区切り
                if !self.data.is_empty() {
                    out.extend(parse_event(&self.data));
                    self.data.clear();
                }
            } else if let Some(d) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(d.strip_prefix(' ').unwrap_or(d));
            }
            // event: / id: / コメント行は使わない（data の type で見分ける）
        }
        // 区切りの無い巨大な行で溜め続けないようにする（1 イベントがこれを超えることはない）
        if self.buf.len() > 4 << 20 {
            self.buf.clear();
            self.data.clear();
        }
        out
    }
}

fn parse_event(data: &str) -> Vec<Delta> {
    let Ok(v) = serde_json::from_str::<Value>(data) else {
        return vec![];
    };
    let n = |v: &Value| v.as_i64().unwrap_or(0);
    match v["type"].as_str().unwrap_or("") {
        "message_start" => {
            let m = &v["message"];
            let u = &m["usage"];
            let mut out = vec![Delta::Start {
                model: m["model"].as_str().unwrap_or("").to_string(),
                input: n(&u["input_tokens"]),
                cache_read: n(&u["cache_read_input_tokens"]),
                cache_write: n(&u["cache_creation_input_tokens"]),
            }];
            if u["output_tokens"].as_i64().is_some_and(|x| x > 0) {
                out.push(Delta::Output(n(&u["output_tokens"])));
            }
            out
        }
        "content_block_start" => match v["content_block"]["type"].as_str() {
            Some("tool_use") | Some("server_tool_use") => vec![Delta::Tool(
                v["content_block"]["name"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
            )],
            Some("text") => v["content_block"]["text"]
                .as_str()
                .filter(|t| !t.is_empty())
                .map(|t| vec![Delta::Text(t.to_string())])
                .unwrap_or_default(),
            _ => vec![],
        },
        "content_block_delta" => match v["delta"]["type"].as_str() {
            Some("text_delta") => vec![Delta::Text(
                v["delta"]["text"].as_str().unwrap_or("").to_string(),
            )],
            Some("thinking_delta") => vec![Delta::Thinking(
                v["delta"]["thinking"].as_str().unwrap_or("").to_string(),
            )],
            _ => vec![],
        },
        "message_delta" => v["usage"]["output_tokens"]
            .as_i64()
            .map(|x| vec![Delta::Output(x)])
            .unwrap_or_default(),
        "message_stop" => vec![Delta::Stop],
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-x\",\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":200,\"cache_creation_input_tokens\":5,\"output_tokens\":1}}}\n\
\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\
\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"こんに\"}}\n\
\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ちは\"}}\n\
\n\
: ping\n\
event: content_block_start\n\
data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"Bash\",\"input\":{}}}\n\
\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\":\\\"ls\"}}\n\
\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":42}}\n\
\n\
event: message_stop\n\
data: {\"type\":\"message_stop\"}\n\
\n";

    fn all(p: &mut Parser, chunks: &[&[u8]]) -> Vec<Delta> {
        chunks.iter().flat_map(|c| p.feed(c)).collect()
    }

    #[test]
    fn reads_text_tools_and_tokens() {
        let want = vec![
            Delta::Start {
                model: "claude-x".into(),
                input: 10,
                cache_read: 200,
                cache_write: 5,
            },
            Delta::Output(1),
            Delta::Text("こんに".into()),
            Delta::Text("ちは".into()),
            Delta::Tool("Bash".into()),
            Delta::Output(42),
            Delta::Stop,
        ];
        let mut p = Parser::default();
        assert_eq!(all(&mut p, &[SAMPLE.as_bytes()]), want);
        // どこで切れて届いても同じ（文字の途中で切れても）
        let bytes = SAMPLE.as_bytes();
        for size in [1, 3, 7, 64] {
            let mut p = Parser::default();
            let chunks: Vec<&[u8]> = bytes.chunks(size).collect();
            assert_eq!(all(&mut p, &chunks), want, "{size}");
        }
    }

    #[test]
    fn crlf_and_garbage_are_tolerated() {
        let mut p = Parser::default();
        let s = "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"a\"}}\r\n\r\ndata: not json\n\ndata: {\"type\":\"message_stop\"}\n\n";
        assert_eq!(
            p.feed(s.as_bytes()),
            vec![Delta::Text("a".into()), Delta::Stop]
        );
    }
}
